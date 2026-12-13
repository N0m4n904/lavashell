// SPDX-License-Identifier: GPL-3.0-only
use super::BridgeError;
use super::color::working_color;
use super::geometry::point;
use lavashell_core::color::{ColorInterpolation, HuePath as SceneHuePath};
use lavashell_core::geometry::Point;
use lavashell_core::gradient::{ColorStop, Gradient, GradientKind as SceneKind, TileMode};
use lavashell_core::prelude::Brush as SceneBrush;
use lavashell_draw::{
    DrawError, FastHashBuilder, FiniteScalar, GradientExtend, GradientKind, GradientSpec,
    GradientStop, GradientStops, HuePath, InterpolationSpace, NonNegativeScalar, Paint,
    PositiveScalar, SweepDirection, UnitInterval,
};
use std::borrow::Borrow;
use std::cell::RefCell;
use std::collections::HashMap;
use std::hash::{BuildHasher, Hash, Hasher};
use std::sync::Arc;

#[derive(Default)]
pub(crate) struct GradientPaints {
    hasher: FastHashBuilder,
    cached: RefCell<HashMap<CachedGradientKey, Option<Paint>, FastHashBuilder>>,
}

#[derive(Clone, Copy)]
struct GradientKeyData<G> {
    hash: u64,
    gradient: G,
}

type CachedGradientKey = GradientKeyData<Gradient>;
type GradientKeyRef<'a> = GradientKeyData<&'a Gradient>;

impl<G: Borrow<Gradient>> PartialEq for GradientKeyData<G> {
    fn eq(&self, other: &Self) -> bool {
        self.hash == other.hash && self.gradient.borrow() == other.gradient.borrow()
    }
}

impl<G: Borrow<Gradient>> Eq for GradientKeyData<G> {}

impl<G: Borrow<Gradient>> Hash for GradientKeyData<G> {
    fn hash<H: Hasher>(&self, state: &mut H) {
        self.hash.hash(state);
    }
}

trait GradientLookup {
    fn borrowed(&self) -> GradientKeyRef<'_>;
}

impl<G: Borrow<Gradient>> GradientLookup for GradientKeyData<G> {
    fn borrowed(&self) -> GradientKeyRef<'_> {
        GradientKeyData {
            hash: self.hash,
            gradient: self.gradient.borrow(),
        }
    }
}

impl<'a> Borrow<dyn GradientLookup + 'a> for CachedGradientKey {
    fn borrow(&self) -> &(dyn GradientLookup + 'a) {
        self
    }
}

impl PartialEq for dyn GradientLookup + '_ {
    fn eq(&self, other: &Self) -> bool {
        self.borrowed() == other.borrowed()
    }
}

impl Eq for dyn GradientLookup + '_ {}

impl Hash for dyn GradientLookup + '_ {
    fn hash<H: Hasher>(&self, state: &mut H) {
        self.borrowed().hash(state);
    }
}

pub(crate) struct FrameGradientPaints<'a>(&'a mut GradientPaints);

impl std::ops::Deref for FrameGradientPaints<'_> {
    type Target = GradientPaints;

    fn deref(&self) -> &Self::Target {
        self.0
    }
}

impl Drop for FrameGradientPaints<'_> {
    fn drop(&mut self) {
        self.0.clear();
    }
}

impl GradientPaints {
    pub(crate) fn for_frame(&mut self) -> FrameGradientPaints<'_> {
        FrameGradientPaints(self)
    }

    pub(crate) fn clear(&mut self) {
        self.cached.get_mut().clear();
    }

    pub(crate) fn paint(&self, brush: &SceneBrush) -> Result<Option<Paint>, BridgeError> {
        match brush {
            SceneBrush::Solid(color) => Ok(Some(Paint::solid(working_color(*color)?))),
            SceneBrush::Gradient(gradient) => self.gradient_paint(gradient),
        }
    }

    fn gradient_paint(&self, gradient: &Gradient) -> Result<Option<Paint>, BridgeError> {
        let lookup_key = GradientKeyRef {
            hash: hash_gradient(self.hasher, gradient),
            gradient,
        };
        let lookup: &dyn GradientLookup = &lookup_key;
        if let Some(paint) = self.cached.borrow().get(lookup) {
            return Ok(paint.clone());
        }
        let built = build_gradient_paint(gradient)?;
        let key = CachedGradientKey {
            hash: lookup_key.hash,
            gradient: gradient.clone(),
        };
        self.cached.borrow_mut().extend([(key, built.clone())]);
        Ok(built)
    }
}

fn canonical_bits(value: f64) -> u64 {
    (value + 0.0).to_bits()
}

