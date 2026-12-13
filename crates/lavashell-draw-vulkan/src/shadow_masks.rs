// SPDX-License-Identifier: GPL-3.0-only
use crate::error::{BackendStep, VulkanDrawError};
use crate::glyph_pages::SurfaceGlyphs;
use crate::pipelines::{PipelineKey, Pipelines};
use crate::sampled_state::SAMPLED;
use crate::steps::{FrameData, ImageTexture, Step};
use ash::vk;
use lavashell_draw::AtlasSlot;
use lavashell_draw_gpu::{AtlasPage, CountedValue, ShadowMaskRender, group_shadow_masks_by_page};
use lavashell_draw_shaders::COVER_TRIANGLE_VERTICES;
use lavashell_vulkan::{Recording, ShaderStage};

pub(crate) fn shadow_mask_pipelines(
    renders: &[ShadowMaskRender],
) -> impl Iterator<Item = PipelineKey> + '_ {
    renders
        .iter()
        .map(|render| PipelineKey::ShadowMask(render.precision))
}

pub(crate) fn frame_atlas_pages(frame: &FrameData) -> impl Iterator<Item = AtlasPage> + '_ {
    let uploaded = (frame.mask_uploads.iter()).map(|upload| AtlasPage::of(&upload.slot));
    let rendered = (frame.shadow_mask_renders.iter()).map(|render| AtlasPage::of(&render.slot));
    let read = (frame.steps.iter()).flat_map(Step::runs).flat_map(|run| {
        let ramp = match &run.image {
            Some(ImageTexture::Atlas(page)) => Some(*page),
            Some(ImageTexture::Uploaded(_) | ImageTexture::External { .. }) | None => None,
        };
        run.mask.into_iter().chain(ramp)
    });
    uploaded.chain(rendered).chain(read)
}

fn slot_rect(slot: &AtlasSlot) -> Result<vk::Rect2D, VulkanDrawError> {
    let range = VulkanDrawError::range(CountedValue::PixelCoordinate);
    Ok(vk::Rect2D {
        offset: vk::Offset2D {
            x: i32::try_from(slot.left).map_err(&range)?,
            y: i32::try_from(slot.top).map_err(range)?,
        },
        extent: vk::Extent2D {
            width: slot.width,
            height: slot.height,
        },
    })
}

pub(crate) fn record_shadow_masks(
    recording: &mut Recording,
    pipelines: &Pipelines,
    glyphs: &mut SurfaceGlyphs,
    renders: &[ShadowMaskRender],
) -> Result<(usize, usize), VulkanDrawError> {
    if renders.is_empty() {
        return Ok((0, 0));
    }
    let record = VulkanDrawError::at(BackendStep::RecordFrame);
    let mut passes = 0;
    let mut draws = 0;
    for group in group_shadow_masks_by_page(renders) {
        let framebuffer = glyphs.framebuffer(pipelines.shapes(), group.page, group.precision)?;
        let pipeline = pipelines.pipeline(PipelineKey::ShadowMask(group.precision))?;
        for render in group.renders {
            let scissor = slot_rect(&render.slot)?;
            let area = framebuffer.aligned_area(scissor).map_err(&record)?;
            (recording.record_render_pass_over(framebuffer, area, |pass| {
                pass.bind_pipeline(pipeline)?;
                pass.set_scissor(scissor)?;
                pass.push_constants(ShaderStage::Fragment, bytemuck::bytes_of(&render.constants))?;
                pass.draw(COVER_TRIANGLE_VERTICES, 1, 0)?;
                Ok(())
            }))
            .map_err(&record)?;
            passes += 1;
            draws += 1;
        }
        (recording.transition(framebuffer.view().image(), SAMPLED)).map_err(&record)?;
    }
    Ok((passes, draws))
}
