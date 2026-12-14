// SPDX-License-Identifier: GPL-3.0-only
use super::gradient::has_eligible_ramp_geometry;
use crate::error::GpuDrawError;
use crate::steps::RootStart;
use crate::word_space::narrow_to_f32;
use lavashell_draw::{
    BackdropBlurPass, BatchOpSegment, BlendMode, Brush, ExecutionPlan, FrameCache, GeometryPass,
    GlyphAtlas, GlyphMaskKind, GradientSpec, GradientStops, InterpolationSpace, LoweredLeafOps,
    MaskPrecision, OutputColorSpace, OutputHeadroom, Paint, PassKind, PositiveScalar, PrimitiveOp,
    PrimitivePaint, PrimitiveShape, RampEncoding, RampMaskKey, RampMaskSpec, TargetStart,
    UnitInterval, WorkingColor, WorkingTargetId,
};
pub(super) use prepared_ramps::PreparedSrgbRamps;
use prepared_ramps::{CachedRamp, CachedRampOutcome, LeafSrgbSupport};
use std::sync::Arc;

mod prepared_ramps;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum WorkingSpace {
    #[default]
    LinearRec2020,
    LinearSrgb,
}

impl WorkingSpace {
    pub(super) const fn path_mask_precision(self) -> MaskPrecision {
        match self {
            Self::LinearSrgb => MaskPrecision::Unorm8,
            Self::LinearRec2020 => MaskPrecision::Float16,
        }
    }

    pub(super) fn shadow_mask_precision(self, paint: &PrimitivePaint) -> MaskPrecision {
        match (self, paint) {
            (
                Self::LinearSrgb,
                PrimitivePaint::Brushed(Paint {
                    brush: Brush::Solid(color),
                    ..
                }),
            ) => MaskPrecision::for_srgb_shadow(*color),
            _ => MaskPrecision::Float16,
        }
    }
}

pub(super) fn is_opaque_overwrite(op: &PrimitiveOp, stops: &GradientStops) -> bool {
    stops.all_opaque()
        && (op.group_opacity()).is_none_or(|opacity| opacity == UnitInterval::ONE)
        && matches!(op.blend(), BlendMode::Src | BlendMode::SrcOver)
}

pub(super) fn srgb_ramp_clamped(op: &PrimitiveOp, spec: &GradientSpec) -> bool {
    matches!(
        spec.interpolation(),
        InterpolationSpace::Oklab | InterpolationSpace::Oklch(_)
    ) && is_opaque_overwrite(op, spec.stops())
}

pub(super) fn ramp_encoding_for(
    space: WorkingSpace,
    op: &PrimitiveOp,
    spec: &GradientSpec,
) -> RampEncoding {
    match space {
        WorkingSpace::LinearRec2020 => RampEncoding::LinearRec2020F16,
        WorkingSpace::LinearSrgb if srgb_ramp_clamped(op, spec) => {
            RampEncoding::SrgbRgba8OpaqueClamped
        }
        WorkingSpace::LinearSrgb => RampEncoding::SrgbRgba8,
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum SrgbSupport {
    Eligible,
    RequiresRec2020,
}

enum OpSrgbClass<'op> {
    Eligible,
    Gradient(&'op Arc<GradientSpec>),
    RequiresRec2020,
}

fn classify_op_srgb(op: &PrimitiveOp) -> OpSrgbClass<'_> {
    if let PrimitiveShape::Glyphs(glyphs) = op.shape()
        && matches!(
            glyphs.run().kind(),
            GlyphMaskKind::SubpixelRgb | GlyphMaskKind::SubpixelBgr
        )
    {
        return OpSrgbClass::RequiresRec2020;
    }
    match op.paint() {
        PrimitivePaint::Program(_) | PrimitivePaint::Image(_) => OpSrgbClass::RequiresRec2020,
        PrimitivePaint::Brushed(Paint {
            brush: Brush::Solid(color),
            ..
        }) => {
            if color.to_srgb_premultiplied().is_none() {
                OpSrgbClass::RequiresRec2020
            } else {
                OpSrgbClass::Eligible
            }
        }
        PrimitivePaint::Brushed(Paint {
            brush: Brush::Gradient(spec),
            ..
        }) => OpSrgbClass::Gradient(spec),
    }
}

struct SrgbEligibility<'frame> {
    plan: &'frame ExecutionPlan,
    atlas: &'frame GlyphAtlas,
    rejected_ramps: &'frame mut FrameCache<RampMaskKey, ()>,
    prepared_ramps: &'frame mut PreparedSrgbRamps,
}

