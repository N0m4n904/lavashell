// SPDX-License-Identifier: GPL-3.0-only
use crate::error::WebGpuDrawError;
use crate::frame_passes::{DrawBindings, PassPlanner};
use crate::glyph_pages::{SurfaceGlyphs, slot_region};
use crate::pipelines::PipelineKey;
use lavashell_draw_gpu::{CountedValue, ShadowMaskRender, group_shadow_masks_by_page};
use lavashell_webgpu::ColorLoad;

pub(crate) fn plan_shadow_masks<'frame>(
    passes: &mut PassPlanner<'frame>,
    glyphs: &'frame SurfaceGlyphs,
    renders: &[ShadowMaskRender],
) -> Result<(), WebGpuDrawError> {
    for group in group_shadow_masks_by_page(renders) {
        let key = PipelineKey::ShadowMask(group.precision);
        let mut draws = Vec::with_capacity(group.renders.len());
        for render in group.renders {
            let scissor = slot_region(&render.slot)
                .ok_or(WebGpuDrawError::too_large(CountedValue::PixelCoordinate))?;
            draws.push(passes.cover(
                key,
                DrawBindings::ConstantsOnly,
                &render.constants,
                scissor,
            )?);
        }
        passes.render(glyphs.view(group.page)?, ColorLoad::Keep, draws);
    }
    Ok(())
}
