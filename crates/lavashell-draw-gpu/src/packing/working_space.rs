// SPDX-License-Identifier: GPL-3.0-only
use super::gradient::has_eligible_ramp_geometry;
use crate::error::GpuDrawError;
use crate::steps::RootStart;
use crate::word_space::narrow_to_f32;
use lavashell_draw::{
    AtlasMaskKey, AtlasSlot, BackdropBlurPass, BlendMode, Brush, ExecutionPlan, FastHashBuilder,
    FrameCache, GeometryPass, GlyphAtlas, GlyphMask, GlyphMaskKind, GradientSpec, GradientStops,
    InterpolationSpace, MaskPrecision, OutputColorSpace, OutputHeadroom, Paint, PassKind,
    PositiveScalar, PrimitiveOp, PrimitivePaint, PrimitiveShape, RampEncoding, RampMaskKey,
    RampMaskSpec, TargetStart, UnitInterval, WorkingColor, WorkingTargetId,
};
use std::borrow::Borrow;
use std::collections::HashSet;
use std::hash::{Hash, Hasher};
use std::sync::{Arc, Weak};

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

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
struct PreparedRampLookup {
    spec_addr: usize,
    clamped: bool,
}

struct PreparedRampKey {
    lookup: PreparedRampLookup,
    pin: Weak<GradientSpec>,
}

impl PartialEq for PreparedRampKey {
    fn eq(&self, other: &Self) -> bool {
        self.lookup == other.lookup && std::ptr::eq(self.pin.as_ptr(), other.pin.as_ptr())
    }
}

impl Eq for PreparedRampKey {}

impl Hash for PreparedRampKey {
    fn hash<H: Hasher>(&self, state: &mut H) {
        self.lookup.hash(state);
    }
}

impl Borrow<PreparedRampLookup> for PreparedRampKey {
    fn borrow(&self) -> &PreparedRampLookup {
        &self.lookup
    }
}

#[derive(Clone)]
enum CachedRampOutcome {
    Ineligible,
    Key(AtlasMaskKey),
}

#[derive(Default)]
pub(super) struct PreparedSrgbRamps {
    existing: Vec<AtlasMaskKey>,
    missing: Vec<(RampMaskKey, GlyphMask)>,
    uploaded: Vec<(RampMaskKey, AtlasSlot)>,
    existing_keys: HashSet<AtlasMaskKey, FastHashBuilder>,
    missing_keys: HashSet<RampMaskKey, FastHashBuilder>,
    cached_ramps: FrameCache<PreparedRampKey, CachedRampOutcome>,
}

impl PreparedSrgbRamps {
    pub(super) fn is_empty(&self) -> bool {
        self.existing.is_empty() && self.missing.is_empty()
    }

    pub(super) fn existing(&self) -> &[AtlasMaskKey] {
        &self.existing
    }

    pub(super) fn missing(&self) -> &[(RampMaskKey, GlyphMask)] {
        &self.missing
    }

    pub(super) fn set_uploaded(&mut self, uploaded: Vec<(RampMaskKey, AtlasSlot)>) {
        self.uploaded = uploaded;
    }

    pub(super) fn take_uploaded(&mut self) -> Vec<(RampMaskKey, AtlasSlot)> {
        std::mem::take(&mut self.uploaded)
    }

    pub(super) fn clear(&mut self) {
        self.existing.clear();
        self.missing.clear();
        self.uploaded.clear();
        self.existing_keys.clear();
        self.missing_keys.clear();
    }

    fn start_frame(&mut self) {
        self.clear();
        self.cached_ramps.start_frame();
    }

    pub(super) fn take_missing(&mut self, key: &RampMaskKey) -> Option<GlyphMask> {
        if !self.missing_keys.remove(key) {
            return None;
        }
        let index = (self.missing.iter()).position(|(held, _)| held == key)?;
        Some(self.missing.swap_remove(index).1)
    }

    fn has_existing(&self, key: &AtlasMaskKey) -> bool {
        self.existing_keys.contains(key)
    }

    fn has_missing(&self, key: &RampMaskKey) -> bool {
        self.missing_keys.contains(key)
    }

    fn note_existing(&mut self, key: AtlasMaskKey) {
        if self.existing_keys.insert(key.clone()) {
            self.existing.push(key);
        }
    }

    fn note_missing(&mut self, key: RampMaskKey, mask: GlyphMask) {
        if self.missing_keys.insert(key.clone()) {
            self.missing.push((key, mask));
        }
    }

    fn cached_ramp(&mut self, lookup: &PreparedRampLookup) -> Option<CachedRampOutcome> {
        self.cached_ramps.get(lookup).cloned()
    }