pub(super) fn premultiplied_in(
    color: WorkingColor,
    space: WorkingSpace,
) -> Result<[f32; 4], GpuDrawError> {
    let channels = match space {
        WorkingSpace::LinearRec2020 => color.to_premultiplied().channels(),
        WorkingSpace::LinearSrgb => color
            .to_srgb_premultiplied()
            .ok_or(GpuDrawError::OutOfSrgbGamutColor)?,
    };
    Ok(narrow_to_f32(channels)?)
}

pub(super) fn prepare_srgb_working_space(
    plan: &ExecutionPlan,
    output_space: OutputColorSpace,
    root_start: RootStart,
    atlas: &GlyphAtlas,
    rejected_srgb_ramps: &mut FrameCache<RampMaskKey, ()>,
    prepared_ramps: &mut PreparedSrgbRamps,
) -> Result<WorkingSpace, GpuDrawError> {
    prepared_ramps.start_frame();
    rejected_srgb_ramps.start_frame();
    if output_space != OutputColorSpace::SrgbRgba8EncodedOnWrite
        || output_space.headroom() != OutputHeadroom::Bounded(PositiveScalar::ONE)
        || root_start != RootStart::Planned
        || plan.offscreen_target_count() != 0
    {
        return Ok(WorkingSpace::LinearRec2020);
    }

    let mut state = SrgbEligibility {
        plan,
        atlas,
        rejected_ramps: rejected_srgb_ramps,
        prepared_ramps,
    };

    for pass in plan.passes() {
        let support = match pass {
            PassKind::CompositeTarget(_) => SrgbSupport::RequiresRec2020,
            PassKind::BackdropBlur(backdrop) => check_backdrop(backdrop),
            PassKind::Geometry(geometry) => state.check_geometry(geometry)?,
        };
        if support == SrgbSupport::RequiresRec2020 {
            state.prepared_ramps.clear();
            return Ok(WorkingSpace::LinearRec2020);
        }
    }

    Ok(WorkingSpace::LinearSrgb)
}

fn check_backdrop(backdrop: &BackdropBlurPass) -> SrgbSupport {
    if backdrop.target() != WorkingTargetId::ROOT || !backdrop.enclosing_groups().is_empty() {
        return SrgbSupport::RequiresRec2020;
    }
    if let Some(tint) = backdrop.tint()
        && tint.to_srgb_premultiplied().is_none()
    {
        return SrgbSupport::RequiresRec2020;
    }
    SrgbSupport::Eligible
}

