// SPDX-License-Identifier: GPL-3.0-only
use crate::error::{BackendStep, VulkanDrawError};
use crate::glyph_atlas_host::DeviceAtlasHost;
use crate::pipelines::PipelineShapes;
use crate::sampled_state::SAMPLED;
use crate::staged_uploads::{StagedCopy, texel_staging};
use ash::vk;
use lavashell_draw::{AtlasFormat, AtlasSlot, FramesInFlight, GlyphAtlas, MaskPrecision};
use lavashell_draw_gpu::{AtlasPage, GlyphPages, MaskStaging, MaskUpload, ShadowMaskRender};
use lavashell_vulkan::{
    BufferOffsetAlignment, ColorFormat, CopyExtent, CopyRegion, Device, DeviceQueue, Framebuffer,
    ImageDescription, ImageView, Recording, ResidentImage,
};
use std::num::NonZeroU32;
use std::sync::Arc;

struct PageImage {
    image: ResidentImage,
    view: Arc<ImageView>,
    framebuffer: Option<Arc<Framebuffer>>,
}

pub(crate) struct SurfaceGlyphs {
    host: DeviceAtlasHost,
    pages: GlyphPages<PageImage>,
}

pub(crate) const fn color_format(format: AtlasFormat) -> ColorFormat {
    match format {
        AtlasFormat::R8 => ColorFormat::R8Unorm,
        AtlasFormat::Rgba8 => ColorFormat::R8G8B8A8Unorm,
        AtlasFormat::Rgba8Srgb => ColorFormat::R8G8B8A8Srgb,
        AtlasFormat::R16F => ColorFormat::R16Sfloat,
        AtlasFormat::Rgba16F => ColorFormat::R16G16B16A16Sfloat,
    }
}

pub(crate) fn mask_staging(
    alignment: BufferOffsetAlignment,
) -> Result<MaskStaging, VulkanDrawError> {
    MaskStaging::new(|format| texel_staging(alignment, color_format(format)))
}

fn slot_region(slot: &AtlasSlot) -> Option<CopyRegion> {
    Some(CopyRegion {
        x: slot.left,
        y: slot.top,
        extent: CopyExtent {
            width: NonZeroU32::new(slot.width)?,
            height: NonZeroU32::new(slot.height)?,
        },
    })
}

fn created<T, E: Into<lavashell_vulkan::Error>>(
    result: Result<T, E>,
) -> Result<T, VulkanDrawError> {
    result.map_err(VulkanDrawError::at(BackendStep::CreateSurfaceImages))
}

impl PageImage {
    fn new(device: &Arc<Device>, format: AtlasFormat, side: u32) -> Result<Self, VulkanDrawError> {
        let mut usage = vk::ImageUsageFlags::SAMPLED | vk::ImageUsageFlags::TRANSFER_DST;
        if MaskPrecision::ALL
            .into_iter()
            .any(|precision| precision.atlas_format() == format)
        {
            usage |= vk::ImageUsageFlags::COLOR_ATTACHMENT;
        }
        let description = ImageDescription {
            format: color_format(format).format(),
            extent: vk::Extent2D {
                width: side,
                height: side,
            },
            usage,
        };
        let image = created(ResidentImage::new(device, &description, SAMPLED.layout))?;
        let view = created(ImageView::new(image.image()))?;
        Ok(Self {
            image,
            view,
            framebuffer: None,
        })
    }
}

impl SurfaceGlyphs {
    pub(crate) fn new(device: &Device) -> Result<Self, VulkanDrawError> {
        let host = DeviceAtlasHost::of(device)?;
        Ok(Self {
            pages: GlyphPages::new(&host),
            host,
        })
    }

    pub(crate) fn start_frame(
        &mut self,
        device: &Device,
        progress: FramesInFlight,
    ) -> Result<&mut GlyphAtlas, VulkanDrawError> {
        self.host.start_frame(device, progress)?;
        Ok(self.pages.start_frame(&self.host))
    }

    pub(crate) fn commit_frame(&mut self) {
        self.pages.commit_frame();
    }

    pub(crate) fn prepare(
        &mut self,
        device: &Arc<Device>,
        uploads: &[MaskUpload],
        shadow_masks: &[ShadowMaskRender],
    ) -> Result<Vec<StagedCopy>, VulkanDrawError> {
        let slots = (uploads.iter().map(|upload| upload.slot))
            .chain(shadow_masks.iter().map(|render| render.slot));
        (self.pages).hold_pages(slots, |format, side| PageImage::new(device, format, side))?;
        let mut copies = Vec::new();
        for upload in uploads {
            let page = self.pages.page(AtlasPage::of(&upload.slot))?;
            copies.extend(slot_region(&upload.slot).map(|region| StagedCopy {
                image: Arc::clone(page.image.image()),
                offset: upload.texels.offset,
                region,
            }));
        }
        Ok(copies)
    }

    pub(crate) fn track_pages(
        &self,
        recording: &mut Recording,
        queue: &DeviceQueue,
        used: impl IntoIterator<Item = AtlasPage>,
    ) -> Result<(), VulkanDrawError> {
        for page in used {
            let image = self.pages.page(page)?;
            (recording.track_resident(queue, &image.image))
                .map_err(VulkanDrawError::at(BackendStep::RecordFrame))?;
        }
        Ok(())
    }

    pub(crate) fn view(&self, page: AtlasPage) -> Result<&Arc<ImageView>, VulkanDrawError> {
        Ok(&self.pages.page(page)?.view)
    }

    pub(crate) fn framebuffer(
        &mut self,
        shapes: &PipelineShapes,
        page: AtlasPage,
        precision: MaskPrecision,
    ) -> Result<&Arc<Framebuffer>, VulkanDrawError> {
        let held = self.pages.page_mut(page)?;
        match &mut held.framebuffer {
            Some(framebuffer) => Ok(framebuffer),
            slot @ None => {
                let framebuffer = created(Framebuffer::new(
                    shapes.shadow_mask_pass(precision),
                    &held.view,
                ))?;
                Ok(slot.insert(framebuffer))
            }
        }
    }
}

#[cfg(test)]
mod tests;
