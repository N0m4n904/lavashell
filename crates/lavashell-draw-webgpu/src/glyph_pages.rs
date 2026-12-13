// SPDX-License-Identifier: GPL-3.0-only
use crate::error::WebGpuDrawError;
use crate::textures::{TargetTexture, texel_staging, texture_size};
use crate::uploads::TexelUpload;
use lavashell_draw::{
    AtlasFormat, AtlasSlot, FramesInFlight, GlyphAtlas, GlyphAtlasHost, MaskPrecision,
};
use lavashell_draw_gpu::{
    AtlasPage, CountedValue, GlyphPages, MaskStaging, MaskUpload, ShadowMaskRender, StagedBytes,
};
use lavashell_enum_values::FlagSet;
use lavashell_webgpu::{
    TexelOrigin, TexelRegion, TextureDescription, TextureFormat, TextureUse, TextureUses,
    TextureView, TextureWrite, WebGpuDevice,
};
use std::sync::Arc;

struct BrowserAtlasHost {
    largest_image_side: u32,
    frames_in_flight: FramesInFlight,
}

pub(crate) struct SurfaceGlyphs {
    host: BrowserAtlasHost,
    pages: GlyphPages<TargetTexture>,
}

pub(crate) struct MaskWrite {
    page: AtlasPage,
    texels: TexelUpload,
}

impl GlyphAtlasHost for BrowserAtlasHost {
    fn largest_image_side(&self) -> u32 {
        self.largest_image_side
    }

    fn frames_in_flight(&self) -> FramesInFlight {
        self.frames_in_flight
    }

    fn spare_memory_bytes(&self) -> Option<u64> {
        None
    }
}

const fn page_format(format: AtlasFormat) -> TextureFormat {
    match format {
        AtlasFormat::R8 => TextureFormat::R8Unorm,
        AtlasFormat::Rgba8 => TextureFormat::Rgba8Unorm,
        AtlasFormat::Rgba8Srgb => TextureFormat::Rgba8UnormSrgb,
        AtlasFormat::R16F => TextureFormat::R16Float,
        AtlasFormat::Rgba16F => TextureFormat::Rgba16Float,
    }
}

pub(crate) fn mask_staging() -> Result<MaskStaging, WebGpuDrawError> {
    MaskStaging::new(|format| texel_staging(page_format(format)))
}

fn page_texture(
    device: &Arc<WebGpuDevice>,
    format: AtlasFormat,
    page_side: u32,
) -> Result<TargetTexture, WebGpuDrawError> {
    let size = texture_size(page_side, page_side)
        .ok_or(WebGpuDrawError::too_large(CountedValue::PixelCoordinate))?;
    let uses = if MaskPrecision::ALL
        .into_iter()
        .any(|precision| precision.atlas_format() == format)
    {
        TextureUses::new([
            TextureUse::Sampled,
            TextureUse::CopyDestination,
            TextureUse::RenderAttachment,
        ])
    } else {
        TextureUses::new([TextureUse::Sampled, TextureUse::CopyDestination])
    };
    TargetTexture::new(
        device,
        TextureDescription {
            format: page_format(format),
            size,
            uses,
        },
    )
}

pub(crate) fn slot_region(slot: &AtlasSlot) -> Option<TexelRegion> {
    Some(TexelRegion {
        origin: TexelOrigin {
            x: slot.left,
            y: slot.top,
        },
        size: texture_size(slot.width, slot.height)?,
    })
}

impl SurfaceGlyphs {
    pub(crate) fn new(device: &WebGpuDevice) -> Self {
        let host = BrowserAtlasHost {
            largest_image_side: device.limits().max_texture_dimension_2d,
            frames_in_flight: FramesInFlight::default(),
        };
        Self {
            pages: GlyphPages::new(&host),
            host,
        }
    }

    pub(crate) fn start_frame(&mut self, progress: FramesInFlight) -> &mut GlyphAtlas {
        self.host.frames_in_flight = progress;
        self.pages.start_frame(&self.host)
    }

    pub(crate) fn commit_frame(&mut self) {
        self.pages.commit_frame();
    }

    pub(crate) fn prepare(
        &mut self,
        device: &Arc<WebGpuDevice>,
        uploads: &[MaskUpload],
        shadow_masks: &[ShadowMaskRender],
    ) -> Result<Vec<MaskWrite>, WebGpuDrawError> {
        let slots = (uploads.iter().map(|upload| upload.slot))
            .chain(shadow_masks.iter().map(|render| render.slot));
        (self.pages).hold_pages(slots, |format, side| page_texture(device, format, side))?;
        (uploads.iter())
            .filter_map(|upload| {
                let region = slot_region(&upload.slot)?;
                Some(
                    TexelUpload::of(region, upload.texels).map(|texels| MaskWrite {
                        page: AtlasPage::of(&upload.slot),
                        texels,
                    }),
                )
            })
            .collect()
    }

    pub(crate) fn prepare_writes<'frame>(
        &'frame self,
        writes: &[MaskWrite],
        staged: &'frame StagedBytes,
    ) -> Result<Vec<TextureWrite<'frame>>, WebGpuDrawError> {
        (writes.iter())
            .map(|write| {
                let page = self.pages.page(write.page)?;
                write.texels.prepare_into(&page.texture, staged)
            })
            .collect()
    }

    pub(crate) fn view(&self, page: AtlasPage) -> Result<&TextureView, WebGpuDrawError> {
        Ok(&self.pages.page(page)?.view)
    }
}