fn hash_gradient(builder: FastHashBuilder, gradient: &Gradient) -> u64 {
    let mut state = builder.build_hasher();
    std::mem::discriminant(&gradient.kind).hash(&mut state);
    match gradient.kind {
        SceneKind::Linear { from, to } => {
            hash_point(from, &mut state);
            hash_point(to, &mut state);
        }
        SceneKind::Radial { center, radius } => {
            hash_point(center, &mut state);
            canonical_bits(radius.get()).hash(&mut state);
        }
        SceneKind::Sweep { center, start, end } => {
            hash_point(center, &mut state);
            canonical_bits(start).hash(&mut state);
            canonical_bits(end).hash(&mut state);
        }
        SceneKind::Conical {
            start,
            start_radius,
            end,
            end_radius,
        } => {
            hash_point(start, &mut state);
            canonical_bits(start_radius.get()).hash(&mut state);
            hash_point(end, &mut state);
            canonical_bits(end_radius.get()).hash(&mut state);
        }
    }
    extend(gradient.tile).hash(&mut state);
    interpolation(gradient.interpolation).hash(&mut state);
    gradient.stops.len().hash(&mut state);
    for stop in &gradient.stops {
        canonical_bits(stop.position).hash(&mut state);
        stop.color.hash_components(&mut state);
    }
    state.finish()
}

fn hash_point<H: Hasher>(point: Point, state: &mut H) {
    canonical_bits(point.x.get()).hash(state);
    canonical_bits(point.y.get()).hash(state);
}

enum GradientGeometry {
    Spread(GradientKind),
    Collapsed,
}

fn build_gradient_paint(gradient: &Gradient) -> Result<Option<Paint>, BridgeError> {
    let mut stops = gradient.stops.iter().map(gradient_stop);
    let first = stops.next().ok_or(BridgeError::GradientWithoutStops)??;
    let stops = GradientStops::new(first, stops.collect::<Result<_, _>>()?)?;
    let (extend, interpolation) = (extend(gradient.tile), interpolation(gradient.interpolation));
    Ok(match geometry(gradient.kind)? {
        GradientGeometry::Spread(kind) => Some(Paint::gradient(Arc::new(GradientSpec::new(
            kind,
            stops,
            extend,
            interpolation,
        )?))),
        GradientGeometry::Collapsed => {
            (stops.color_when_collapsed(extend, interpolation)?).map(Paint::solid)
        }
    })
}

fn gradient_stop(stop: &ColorStop) -> Result<GradientStop, DrawError> {
    Ok(GradientStop::new(
        UnitInterval::new(stop.position)?,
        working_color(stop.color)?,
    ))
}

fn spread(length: f64) -> Result<Option<PositiveScalar>, DrawError> {
    if FiniteScalar::new(length)? <= FiniteScalar::ZERO {
        return Ok(None);
    }
    PositiveScalar::new(length).map(Some)
}

fn geometry(kind: SceneKind) -> Result<GradientGeometry, DrawError> {
    Ok(match kind {
        SceneKind::Linear { from, to } => GradientGeometry::Spread(GradientKind::Linear {
            start: point(from)?,
            end: point(to)?,
        }),
        SceneKind::Radial { center, radius } => {
            let center = point(center)?;
            match spread(radius.get())? {
                Some(radius) => GradientGeometry::Spread(GradientKind::Radial { center, radius }),
                None => GradientGeometry::Collapsed,
            }
        }
        SceneKind::Sweep { center, start, end } => {
            let direction = if end < start {
                SweepDirection::Counterclockwise
            } else {
                SweepDirection::Clockwise
            };
            let (center, start_angle) = (point(center)?, FiniteScalar::new(start.to_radians())?);
            match spread((end - start).abs().to_radians())? {
                Some(span) => GradientGeometry::Spread(GradientKind::Sweep {
                    center,
                    start_angle,
                    span,
                    direction,
                }),
                None => GradientGeometry::Collapsed,
            }
        }
        SceneKind::Conical {
            start,
            start_radius,
            end,
            end_radius,
        } => GradientGeometry::Spread(GradientKind::TwoPointConical {
            start_center: point(start)?,
            start_radius: NonNegativeScalar::new(start_radius.get())?,
            end_center: point(end)?,
            end_radius: NonNegativeScalar::new(end_radius.get())?,
        }),
    })
}

const fn extend(tile: TileMode) -> GradientExtend {
    match tile {
        TileMode::Clamp => GradientExtend::Clamp,
        TileMode::Repeat => GradientExtend::Repeat,
        TileMode::Mirror => GradientExtend::Mirror,
        TileMode::Decal => GradientExtend::Decal,
    }
}

const fn interpolation(interpolation: ColorInterpolation) -> InterpolationSpace {
    match interpolation {
        ColorInterpolation::Oklab => InterpolationSpace::Oklab,
        ColorInterpolation::Oklch(path) => InterpolationSpace::Oklch(hue_path(path)),
        ColorInterpolation::LinearRgb => InterpolationSpace::LinearRec2020,
        ColorInterpolation::Srgb => InterpolationSpace::Srgb,
    }
}

