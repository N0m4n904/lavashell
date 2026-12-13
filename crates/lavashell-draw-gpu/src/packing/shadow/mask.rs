// SPDX-License-Identifier: GPL-3.0-only
use super::super::Packing;
use crate::error::GpuDrawError;
use crate::frame_inputs::ExternalSamplingKey;
use crate::glyph_pages::{AtlasPage, ShadowMaskRender};
use crate::word_space::{narrow_to_f32, rect_edges};
use lavashell_draw::{
    AtlasSlot, OptionalAtlasReservation, PrimitiveOp, PrimitivePaint, ShadowMaskPlan,
    ShadowParameters,
};
use lavashell_draw_shaders::records::{BilinearMaskRecord, ShadowMaskConstants};

impl<Sampling: ExternalSamplingKey> Packing<'_, Sampling> {
    pub(super) fn try_cached_shadow_mask(
        &mut self,
        op: &PrimitiveOp,
        params: &ShadowParameters,
    ) -> Result<Option<(AtlasPage, u32)>, GpuDrawError> {
        if matches!(op.paint(), PrimitivePaint::Program(_)) {
            return Ok(None);
        }
        let max_side = self.atlas.largest_page_side();
        let precision = self.working_space.shadow_mask_precision(op.paint());
        let Some(plan) = ShadowMaskPlan::of(params, max_side, precision) else {
            return Ok(None);
        };
        let slot = match self
            .atlas
            .try_reserve_optional(plan.key(), plan.format(), plan.extent())
        {
            OptionalAtlasReservation::Resident(slot) => slot,
            OptionalAtlasReservation::Reserved(slot) => {
                let constants = shadow_mask_constants(&plan, params, &slot)?;
                self.data.shadow_mask_renders.push(ShadowMaskRender {
                    slot,
                    precision,
                    constants,
                });
                slot
            }
            OptionalAtlasReservation::NoRoom => {
                self.op_used_optional_fallback = true;
                return Ok(None);
            }
        };
        self.read_mask(plan.key());
        let [origin_x, origin_y] = plan.origin();
        let [step_x, step_y] = plan.step();
        let record = BilinearMaskRecord {
            tile: [slot.left, slot.top, slot.width, slot.height],
            mapping: narrow_to_f32([
                origin_x,
                origin_y,
                1.0 / f64::from(step_x),
                1.0 / f64::from(step_y),
            ])?,
        };
        let at = self.range().words.push(&record)?;
        Ok(Some((AtlasPage::of(&slot), at)))
    }
}

fn shadow_mask_constants(
    plan: &ShadowMaskPlan,
    params: &ShadowParameters,
    slot: &AtlasSlot,
) -> Result<ShadowMaskConstants, GpuDrawError> {
    let matrix = params.local_from_device().matrix();
    let [origin_x, origin_y] = plan.origin();
    let [top_left, top_right, bottom_right, bottom_left] = (params.radii())
        .clockwise_from_top_left()
        .map(|radius| [radius.x(), radius.y()]);
    let pair = |[a, b]: [f64; 2], [c, d]: [f64; 2]| narrow_to_f32([a, b, c, d]);
    Ok(ShadowMaskConstants {
        caster: narrow_to_f32(rect_edges(params.rect()))?,
        upper_corners: pair(top_left, top_right)?,
        lower_corners: pair(bottom_right, bottom_left)?,
        x_map: narrow_to_f32([
            matrix[0],
            matrix[4],
            params.sigma().get(),
            params.integration_reach(),
        ])?,
        y_map: narrow_to_f32([matrix[3], matrix[5], origin_x, origin_y])?,
        cell_offset: [slot.left, slot.top],
        step: plan.step(),
    })
}
