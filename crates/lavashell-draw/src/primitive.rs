// SPDX-License-Identifier: GPL-3.0-only
use crate::DrawError;
use crate::blend::BlendMode;
use crate::color::WorkingPixel;
use crate::geometry::{AffineTransform, PixelRect, RoundedRect};
use crate::glyph::GlyphsShape;
use crate::image_brush::ImageBrush;
use crate::paint::{Brush, Paint};
use crate::path::{FillRule, FlatSegment, PathData, flatten_path};
use crate::placement::Placement;
use crate::program::PlacedProgramCall;
use crate::scalar::{UnitInterval, canonical_bits};
use crate::scene::PrimitiveCommand;
use crate::shadow::ShadowParameters;
use crate::shape::{
    CanonicalGeometry, CanonicalPath, ClipStack, FieldShape, PathShape, RoundedRectShape,
    ShapeArena, ShapeId,
};
use crate::stroke::{Stroke, StrokeKey};
use std::collections::HashMap;
use std::sync::{Arc, OnceLock};

mod compare;

#[derive(Clone, Debug, PartialEq)]
pub enum PrimitiveShape {
    RoundedRect(ShapeId),
    Band {
        outer: ShapeId,
        inner: ShapeId,
    },
    Field(FieldShape),
    Path(PathShape),
    Shadow {
        caster: ShapeId,
        params: ShadowParameters,
    },
    Glyphs(GlyphsShape),
}

#[derive(Clone, Debug, PartialEq)]
pub enum PrimitivePaint {
    Brushed(Paint),
    Image(Arc<ImageBrush>),
    Program(PlacedProgramCall),
}

impl PrimitivePaint {
    #[must_use]
    pub const fn blend(&self) -> BlendMode {
        match self {
            Self::Brushed(paint) => paint.blend,
            Self::Image(_) => BlendMode::SrcOver,
            Self::Program(call) => call.read().blend(),
        }
    }
}

#[derive(Clone, Copy, Debug)]
pub struct LoweringScope {
    pub transform: AffineTransform,
    pub clip: Option<ClipStack>,
    pub leaf: Option<Placement>,
    pub blend: BlendMode,
}

impl LoweringScope {
    pub const ROOT: Self = Self {
        transform: AffineTransform::IDENTITY,
        clip: None,
        leaf: None,
        blend: BlendMode::SrcOver,
    };

    pub fn entering_leaf(self) -> Result<Self, DrawError> {
        if self.leaf.is_some() {
            return Ok(self);
        }
        let (placement, transform) = Placement::of_leaf(self.transform, self.clip)?;
        Ok(Self {
            transform,
            clip: None,
            leaf: Some(placement),
            ..self
        })
    }

    #[must_use]
    pub fn unclipped(self) -> Self {
        Self {
            clip: None,
            leaf: self.leaf.map(Placement::without_clip),
            ..self
        }
    }

    #[must_use]
    pub fn entering_group(self, blend: BlendMode) -> Self {
        let blend = if self.blend == BlendMode::SrcOver {
            blend
        } else {
            self.blend
        };
        Self {
            blend,
            ..self.unclipped()
        }
    }

    #[must_use]
    pub fn placement(self) -> Placement {
        self.leaf.unwrap_or(Placement::ROOT)
    }

    #[must_use]
    pub fn visible_within(self, scissor: PixelRect) -> Option<PixelRect> {
        let placement = self.placement();
        let local = (self.clip)
            .and_then(|clip| clip.bounds())
            .map(|bounds| placement.device_rect(bounds));
        let outer = placement.clip().and_then(|clip| clip.bounds());
        (local.into_iter().chain(outer)).try_fold(scissor, PixelRect::intersect)
    }
}

const SIMILARITY_RELATIVE_TOLERANCE: f64 = 16.0 * f64::EPSILON;
const SCALE_QUANTIZATION_MASK_BITS: u32 = 36;
const SCALE_QUANTIZATION_STEP: u64 = 1_u64 << SCALE_QUANTIZATION_MASK_BITS;

#[derive(Debug, Default)]
pub struct PathCache {
    entries: HashMap<PathKey, CachedPath>,
    local: HashMap<LocalPathKey, CachedLocalPath>,
    pinned: HashMap<usize, PinnedPath>,
}

