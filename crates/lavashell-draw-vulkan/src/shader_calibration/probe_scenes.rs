// SPDX-License-Identifier: GPL-3.0-only
use lavashell_draw::{
    AffineTransform, CornerRadii, DrawError, ExecutionPlan, FieldArea, FieldMember, FillRule,
    FramePlanner, FrameSession, GradientExtend, GradientKind, GradientSpec, GradientStop,
    GradientStops, InterpolationSpace, LeafDraft, NonNegativeScalar, Paint, PathCommand,
    PathContour, PathData, PixelExtent, PixelRect, PositiveScalar, RoundedBox, RoundedRect,
    RoundedShadow, ShadowInterior, TimingLabel, UnionField, UnitInterval, VectorPoint,
    WorkingColor,
};
use lavashell_draw_shaders::MenuGroup;
use std::sync::Arc;

pub(super) const PROBE_SIDE: u32 = 256;
const STAIRCASE_STEPS: u32 = 64;
const STAIRCASE_QUAD_SIDE: u32 = 8;
const STAIRCASE_STRIDE: u32 = 3;
pub(super) const PROBE_FRAME: TimingLabel = TimingLabel::numbered(1);

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) struct ProbeSize {
    pub(super) class_side: u32,
    pub(super) layers: u32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) enum ProbeScene {
    Clear,
    Class(MenuGroup),
    Staircase(MenuGroup),
}

struct ClassPiece {
    class: MenuGroup,
    gradient: Paint,
    path: Arc<PathData>,
}

impl ProbeScene {
    pub(super) fn plan(self, size: ProbeSize) -> Result<ExecutionPlan, DrawError> {
        let extent = PixelExtent::new(PROBE_SIDE, PROBE_SIDE)?;
        let mut session = FrameSession::default();
        let mut draft = session.begin(extent);
        draft.clear(WorkingColor::from_srgb_u8(16, 18, 24, 255));
        draft.time_whole_frame(PROBE_FRAME);
        let mut drawn = Ok(());
        draft.draw(|leaf| drawn = self.record(leaf, size));
        drawn?;
        FramePlanner::default().plan(draft.finish_borrowed())
    }

    fn record(self, leaf: &mut LeafDraft, size: ProbeSize) -> Result<(), DrawError> {
        match self {
            Self::Clear => {}
            Self::Class(class) => {
                let length = f64::from(size.class_side);
                let piece = ClassPiece::of(class, length)?;
                let square = PixelRect::from_origin_size(0.0, 0.0, length, length)?;
                for _ in 0..size.layers {
                    piece.record(leaf, square)?;
                }
            }
            Self::Staircase(class) => {
                let piece = ClassPiece::of(class, f64::from(STAIRCASE_QUAD_SIDE))?;
                let quad = f64::from(STAIRCASE_QUAD_SIDE);
                for _ in 0..size.layers {
                    for step in 0..STAIRCASE_STEPS {
                        let at = f64::from(step * STAIRCASE_STRIDE);
                        let rect = PixelRect::from_origin_size(at, at, quad, quad)?;
                        if step % 2 == 0 {
                            piece.record(leaf, rect)?;
                        } else {
                            piece.record_full_class_field(leaf, rect)?;
                        }
                    }
                }
            }
        }
        Ok(())
    }
}

impl ProbeSize {
    pub(super) const INITIAL: Self = Self {
        class_side: 64,
        layers: 1,
    };

    pub(super) const INITIAL_STAIRCASE: Self = Self {
        class_side: PROBE_SIDE,
        layers: 1,
    };

    pub(super) const fn initial_for(scene: ProbeScene) -> Self {
        match scene {
            ProbeScene::Class(_) => Self::INITIAL,
            ProbeScene::Clear | ProbeScene::Staircase(_) => Self::INITIAL_STAIRCASE,
        }
    }

    pub(super) const fn grown(self) -> Option<Self> {
        if self.class_side < PROBE_SIDE {
            let widened = self.class_side.saturating_mul(2);
            let class_side = if widened < PROBE_SIDE {
                widened
            } else {
                PROBE_SIDE
            };
            Some(Self {
                class_side,
                layers: self.layers,
            })
        } else {
            match self.layers.checked_mul(2) {
                Some(layers) => Some(Self {
                    class_side: PROBE_SIDE,
                    layers,
                }),
                None => None,
            }
        }
    }

    pub(super) const fn shrunk(self, scene: ProbeScene) -> Option<Self> {
        let initial = Self::initial_for(scene);
        if self.layers > initial.layers {
            let halved = self.layers / 2;
            let layers = if halved > initial.layers {
                halved
            } else {
                initial.layers
            };
            Some(Self {
                class_side: self.class_side,
                layers,
            })
        } else if self.class_side > initial.class_side {
            let narrowed = self.class_side / 2;
            let class_side = if narrowed > initial.class_side {
                narrowed
            } else {
                initial.class_side
            };
            Some(Self {
                class_side,
                layers: self.layers,
            })
        } else {
            None
        }
    }