    fn cache_ramp(
        &mut self,
        lookup: PreparedRampLookup,
        spec: &Arc<GradientSpec>,
        outcome: CachedRampOutcome,
    ) {
        self.cached_ramps.insert(
            PreparedRampKey {
                lookup,
                pin: Arc::downgrade(spec),
            },
            outcome,
        );
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum SrgbSupport {
    Eligible,
    RequiresRec2020,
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
            for op in self.plan.ops_of(batch) {
                if self.check_op(op)? == SrgbSupport::RequiresRec2020 {
                    return Ok(SrgbSupport::RequiresRec2020);
                }
            }
        }
        Ok(SrgbSupport::Eligible)
    }

    fn check_op(&mut self, op: &PrimitiveOp) -> Result<SrgbSupport, GpuDrawError> {
        if let PrimitiveShape::Glyphs(glyphs) = op.shape()
            && matches!(
                glyphs.run().kind(),
                GlyphMaskKind::SubpixelRgb | GlyphMaskKind::SubpixelBgr
            )
        {
            return Ok(SrgbSupport::RequiresRec2020);
        }
        match op.paint() {
            PrimitivePaint::Program(_) | PrimitivePaint::Image(_) => {
                return Ok(SrgbSupport::RequiresRec2020);
            }
            PrimitivePaint::Brushed(Paint {
                brush: Brush::Solid(color),
                ..
            }) => {
                if color.to_srgb_premultiplied().is_none() {
                    return Ok(SrgbSupport::RequiresRec2020);
                }
            }
            PrimitivePaint::Brushed(Paint {
                brush: Brush::Gradient(spec),
                ..
            }) => {
                return self.check_gradient(spec, op);
            }
        }
        Ok(SrgbSupport::Eligible)
    }

    fn check_gradient(
        &mut self,
        spec: &Arc<GradientSpec>,
        op: &PrimitiveOp,
    ) -> Result<SrgbSupport, GpuDrawError> {
        let Some(srgb_stops) = spec.stops().validate_srgb() else {
            return Ok(SrgbSupport::RequiresRec2020);
        };
        let opaque_overwrite = is_opaque_overwrite(op, srgb_stops.stops());
        if !opaque_overwrite && !srgb_stops.stays_in_srgb_gamut(spec.interpolation()) {
            return Ok(SrgbSupport::RequiresRec2020);
        }
        let clamped = srgb_ramp_clamped(op, spec);
        if !has_eligible_ramp_geometry(spec, op.paint_from_local(), self.atlas.largest_page_side())
        {
            return Ok(SrgbSupport::Eligible);
        }
        let lookup = PreparedRampLookup {
            spec_addr: std::ptr::from_ref(spec.as_ref()).addr(),
            clamped,
        };
        if let Some(cached) = self.prepared_ramps.cached_ramp(&lookup) {
            match cached {
                CachedRampOutcome::Ineligible => return Ok(SrgbSupport::Eligible),
                CachedRampOutcome::Key(atlas_key) => {
                    if self.prepared_ramps.has_existing(&atlas_key)
                        || matches!(
                            &atlas_key,
                            AtlasMaskKey::Ramp(ramp_key)
                                if self.prepared_ramps.has_missing(ramp_key)
                        )
                    {
                        return Ok(SrgbSupport::Eligible);
                    }
                    if self.atlas.contains_mask(&atlas_key) {
                        self.prepared_ramps.note_existing(atlas_key);
                        return Ok(SrgbSupport::Eligible);
                    }
                }
            }
        }
        let Some(ramp) = RampMaskSpec::of_validated_srgb(srgb_stops, spec.interpolation(), clamped)
        else {
            self.prepared_ramps
                .cache_ramp(lookup, spec, CachedRampOutcome::Ineligible);
            return Ok(SrgbSupport::Eligible);
        };
        if self.rejected_ramps.get(ramp.ramp_key()).is_some() {
            return Ok(SrgbSupport::Eligible);
        }
        let atlas_key = ramp.key();
        if self.atlas.contains_mask(&atlas_key) {
            self.prepared_ramps
                .cache_ramp(lookup, spec, CachedRampOutcome::Key(atlas_key.clone()));
            self.prepared_ramps.note_existing(atlas_key);
        } else if self.prepared_ramps.has_missing(ramp.ramp_key()) {
            self.prepared_ramps
                .cache_ramp(lookup, spec, CachedRampOutcome::Key(atlas_key));
        } else if let Some(mask) = ramp.rasterize()? {
            self.prepared_ramps
                .cache_ramp(lookup, spec, CachedRampOutcome::Key(atlas_key));
            self.prepared_ramps
                .note_missing(ramp.ramp_key().clone(), mask);
        } else {
            self.rejected_ramps.insert(ramp.ramp_key().clone(), ());
        }
        Ok(SrgbSupport::Eligible)
    }
}

#[cfg(test)]
mod tests;
