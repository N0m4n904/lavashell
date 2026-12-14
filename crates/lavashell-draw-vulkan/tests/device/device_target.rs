// SPDX-License-Identifier: GPL-3.0-only
use super::{TestBackend, VulkanTestFailure};
use ash::vk;
use lavashell_draw::{CompletedFrame, ExecutionPlan, OutputColorSpace, PixelExtent, WorkingImage};
use lavashell_test_draw_reference::{PixelBuffer, PixelStorage, Rgb10A2Pixel, from_f16_bits};
use lavashell_test_vulkan_readback::{
    ImageContents, ReadableImageRequest, ReadableTarget, Reader, TargetRest,
};
use lavashell_vulkan::{ColorFormat, Device, DeviceQueue, RenderTarget};
use std::sync::{Arc, Mutex, PoisonError};

#[derive(Clone, Copy, Debug)]
pub(super) struct TargetOutput {
    pub(super) format: ColorFormat,
    pub(super) color_space: vk::ColorSpaceKHR,
}

pub(super) const PRESENTED_OUTPUT: TargetOutput = TargetOutput {
    format: ColorFormat::B8G8R8A8Unorm,
    color_space: vk::ColorSpaceKHR::SRGB_NONLINEAR,
};

pub(super) const WORKING_OUTPUT: TargetOutput = TargetOutput {
    format: ColorFormat::R16G16B16A16Sfloat,
    color_space: vk::ColorSpaceKHR::BT2020_LINEAR_EXT,
};

pub(super) const TARGET_USAGE: vk::ImageUsageFlags = vk::ImageUsageFlags::from_raw(
    vk::ImageUsageFlags::COLOR_ATTACHMENT.as_raw()
        | vk::ImageUsageFlags::TRANSFER_SRC.as_raw()
        | vk::ImageUsageFlags::TRANSFER_DST.as_raw(),
);

const RESTING: TargetRest = TargetRest::Kept(vk::ImageLayout::COLOR_ATTACHMENT_OPTIMAL);

#[derive(Clone)]
pub(super) struct TargetReader(Arc<Mutex<Reader>>);

impl TargetReader {
    pub(super) fn new(device: &Arc<Device>) -> Result<Self, VulkanTestFailure> {
        Ok(Self(Arc::new(Mutex::new(Reader::new(device)?))))
    }

    pub(super) fn with_reader<Read>(&self, read: impl FnOnce(&mut Reader) -> Read) -> Read {
        let mut reader = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        read(&mut reader)
    }
}

pub(super) const fn target_output_of(space: OutputColorSpace) -> TargetOutput {
    let (format, color_space) = match space {
        OutputColorSpace::SrgbRgba8 => (
            ColorFormat::R8G8B8A8Unorm,
            vk::ColorSpaceKHR::SRGB_NONLINEAR,
        ),
        OutputColorSpace::SrgbRgba8EncodedOnWrite => {
            (ColorFormat::R8G8B8A8Srgb, vk::ColorSpaceKHR::SRGB_NONLINEAR)
        }
        OutputColorSpace::DisplayP3Rgba8 => (
            ColorFormat::R8G8B8A8Unorm,
            vk::ColorSpaceKHR::DISPLAY_P3_NONLINEAR_EXT,
        ),
        OutputColorSpace::Rec2020PqRgb10A2 => (
            ColorFormat::A2B10G10R10UnormPack32,
            vk::ColorSpaceKHR::HDR10_ST2084_EXT,
        ),
        OutputColorSpace::ScRgbRgba16F => (
            ColorFormat::R16G16B16A16Sfloat,
            vk::ColorSpaceKHR::EXTENDED_SRGB_LINEAR_EXT,
        ),
        OutputColorSpace::WorkingRgba16F => (
            ColorFormat::R16G16B16A16Sfloat,
            vk::ColorSpaceKHR::BT2020_LINEAR_EXT,
        ),
    };
    TargetOutput {
        format,
        color_space,
    }
}

pub(super) fn target_request(
    extent: PixelExtent,
    format: ColorFormat,
    contents: ImageContents,
) -> ReadableImageRequest {
    ReadableImageRequest {
        format,
        extent: vk::Extent2D {
            width: extent.width(),
            height: extent.height(),
        },
        usage: TARGET_USAGE,
        contents,
    }
}

pub(super) struct HeldTarget {
    target: ReadableTarget,
    reader: TargetReader,
    output: TargetOutput,
    extent: PixelExtent,
}

impl HeldTarget {
    pub(super) fn new(
        device: &Arc<Device>,
        queue: &mut DeviceQueue,
        reader: &TargetReader,
        extent: PixelExtent,
        output: TargetOutput,
        held: [f32; 4],
    ) -> Result<Self, VulkanTestFailure> {
        let request = target_request(extent, output.format, ImageContents::Cleared(held));
        let target = reader.with_reader(|reader| {
            reader.target(device, queue, &request, output.color_space, RESTING)
        })?;
        Ok(Self {
            target,
            reader: reader.clone(),
            output,
            extent,
        })
    }

    pub(super) fn draw<T>(
        &mut self,
        frame: impl FnOnce(&mut RenderTarget) -> T,
    ) -> Result<T, VulkanTestFailure> {
        Ok(self.target.draw(frame)?)
    }

    pub(super) fn pixels(&self, queue: &mut DeviceQueue) -> Result<PixelBuffer, VulkanTestFailure> {
        let bytes = self
            .reader
            .with_reader(|reader| reader.read(&self.target, queue))?;
        pixels_of(self.output.format, self.extent, &bytes)
    }