    pub(super) fn class_pixels(self) -> u64 {
        u64::from(self.class_side) * u64::from(self.class_side) * u64::from(self.layers)
    }

    pub(super) fn staircase_class_pixels(self) -> u64 {
        let pixels = STAIRCASE_STEPS.div_ceil(2) * STAIRCASE_QUAD_SIDE * STAIRCASE_QUAD_SIDE;
        u64::from(pixels) * u64::from(self.layers)
    }

    pub(super) fn staircase_switches(self) -> u64 {
        (u64::from(STAIRCASE_STEPS) * u64::from(self.layers)).saturating_sub(1)
    }
}

fn translucent() -> Paint {
    Paint::solid(WorkingColor::from_srgb_u8(200, 120, 60, 96))
}

fn point(x: f64, y: f64) -> Result<VectorPoint, DrawError> {
    Ok(VectorPoint::new(x, y)?)
}

fn path_in(rect: PixelRect) -> Result<Arc<PathData>, DrawError> {
    let (left, top) = (rect.min_x(), rect.min_y());
    let (right, bottom) = (rect.max_x(), rect.max_y());
    let middle = f64::midpoint(left, right);
    Ok(Arc::new(PathData::from_contours(vec![PathContour::new(
        vec![
            PathCommand::MoveTo(point(middle, top)?),
            PathCommand::LineTo(point(right, bottom)?),
            PathCommand::QuadTo(
                point(middle, top + (bottom - top) / 2.0)?,
                point(left, bottom)?,
            ),
            PathCommand::Close,
        ],
    )])))
}

fn gradient(side: f64) -> Result<Paint, DrawError> {
    let mid = UnitInterval::new(0.5)?;
    let stops = GradientStops::new(
        GradientStop::new(
            UnitInterval::ZERO,
            WorkingColor::from_srgb_u8(250, 90, 40, 96),
        ),
        vec![
            GradientStop::new(mid, WorkingColor::from_srgb_u8(250, 90, 40, 96)),
            GradientStop::new(mid, WorkingColor::from_srgb_u8(40, 120, 240, 96)),
            GradientStop::new(
                UnitInterval::ONE,
                WorkingColor::from_srgb_u8(40, 120, 240, 96),
            ),
        ],
    )?;
    Ok(Paint::gradient(Arc::new(GradientSpec::new(
        GradientKind::Linear {
            start: point(0.0, 0.0)?,
            end: point(side, side)?,
        },
        stops,
        GradientExtend::Clamp,
        InterpolationSpace::Oklab,
    )?)))
}

fn fused_pair(rect: PixelRect, radius: f64) -> Result<Arc<UnionField>, DrawError> {
    let width = rect.width() * 0.6;
    let corners = CornerRadii::uniform(radius)?;
    let half = |min_x: f64| {
        let side = PixelRect::from_origin_size(min_x, rect.min_y(), width, rect.height())?;
        Ok::<_, DrawError>(FieldMember::Rounded(RoundedBox::of(&RoundedRect::new(
            side, corners,
        ))?))
    };
    Ok(Arc::new(UnionField::new(
        half(rect.min_x())?,
        vec![half(rect.max_x() - width)?],
        NonNegativeScalar::new(radius)?,
    )?))
}

fn axis_rounded_band(rect: PixelRect) -> Result<(RoundedRect, RoundedRect), DrawError> {
    let half_side = rect.width().min(rect.height()) / 2.0;
    let outer = RoundedRect::new(rect, CornerRadii::uniform(half_side)?);
    let center_x = f64::midpoint(rect.min_x(), rect.max_x());
    let center_y = f64::midpoint(rect.min_y(), rect.max_y());
    let inner = RoundedRect::new(
        PixelRect::from_edges(
            center_x - 0.5,
            center_y - 0.5,
            center_x + 0.5,
            center_y + 0.5,
        )?,
        CornerRadii::uniform(0.25)?,
    );
    Ok((outer, inner))
}

fn tilted_transform(rect: PixelRect) -> Result<AffineTransform, DrawError> {
    let center_x = f64::midpoint(rect.min_x(), rect.max_x());
    let center_y = f64::midpoint(rect.min_y(), rect.max_y());
    AffineTransform::translation(center_x, center_y)?
        .concat(AffineTransform::rotation(0.05)?)?
        .concat(AffineTransform::translation(-center_x, -center_y)?)
}