#[derive(Debug, PartialEq, Eq, Hash)]
struct PathKey {
    local: LocalPathKey,
    to_device: [u64; 6],
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum LocalTransformKey {
    Uniform(u64),
    Linear([u64; 4]),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
struct LocalPathKey {
    path: usize,
    stroke: Option<StrokeKey>,
    transform: LocalTransformKey,
}

#[derive(Debug)]
pub(crate) struct UniformLocalPath {
    local_scale: u64,
    geometry: Option<Arc<CanonicalGeometry>>,
}

pub(crate) enum UniformPathStep {
    Lowered,
    Incompatible,
}

impl UniformLocalPath {
    pub(crate) fn push_lowered(
        &self,
        transform: AffineTransform,
        rule: FillRule,
        paint: &Paint,
        placement: Placement,
        ops: &mut Vec<PrimitiveOp>,
    ) -> Result<UniformPathStep, DrawError> {
        let decomposed = decompose_path_transform(transform)?;
        if decomposed.local_key != LocalTransformKey::Uniform(self.local_scale) {
            return Ok(UniformPathStep::Incompatible);
        }
        let Some(geometry) = &self.geometry else {
            return Ok(UniformPathStep::Lowered);
        };
        let lowered = if decomposed.to_device == AffineTransform::IDENTITY {
            Some(LoweredPath::Exact(Arc::clone(geometry)))
        } else {
            geometry
                .transformed_bounds(decomposed.to_device)?
                .map(|bounds| LoweredPath::Canonical {
                    canonical: CanonicalPath::new(Arc::clone(geometry), decomposed.to_device),
                    materialized: Arc::new(OnceLock::new()),
                    bounds,
                })
        };
        if let Some(LoweredShape {
            shape,
            paint,
            bounds,
        }) = LoweredShape::of_path(lowered, rule, paint)
        {
            let paint_from_local = paint_from_local_for(&paint, transform)?;
            ops.push(PrimitiveOp {
                shape,
                paint,
                paint_from_local,
                clip: None,
                placement,
                group_opacity: None,
                bounds,
            });
        }
        Ok(UniformPathStep::Lowered)
    }
}

#[derive(Debug)]
enum CachedSegments {
    Exact(Option<Arc<CanonicalGeometry>>),
    Lazy {
        canonical: CanonicalPath,
        transformed_bounds: Option<PixelRect>,
        materialized: Arc<OnceLock<Arc<[FlatSegment]>>>,
    },
}

#[derive(Debug)]
struct CachedPath {
    segments: CachedSegments,
    used: bool,
}

#[derive(Debug)]
struct CachedLocalPath {
    geometry: Option<Arc<CanonicalGeometry>>,
    used: bool,
}

enum LoweredPath {
    Exact(Arc<CanonicalGeometry>),
    Canonical {
        canonical: CanonicalPath,
        materialized: Arc<OnceLock<Arc<[FlatSegment]>>>,
        bounds: PixelRect,
    },
}

#[derive(Debug)]
struct PinnedPath {
    _keeps_the_address_unique: Arc<PathData>,
    refs: usize,
}

impl PathCache {
    pub(crate) fn segments(
        &mut self,
        path: &Arc<PathData>,
        transform: AffineTransform,
    ) -> Result<Arc<[FlatSegment]>, DrawError> {
        self.cached(path, None, transform)
    }

    fn pin_path(&mut self, addr: usize, path: &Arc<PathData>) {
        if let Some(pinned) = self.pinned.get_mut(&addr) {
            pinned.refs += 1;
        } else {
            self.pinned.extend([(
                addr,
                PinnedPath {
                    _keeps_the_address_unique: Arc::clone(path),
                    refs: 1,
                },
            )]);
        }
    }

    pub(crate) fn uniform_local_path(
        &mut self,
        path: &Arc<PathData>,
        stroke: Option<Stroke>,
        transform: AffineTransform,
    ) -> Result<Option<UniformLocalPath>, DrawError> {
        let decomposed = decompose_path_transform(transform)?;
        let LocalTransformKey::Uniform(local_scale) = decomposed.local_key else {
            return Ok(None);
        };
        let local_key = LocalPathKey {
            path: Arc::as_ptr(path).addr(),
            stroke: stroke.map(Stroke::key),
            transform: decomposed.local_key,
        };
        let geometry = self.local_geometry(path, stroke, local_key, decomposed.local_transform)?;
        Ok(Some(UniformLocalPath {
            local_scale,
            geometry,
        }))
    }

    fn lowered(
        &mut self,
        path: &Arc<PathData>,
        stroke: Option<Stroke>,
        transform: AffineTransform,
    ) -> Result<Option<LoweredPath>, DrawError> {
        let path_addr = Arc::as_ptr(path).addr();
        let stroke_key = stroke.map(Stroke::key);
        let decomposed = decompose_path_transform(transform)?;
        let local_key = LocalPathKey {
            path: path_addr,
            stroke: stroke_key,
            transform: decomposed.local_key,
        };
        let Some(geometry) =
            self.local_geometry(path, stroke, local_key, decomposed.local_transform)?
        else {
            return Ok(None);
        };
        if decomposed.to_device == AffineTransform::IDENTITY {
            return Ok(Some(LoweredPath::Exact(geometry)));
        }
        let key = PathKey {
            local: local_key,
            to_device: normalized_matrix_bits(decomposed.to_device),
        };
        if let Some(cached) = self.entries.get_mut(&key) {
            cached.used = true;
            return Ok(match &cached.segments {
                CachedSegments::Exact(geometry) => geometry.clone().map(LoweredPath::Exact),
                CachedSegments::Lazy {
                    canonical,
                    transformed_bounds,
                    materialized,
                } => transformed_bounds.map(|bounds| LoweredPath::Canonical {
                    canonical: canonical.clone(),
                    materialized: Arc::clone(materialized),
                    bounds,
                }),
            });
        }
        let transformed_bounds = geometry.transformed_bounds(decomposed.to_device)?;
        let canonical = CanonicalPath::new(geometry, decomposed.to_device);
        let materialized = Arc::new(OnceLock::new());
        self.pin_path(path_addr, path);
        self.entries.extend([(
            key,
            CachedPath {
                segments: CachedSegments::Lazy {
                    canonical: canonical.clone(),
                    transformed_bounds,
                    materialized: Arc::clone(&materialized),
                },
                used: true,
            },
        )]);
        Ok(transformed_bounds.map(|bounds| LoweredPath::Canonical {
            canonical,
            materialized,
            bounds,
        }))
    }

    fn local_geometry(
        &mut self,
        path: &Arc<PathData>,
        stroke: Option<Stroke>,
        local_key: LocalPathKey,
        local_transform: AffineTransform,
    ) -> Result<Option<Arc<CanonicalGeometry>>, DrawError> {
        if let Some(cached) = self.local.get_mut(&local_key) {
            cached.used = true;
            return Ok(cached.geometry.clone());
        }
        let flattened: Arc<[FlatSegment]> = match stroke {
            None => flatten_path(path, local_transform)?,
            Some(stroke) => {
                flatten_path(&stroke.outline_of(path, local_transform)?, local_transform)?
            }
        }
        .into();
        let geometry = CanonicalGeometry::from_segments(flattened)?;
        self.pin_path(local_key.path, path);
        self.local.extend([(
            local_key,
            CachedLocalPath {
                geometry: geometry.clone(),
                used: true,
            },
        )]);
        Ok(geometry)
    }

    fn cached(
        &mut self,
        path: &Arc<PathData>,
        stroke: Option<Stroke>,
        transform: AffineTransform,
    ) -> Result<Arc<[FlatSegment]>, DrawError> {
        let path_addr = Arc::as_ptr(path).addr();
        let stroke_key = stroke.map(Stroke::key);
        let decomposed = decompose_path_transform(transform)?;
        let local_key = LocalPathKey {
            path: path_addr,
            stroke: stroke_key,
            transform: decomposed.local_key,
        };
        let Some(geometry) =
            self.local_geometry(path, stroke, local_key, decomposed.local_transform)?
        else {
            return Ok(Arc::from([]));
        };
        let local_segments = Arc::clone(geometry.shared_segments());
        if decomposed.to_device == AffineTransform::IDENTITY {
            return Ok(local_segments);
        }
        let key = PathKey {
            local: local_key,
            to_device: normalized_matrix_bits(decomposed.to_device),
        };
        if let Some(cached) = self.entries.get_mut(&key) {
            cached.used = true;
            return match &cached.segments {
                CachedSegments::Exact(geometry) => Ok(geometry.as_ref().map_or_else(
                    || Arc::from([]),
                    |geometry| Arc::clone(geometry.shared_segments()),
                )),
                CachedSegments::Lazy {
                    canonical,
                    transformed_bounds,
                    materialized,
                } => {
                    if let Some(segments) = materialized.get() {
                        return Ok(Arc::clone(segments));
                    }
                    let segments: Arc<[FlatSegment]> = if transformed_bounds.is_some() {
                        transform_segments(canonical.shared_segments(), canonical.to_device())?
                            .into()
                    } else {
                        Arc::from([])
                    };
                    Ok(Arc::clone(materialized.get_or_init(|| segments)))
                }
            };
        }
        let segments: Arc<[FlatSegment]> =
            transform_segments(&local_segments, decomposed.to_device)?.into();
        let geometry = CanonicalGeometry::from_segments(Arc::clone(&segments))?;
        self.pin_path(path_addr, path);
        self.entries.extend([(
            key,
            CachedPath {
                segments: CachedSegments::Exact(geometry),
                used: true,
            },
        )]);
        Ok(segments)
    }

    pub(crate) fn forget_unused(&mut self) {
        let pinned = &mut self.pinned;
        let mut unpin = |addr: usize| {
            let remove = pinned.get_mut(&addr).is_some_and(|entry| {
                entry.refs -= 1;
                entry.refs == 0
            });
            if remove {
                drop(pinned.remove(&addr));
            }
        };
        self.entries.retain(|key, cached| {
            let kept = std::mem::take(&mut cached.used);
            if !kept {
                unpin(key.local.path);
            }
            kept
        });
        self.local.retain(|key, cached| {
            let kept = std::mem::take(&mut cached.used);
            if !kept {
                unpin(key.path);
            }
            kept
        });
    }
}

struct DecomposedPathTransform {
    local_key: LocalTransformKey,
    local_transform: AffineTransform,
    to_device: AffineTransform,
}

pub(crate) fn normalized_matrix_bits(transform: AffineTransform) -> [u64; 6] {
    transform.matrix().map(canonical_bits)
}

pub(crate) fn similarity_canonical_scale(transform: AffineTransform) -> Option<u64> {
    similarity_scale(transform).map(|scale| canonical_scale(scale).to_bits())
}

fn decompose_path_transform(
    transform: AffineTransform,
) -> Result<DecomposedPathTransform, DrawError> {
    let [m0, m1, m2, m3, m4, m5] = transform.matrix();
    let axis_aligned = transform.is_axis_aligned() && m0 != 0.0 && m3 != 0.0;
    if let Some(scale) = similarity_scale(transform) {
        let canonical = canonical_scale(scale);
        let exact_axis_scale =
            m0.to_bits() == canonical.to_bits() && m3.to_bits() == canonical.to_bits();
        if !axis_aligned || exact_axis_scale {
            let local_transform = AffineTransform::scale(canonical, canonical)?;
            let to_device = if axis_aligned {
                AffineTransform::translation(m4, m5)?
            } else {
                transform.concat(AffineTransform::scale(1.0 / canonical, 1.0 / canonical)?)?
            };
            return Ok(DecomposedPathTransform {
                local_key: LocalTransformKey::Uniform(canonical.to_bits()),
                local_transform,
                to_device,
            });
        }
    }
    let local_transform = AffineTransform::new([m0, m1, m2, m3, 0.0, 0.0])?;
    let to_device = AffineTransform::translation(m4, m5)?;
    Ok(DecomposedPathTransform {
        local_key: LocalTransformKey::Linear([m0, m1, m2, m3].map(canonical_bits)),
        local_transform,
        to_device,
    })
}

fn similarity_scale(transform: AffineTransform) -> Option<f64> {
    let [a, b, c, d, ..] = transform.matrix();
    let first = a * a + b * b;
    let second = c * c + d * d;
    let largest = first.max(second);
    if largest == 0.0 || !largest.is_finite() {
        return None;
    }
    let dot = a * c + b * d;
    let limit = SIMILARITY_RELATIVE_TOLERANCE * largest;
    if (first - second).abs() <= limit && dot.abs() <= limit {
        let scale = libm::sqrt(f64::midpoint(first, second));
        (scale > 0.0 && scale.is_finite()).then_some(scale)
    } else {
        None
    }
}

fn canonical_scale(scale: f64) -> f64 {
    let shrunk = scale * (1.0 - SIMILARITY_RELATIVE_TOLERANCE);
    let bits = shrunk.to_bits();
    let Some(biased) = bits.checked_add(SCALE_QUANTIZATION_STEP - 1) else {
        return scale;
    };
    let rounded = f64::from_bits(biased & !(SCALE_QUANTIZATION_STEP - 1));
    if rounded.is_finite() && rounded > 0.0 && rounded >= shrunk {
        rounded
    } else {
        scale
    }
}

fn transform_segments(
    segments: &[FlatSegment],
    transform: AffineTransform,
) -> Result<Vec<FlatSegment>, DrawError> {
    let mut transformed = Vec::with_capacity(segments.len());
    for segment in segments {
        let [sx, sy] = segment.start();
        let [ex, ey] = segment.end();
        let (x0, y0) = transform.apply(sx, sy);
        let (x1, y1) = transform.apply(ex, ey);
        if (x0, y0) != (x1, y1) {
            transformed.push(
                FlatSegment::new([x0, y0], [x1, y1])
                    .map_err(|_not_finite| DrawError::GeometryOverflow)?,
            );
        }
    }
    Ok(transformed)
}

#[derive(Clone, Debug, PartialEq)]
pub struct PrimitiveOp {
    shape: PrimitiveShape,
    paint: PrimitivePaint,
    paint_from_local: AffineTransform,
    clip: Option<ClipStack>,
    placement: Placement,
    group_opacity: Option<UnitInterval>,
    bounds: PixelRect,
}

impl PrimitiveOp {
    pub fn lower(
        command: &PrimitiveCommand,
        scope: LoweringScope,
        shapes: &mut ShapeArena,
        paths: &mut PathCache,
    ) -> Result<Option<Self>, DrawError> {
        Self::lowered(command, scope, shapes, paths).map_err(DrawError::lowering(command.kind()))
    }

    fn lowered(
        command: &PrimitiveCommand,
        scope: LoweringScope,
        shapes: &mut ShapeArena,
        paths: &mut PathCache,
    ) -> Result<Option<Self>, DrawError> {
        let transform = scope.transform;
        let lowered = match command {
            PrimitiveCommand::FillRoundedRect { shape, paint } => {
                Some(LoweredShape::of_rounded_rect(
                    *shape,
                    PrimitivePaint::Brushed(paint.clone()),
                    transform,
                    shapes,
                )?)
            }
            PrimitiveCommand::FillBand {
                outer,
                inner,
                paint,
            } => Some(LoweredShape::of_band(
                [*outer, *inner],
                paint,
                transform,
                shapes,
            )?),
            PrimitiveCommand::FillField { field, area, paint } => {
                FieldShape::lowered(field, *area, transform, shapes)?.map(|field| LoweredShape {
                    bounds: field.bounds(),
                    shape: PrimitiveShape::Field(field),
                    paint: PrimitivePaint::Brushed(paint.clone()),
                })
            }
            PrimitiveCommand::FillPath { path, rule, paint } => {
                LoweredShape::of_path(paths.lowered(path, None, transform)?, *rule, paint)
            }
            PrimitiveCommand::StrokePath {
                path,
                stroke,
                paint,
            } => LoweredShape::of_path(
                paths.lowered(path, Some(*stroke), transform)?,
                FillRule::NonZero,
                paint,
            ),
            PrimitiveCommand::RoundedShadow(shadow) => {
                let (params, caster) = ShadowParameters::lowered(shadow, transform, scope.blend)?;
                Some(LoweredShape {
                    shape: PrimitiveShape::Shadow {
                        caster: shapes.push(caster),
                        params,
                    },
                    paint: PrimitivePaint::Brushed(Paint::solid(shadow.color)),
                    bounds: params.bounds(),
                })
            }
            PrimitiveCommand::DrawImage(brush) => Some(LoweredShape::of_rounded_rect(
                RoundedRect::sharp(brush.destination),
                PrimitivePaint::Image(Arc::clone(brush)),
                transform,
                shapes,
            )?),
            PrimitiveCommand::DrawGlyphs { run, paint } => {
                let glyphs = GlyphsShape::new(run, transform)?;
                Some(LoweredShape {
                    bounds: glyphs.bounds(),
                    shape: PrimitiveShape::Glyphs(glyphs),
                    paint: PrimitivePaint::Brushed(paint.clone()),
                })
            }
            PrimitiveCommand::RunProgram { region, call } => Some(LoweredShape::of_rounded_rect(
                *region,
                PrimitivePaint::Program(call.placed(transform)?),
                transform,
                shapes,
            )?),
        };
        let Some(LoweredShape {
            shape,
            paint,
            bounds,
        }) = lowered
        else {
            return Ok(None);
        };
        let paint_from_local = paint_from_local_for(&paint, transform)?;
        Ok(Some(Self {
            shape,
            paint,
            paint_from_local,
            clip: scope.clip,
            placement: scope.placement(),
            group_opacity: None,
            bounds,
        }))
    }

    pub(crate) fn folded_into_group(self, opacity: UnitInterval) -> Self {
        Self {
            group_opacity: Some(opacity),
            ..self
        }
    }

    #[must_use]
    pub const fn shape(&self) -> &PrimitiveShape {
        &self.shape
    }

    #[must_use]
    pub const fn paint(&self) -> &PrimitivePaint {
        &self.paint
    }

    #[must_use]
    pub const fn paint_from_local(&self) -> AffineTransform {
        self.paint_from_local
    }

    pub fn paint_from_device(&self) -> Result<AffineTransform, DrawError> {
        let [x, y] = self.placement.offset().map(f64::from);
        (self.paint_from_local).concat(AffineTransform::translation(-x, -y)?)
    }

    #[must_use]
    pub const fn clip(&self) -> Option<ClipStack> {
        self.clip
    }

    #[must_use]
    pub const fn placement(&self) -> Placement {
        self.placement
    }

    #[must_use]
    pub const fn group_opacity(&self) -> Option<UnitInterval> {
        self.group_opacity
    }

    #[must_use]
    pub const fn blend(&self) -> BlendMode {
        self.paint.blend()
    }

    #[must_use]
    pub const fn bounds(&self) -> PixelRect {
        self.bounds
    }

    #[must_use]
    pub fn visible_local_bounds(&self) -> Option<PixelRect> {
        match self.clip.and_then(|clip| clip.bounds()) {
            Some(bounds) => self.bounds.intersect(bounds),
            None => (!self.bounds.is_empty()).then_some(self.bounds),
        }
    }

    #[must_use]
    pub fn blend_over(
        &self,
        source: WorkingPixel,
        destination: WorkingPixel,
        coverage: UnitInterval,
    ) -> WorkingPixel {
        let blend = self.paint.blend();
        let coverage = coverage.get();
        match self.group_opacity {
            None => blend.apply(source, destination, coverage),
            Some(opacity) => BlendMode::SrcOver.apply_full(
                blend.apply(source, WorkingPixel::TRANSPARENT, coverage) * opacity.get(),
                destination,
            ),
        }
    }
}

struct LoweredShape {
    shape: PrimitiveShape,
    paint: PrimitivePaint,
    bounds: PixelRect,
}

impl LoweredShape {
    fn of_rounded_rect(
        shape: RoundedRect,
        paint: PrimitivePaint,
        transform: AffineTransform,
        shapes: &mut ShapeArena,
    ) -> Result<Self, DrawError> {
        let shape = RoundedRectShape::new(shape, transform)?;
        Ok(Self {
            shape: PrimitiveShape::RoundedRect(shapes.push(shape)),
            paint,
            bounds: shape.bounds(),
        })
    }

    fn of_band(
        [outer, inner]: [RoundedRect; 2],
        paint: &Paint,
        transform: AffineTransform,
        shapes: &mut ShapeArena,
    ) -> Result<Self, DrawError> {
        let outer = RoundedRectShape::new(outer, transform)?;
        let inner = RoundedRectShape::new(inner, transform)?;
        Ok(Self {
            shape: PrimitiveShape::Band {
                outer: shapes.push(outer),
                inner: shapes.push(inner),
            },
            paint: PrimitivePaint::Brushed(paint.clone()),
            bounds: outer.bounds(),
        })
    }

    fn of_path(lowered: Option<LoweredPath>, rule: FillRule, paint: &Paint) -> Option<Self> {
        let lowered = lowered?;
        let shape = match lowered {
            LoweredPath::Exact(geometry) => PathShape::from_cached_exact(geometry, rule),
            LoweredPath::Canonical {
                canonical,
                materialized,
                bounds,
            } => PathShape::from_validated_canonical(canonical, materialized, bounds, rule),
        };
        Some(Self {
            bounds: shape.bounds(),
            shape: PrimitiveShape::Path(shape),
            paint: PrimitivePaint::Brushed(paint.clone()),
        })
    }
}

fn paint_from_local_for(
    paint: &PrimitivePaint,
    transform: AffineTransform,
) -> Result<AffineTransform, DrawError> {
    match paint {
        PrimitivePaint::Brushed(Paint {
            brush: Brush::Solid(_),
            ..
        }) => Ok(AffineTransform::IDENTITY),
        PrimitivePaint::Brushed(_) | PrimitivePaint::Image(_) | PrimitivePaint::Program(_) => {
            transform.inverse()
        }
    }
}

#[cfg(test)]
mod tests;