    pub(super) fn working(
        &self,
        queue: &mut DeviceQueue,
    ) -> Result<WorkingImage, VulkanTestFailure> {
        working_image_of(&self.pixels(queue)?)
    }

    pub(super) fn retire(self, backend: &mut TestBackend) {
        backend.retire(self.target.key());
    }
}

fn swap_red_and_blue_fields(packed: u32) -> u32 {
    (packed & 0xC00F_FC00) | (packed & 0x3FF) << 20 | (packed >> 20) & 0x3FF
}

fn packed_pixels(bytes: &[u8], unpack: impl Fn(u32) -> u32) -> PixelStorage {
    let (texels, _partial_texel) = bytes.as_chunks::<4>();
    PixelStorage::Rgb10A2(
        (texels.iter())
            .map(|texel| Rgb10A2Pixel::from_packed(unpack(u32::from_le_bytes(*texel))))
            .collect(),
    )
}

pub(super) fn pixels_of(
    format: ColorFormat,
    extent: PixelExtent,
    bytes: &[u8],
) -> Result<PixelBuffer, VulkanTestFailure> {
    let (eight_bit_texels, _partial_texel) = bytes.as_chunks::<4>();
    let storage = match format {
        ColorFormat::R8G8B8A8Unorm | ColorFormat::R8G8B8A8Srgb => {
            PixelStorage::Rgba8(eight_bit_texels.to_vec())
        }
        ColorFormat::B8G8R8A8Unorm | ColorFormat::B8G8R8A8Srgb => PixelStorage::Rgba8(
            (eight_bit_texels.iter())
                .map(|&[blue, green, red, alpha]| [red, green, blue, alpha])
                .collect(),
        ),
        ColorFormat::A2B10G10R10UnormPack32 => packed_pixels(bytes, |packed| packed),
        ColorFormat::A2R10G10B10UnormPack32 => packed_pixels(bytes, swap_red_and_blue_fields),
        ColorFormat::R16G16B16A16Sfloat => {
            let (texels, _partial_texel) = bytes.as_chunks::<8>();
            PixelStorage::Rgba16F(texels.iter().map(|texel| bytemuck::cast(*texel)).collect())
        }
        ColorFormat::R8Unorm
        | ColorFormat::R16Sfloat
        | ColorFormat::R16G16B16A16Unorm
        | ColorFormat::R32G32B32A32Sfloat => {
            return Err(VulkanTestFailure::NoOutputFormat(format));
        }
    };
    Ok(PixelBuffer::new(extent, storage)?)
}

pub(super) fn working_image_of(pixels: &PixelBuffer) -> Result<WorkingImage, VulkanTestFailure> {
    let PixelStorage::Rgba16F(texels) = pixels.storage() else {
        return Err(VulkanTestFailure::NotWorkingPixels);
    };
    let decoded = texels.iter().map(|&bits| from_f16_bits(bits));
    Ok(WorkingImage::from_pixels(
        pixels.extent(),
        decoded.collect::<Result<_, _>>()?,
    )?)
}

pub(super) fn working_of(
    reader: &TargetReader,
    queue: &mut DeviceQueue,
    target: &ReadableTarget,
    extent: PixelExtent,
) -> Result<WorkingImage, VulkanTestFailure> {
    let bytes = reader.with_reader(|reader| reader.read(target, queue))?;
    working_image_of(&pixels_of(target.format(), extent, &bytes)?)
}

pub(super) struct DrawnFrame {
    pub(super) completed: CompletedFrame,
    pub(super) output: PixelBuffer,
    pub(super) working: WorkingImage,
}

pub(super) struct PairedTarget {
    output: HeldTarget,
    working: HeldTarget,
}

impl PairedTarget {
    pub(super) fn new(
        device: &Arc<Device>,
        queue: &mut DeviceQueue,
        reader: &TargetReader,
        extent: PixelExtent,
        space: OutputColorSpace,
    ) -> Result<Self, VulkanTestFailure> {
        Self::with_output(device, queue, reader, extent, target_output_of(space))
    }

    pub(super) fn with_output(
        device: &Arc<Device>,
        queue: &mut DeviceQueue,
        reader: &TargetReader,
        extent: PixelExtent,
        output: TargetOutput,
    ) -> Result<Self, VulkanTestFailure> {
        Ok(Self {
            output: HeldTarget::new(device, queue, reader, extent, output, [0.0; 4])?,
            working: HeldTarget::new(device, queue, reader, extent, WORKING_OUTPUT, [0.0; 4])?,
        })
    }

    pub(super) const fn extent(&self) -> PixelExtent {
        self.output.extent
    }

    pub(super) fn draw(
        &mut self,
        backend: &mut TestBackend,
        queue: &mut DeviceQueue,
        plan: &ExecutionPlan,
    ) -> Result<DrawnFrame, VulkanTestFailure> {
        let completed = self
            .output
            .draw(|target| backend.execute_plan(&mut target.on(queue), plan))??;
        let _working_frame = self
            .working
            .draw(|target| backend.execute_plan(&mut target.on(queue), plan))??;
        Ok(DrawnFrame {
            completed,
            output: self.output.pixels(queue)?,
            working: self.working.working(queue)?,
        })
    }

    pub(super) fn retire(self, backend: &mut TestBackend) {
        self.output.retire(backend);
        self.working.retire(backend);
    }
}