impl SrgbEligibility<'_> {
    fn check_geometry(&mut self, geometry: &GeometryPass) -> Result<SrgbSupport, GpuDrawError> {
        if geometry.target() != WorkingTargetId::ROOT {
            return Ok(SrgbSupport::RequiresRec2020);
        }
        match geometry.start() {
            Some(TargetStart::CopyOf(_)) => return Ok(SrgbSupport::RequiresRec2020),
            Some(TargetStart::FrameClear(color) | TargetStart::Clear(color))
                if color.to_srgb_premultiplied().is_none() =>
            {
                return Ok(SrgbSupport::RequiresRec2020);
            }
            Some(TargetStart::FrameClear(_) | TargetStart::Clear(_)) | None => {}
        }
        for batch in self.plan.batches_of(geometry) {
            if !batch.blend().is_linear_srgb_target_invariant() {
                return Ok(SrgbSupport::RequiresRec2020);
            }
            for segment in self.plan.batch_segments(batch) {
                if let Some(leaf) = segment.shared_leaf() {
                    match self.leaf_srgb_support(leaf) {
                        LeafSrgbSupport::Eligible => continue,
                        LeafSrgbSupport::RequiresRec2020
                            if matches!(segment, BatchOpSegment::SharedLeaf { .. }) =>
                        {
                            return Ok(SrgbSupport::RequiresRec2020);
                        }
                        LeafSrgbSupport::NeedsGradientCheck => {
                            for op in segment.ops() {
                                if let PrimitivePaint::Brushed(Paint {
                                    brush: Brush::Gradient(spec),
                                    ..
                                }) = op.paint()
                                    && self.check_gradient(spec, op)?
                                        == SrgbSupport::RequiresRec2020
                                {
                                    return Ok(SrgbSupport::RequiresRec2020);
                                }
                            }
                            continue;
                        }
                        LeafSrgbSupport::RequiresRec2020 => {}
                    }
                }
                for op in segment.ops() {
                    if self.check_op(op)? == SrgbSupport::RequiresRec2020 {
                        return Ok(SrgbSupport::RequiresRec2020);
                    }
                }
            }
        }
        Ok(SrgbSupport::Eligible)
    }

    fn leaf_srgb_support(&mut self, leaf: &LoweredLeafOps) -> LeafSrgbSupport {
        if let Some(cached) = self.prepared_ramps.cached_leaf_srgb(leaf.lowering()) {
            return cached;
        }
        let mut support = LeafSrgbSupport::Eligible;
        for op in leaf.ops() {
            match classify_op_srgb(op) {
                OpSrgbClass::Eligible => {}
                OpSrgbClass::Gradient(_) => support = LeafSrgbSupport::NeedsGradientCheck,
                OpSrgbClass::RequiresRec2020 => {
                    support = LeafSrgbSupport::RequiresRec2020;
                    break;
                }
            }
        }
        self.prepared_ramps
            .cache_leaf_srgb(leaf.lowering().clone(), support);
        support
    }

    fn check_op(&mut self, op: &PrimitiveOp) -> Result<SrgbSupport, GpuDrawError> {
        match classify_op_srgb(op) {
            OpSrgbClass::Eligible => Ok(SrgbSupport::Eligible),
            OpSrgbClass::RequiresRec2020 => Ok(SrgbSupport::RequiresRec2020),
            OpSrgbClass::Gradient(spec) => self.check_gradient(spec, op),
        }
    }

    fn check_gradient(
        &mut self,
        spec: &Arc<GradientSpec>,
        op: &PrimitiveOp,
    ) -> Result<SrgbSupport, GpuDrawError> {
        let Some(srgb_stops) = spec.stops().validate_srgb() else {
            return Ok(SrgbSupport::RequiresRec2020);
        };
        let interpolation = spec.interpolation();
        let opaque_overwrite = is_opaque_overwrite(op, srgb_stops.stops());
        if !opaque_overwrite
            && !self
                .prepared_ramps
                .stays_in_srgb_gamut(srgb_stops, interpolation)
        {
            return Ok(SrgbSupport::RequiresRec2020);
        }
        let clamped = srgb_ramp_clamped(op, spec);
        if !has_eligible_ramp_geometry(spec, op.paint_from_local(), self.atlas.largest_page_side())
        {
            return Ok(SrgbSupport::Eligible);
        }
        if let Some(cached) = self
            .prepared_ramps
            .cached_ramp(spec.stops(), interpolation, clamped)
        {
            match cached {
                CachedRamp::Ineligible | CachedRamp::AlreadyPrepared => {
                    return Ok(SrgbSupport::Eligible);
                }
                CachedRamp::Rejected(ramp_key) => {
                    if self.rejected_ramps.get(ramp_key).is_none() {
                        self.rejected_ramps.insert(ramp_key.clone(), ());
                    }
                    return Ok(SrgbSupport::Eligible);
                }
                CachedRamp::Key(atlas_key) => {
                    if self.atlas.contains_mask(atlas_key) {
                        let atlas_key = atlas_key.clone();
                        self.prepared_ramps.note_existing(atlas_key);
                        return Ok(SrgbSupport::Eligible);
                    }
                }
            }
        }
        let Some(ramp) = RampMaskSpec::of_validated_srgb(srgb_stops, interpolation, clamped) else {
            self.prepared_ramps.cache_ramp(
                spec.stops(),
                interpolation,
                clamped,
                CachedRampOutcome::Ineligible,
            );
            return Ok(SrgbSupport::Eligible);
        };
        if self.rejected_ramps.get(ramp.ramp_key()).is_some() {
            self.prepared_ramps.cache_ramp(
                spec.stops(),
                interpolation,
                clamped,
                CachedRampOutcome::Rejected(ramp.ramp_key().clone()),
            );
            return Ok(SrgbSupport::Eligible);
        }
        let atlas_key = ramp.key();
        if self.atlas.contains_mask(&atlas_key) {
            self.prepared_ramps.cache_ramp(
                spec.stops(),
                interpolation,
                clamped,
                CachedRampOutcome::Key(atlas_key.clone()),
            );
            self.prepared_ramps.note_existing(atlas_key);
        } else if self.prepared_ramps.has_missing(ramp.ramp_key()) {
            self.prepared_ramps.cache_ramp(
                spec.stops(),
                interpolation,
                clamped,
                CachedRampOutcome::Key(atlas_key),
            );
        } else if let Some(mask) = ramp.rasterize()? {
            self.prepared_ramps.cache_ramp(
                spec.stops(),
                interpolation,
                clamped,
                CachedRampOutcome::Key(atlas_key),
            );
            self.prepared_ramps
                .note_missing(ramp.ramp_key().clone(), mask);
        } else {
            self.prepared_ramps.cache_ramp(
                spec.stops(),
                interpolation,
                clamped,
                CachedRampOutcome::Rejected(ramp.ramp_key().clone()),
            );
            self.rejected_ramps.insert(ramp.ramp_key().clone(), ());
        }
        Ok(SrgbSupport::Eligible)
    }
}

#[cfg(test)]
mod tests;