fn inset_clip_rect(rect: PixelRect, radius: f64) -> Result<RoundedRect, DrawError> {
    let inset = radius / 2.0;
    Ok(RoundedRect::new(
        PixelRect::from_edges(
            rect.min_x() + inset,
            rect.min_y() + inset,
            rect.max_x() - inset,
            rect.max_y() - inset,
        )?,
        CornerRadii::uniform(radius)?,
    ))
}

impl ClassPiece {
    fn of(class: MenuGroup, side: f64) -> Result<Self, DrawError> {
        Ok(Self {
            class,
            gradient: gradient(side)?,
            path: path_in(PixelRect::from_origin_size(0.0, 0.0, side, side)?)?,
        })
    }

    fn record_full_class_field(
        &self,
        leaf: &mut LeafDraft,
        rect: PixelRect,
    ) -> Result<(), DrawError> {
        let radius = rect.width().min(rect.height()) / 8.0;
        leaf.fill_field(
            fused_pair(rect, radius)?,
            FieldArea::INSIDE,
            self.gradient.clone(),
        );
        Ok(())
    }

    fn record(&self, leaf: &mut LeafDraft, rect: PixelRect) -> Result<(), DrawError> {
        let radius = rect.width().min(rect.height()) / 8.0;
        let rounded = RoundedRect::new(rect, CornerRadii::uniform(radius)?);
        let sharp = RoundedRect::sharp(rect);
        match self.class {
            MenuGroup::Rects => leaf.fill_rounded_rect(sharp, translucent()),
            MenuGroup::PartialRects => {
                let inset = (rect.width().min(rect.height()) / 4.0).min(0.5);
                let partial = RoundedRect::sharp(PixelRect::from_edges(
                    rect.min_x() + inset,
                    rect.min_y() + inset,
                    rect.max_x() - inset,
                    rect.max_y() - inset,
                )?);
                leaf.fill_rounded_rect(partial, translucent());
            }
            MenuGroup::AxisRounded => {
                let (outer, inner) = axis_rounded_band(rect)?;
                leaf.fill_band(outer, inner, translucent());
            }
            MenuGroup::PureShadows => {
                let shadow = RoundedShadow {
                    caster: rounded,
                    sigma: PositiveScalar::new(radius / 2.0)?,
                    color: WorkingColor::from_srgb_u8(0, 0, 0, 96),
                    interior: ShadowInterior::Drawn,
                };
                leaf.transformed(tilted_transform(rect)?, |inside| {
                    inside.rounded_shadow(shadow);
                });
            }
            MenuGroup::RectGradients => {
                leaf.fill_rounded_rect(sharp, self.gradient.clone());
            }
            MenuGroup::Curves => {
                leaf.transformed(tilted_transform(rect)?, |inside| {
                    inside.fill_rounded_rect(rounded, translucent());
                });
            }
            MenuGroup::Shadows => {
                let shadow = RoundedShadow {
                    caster: rounded,
                    sigma: PositiveScalar::new(radius / 2.0)?,
                    color: WorkingColor::from_srgb_u8(0, 0, 0, 96),
                    interior: ShadowInterior::Cut,
                };
                leaf.transformed(tilted_transform(rect)?, |inside| {
                    inside.rounded_shadow(shadow);
                });
            }
            MenuGroup::Gradients => {
                leaf.transformed(tilted_transform(rect)?, |inside| {
                    inside.fill_rounded_rect(rounded, self.gradient.clone());
                });
            }
            MenuGroup::Fields => {
                leaf.fill_field(fused_pair(rect, radius)?, FieldArea::INSIDE, translucent());
            }
            MenuGroup::Clipped => {
                leaf.clipped(inset_clip_rect(rect, radius)?, |inside| {
                    inside.fill_rounded_rect(rounded, translucent());
                });
            }
            MenuGroup::Paths => {
                let translate = AffineTransform::translation(rect.min_x(), rect.min_y())?;
                leaf.clipped(inset_clip_rect(rect, radius)?, |clipped| {
                    clipped.transformed(translate, |inside| {
                        inside.fill_path(Arc::clone(&self.path), FillRule::NonZero, translucent());
                    });
                });
            }
            MenuGroup::ClippedGradients => {
                leaf.clipped(inset_clip_rect(rect, radius)?, |inside| {
                    inside.fill_rounded_rect(rounded, self.gradient.clone());
                });
            }
            MenuGroup::Full => {
                let translate = AffineTransform::translation(rect.min_x(), rect.min_y())?;
                leaf.clipped(inset_clip_rect(rect, radius)?, |clipped| {
                    clipped.transformed(translate, |inside| {
                        inside.fill_path(
                            Arc::clone(&self.path),
                            FillRule::NonZero,
                            self.gradient.clone(),
                        );
                    });
                });
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests;