const fn hue_path(path: SceneHuePath) -> HuePath {
    match path {
        SceneHuePath::Shorter => HuePath::Shorter,
        SceneHuePath::Longer => HuePath::Longer,
        SceneHuePath::Increasing => HuePath::Increasing,
        SceneHuePath::Decreasing => HuePath::Decreasing,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_error::TestError;
    use lavashell_core::prelude::{Color, Dp, DpExt};
    use lavashell_draw::Brush as DrawBrush;

    fn linear_brush(end_x: f64, color: Color) -> Result<SceneBrush, TestError> {
        Ok(SceneBrush::Gradient(Gradient::linear(
            Point::new(0.dp(), 0.dp()),
            Point::new(Dp::new(end_x), 0.dp()),
            &[Color::WHITE, color],
        )?))
    }

    fn paint_gradient(
        paints: &GradientPaints,
        brush: &SceneBrush,
    ) -> Result<Arc<GradientSpec>, TestError> {
        let paint = paints
            .paint(brush)
            .map_err(|error| error.failure())?
            .ok_or(TestError::Missing("gradient paint"))?;
        match paint.brush {
            DrawBrush::Gradient(spec) => Ok(spec),
            DrawBrush::Solid(_) => Err(TestError::Missing("gradient brush")),
        }
    }

    #[test]
    fn repeated_identical_gradients_reuse_the_same_arc_until_cleared() -> Result<(), TestError> {
        let mut paints = GradientPaints::default();
        let brush = linear_brush(100.0, Color::rgb(0x0022_77cc))?;
        let first = paint_gradient(&paints, &brush)?;
        let second = paint_gradient(&paints, &brush.clone())?;
        let other = paint_gradient(&paints, &linear_brush(50.0, Color::rgb(0x0022_77cc))?)?;
        assert!(Arc::ptr_eq(&first, &second));
        assert!(!Arc::ptr_eq(&first, &other));

        paints.clear();
        let after_clear = paint_gradient(&paints, &brush)?;
        assert!(!Arc::ptr_eq(&first, &after_clear));
        Ok(())
    }

    #[test]
    fn gradient_cache_distinguishes_key_fields_unifies_signed_zeros_and_clears_on_frame_drop()
    -> Result<(), TestError> {
        let mut paints = GradientPaints::default();
        let base = Gradient::linear(
            Point::new(0.0.dp(), 0.0.dp()),
            Point::new(100.dp(), 0.0.dp()),
            &[Color::WHITE, Color::rgb(0x0022_77cc)],
        )?;
        let base_spec = paint_gradient(&paints, &SceneBrush::Gradient(base.clone()))?;

        let signed_zero = Gradient {
            kind: SceneKind::Linear {
                from: Point::new((-0.0).dp(), (-0.0).dp()),
                to: Point::new(100.dp(), (-0.0).dp()),
            },
            stops: vec![
                ColorStop::new(-0.0, Color::oklch(1.0, -0.0, -0.0)),
                ColorStop::new(1.0, Color::rgb(0x0022_77cc)),
            ],
            ..base.clone()
        };
        let signed_zero_spec = paint_gradient(&paints, &SceneBrush::Gradient(signed_zero))?;
        assert!(Arc::ptr_eq(&base_spec, &signed_zero_spec));

        let variants = [
            Gradient {
                tile: TileMode::Repeat,
                ..base.clone()
            },
            Gradient {
                interpolation: ColorInterpolation::Srgb,
                ..base.clone()
            },
            Gradient {
                interpolation: ColorInterpolation::Oklch(SceneHuePath::Longer),
                ..base.clone()
            },
            Gradient {
                stops: vec![
                    ColorStop::new(0.0, Color::WHITE),
                    ColorStop::new(0.5, Color::rgb(0x0011_2233)),
                    ColorStop::new(1.0, Color::rgb(0x0022_77cc)),
                ],
                ..base.clone()
            },
            Gradient {
                stops: vec![
                    ColorStop::new(0.25, Color::WHITE),
                    ColorStop::new(1.0, Color::rgb(0x0022_77cc)),
                ],
                ..base.clone()
            },
            Gradient {
                stops: vec![
                    ColorStop::new(0.0, Color::WHITE.with_alpha(0.5)),
                    ColorStop::new(1.0, Color::rgb(0x0022_77cc)),
                ],
                ..base.clone()
            },
        ];
        for variant in variants {
            let spec = paint_gradient(&paints, &SceneBrush::Gradient(variant))?;
            assert!(!Arc::ptr_eq(&base_spec, &spec));
        }

        let scoped_spec = {
            let scoped = paints.for_frame();
            paint_gradient(&scoped, &SceneBrush::Gradient(base.clone()))?
        };
        assert!(Arc::ptr_eq(&base_spec, &scoped_spec));
        let rebuilt = paint_gradient(&paints, &SceneBrush::Gradient(base))?;
        assert!(!Arc::ptr_eq(&base_spec, &rebuilt));
        Ok(())
    }
}
