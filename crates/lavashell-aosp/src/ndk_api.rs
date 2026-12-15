// SPDX-License-Identifier: GPL-3.0-only
use crate::hardware_buffer::{HardwareBufferMemory, PropertiesError};
use crate::presentation::{AospPresentation, vulkan_window};
use lavashell_aosp_host::StreamFormat;
use lavashell_aosp_host::{
    BufferDescription, BufferUsage, CropRect, FencedImage, ForeignImports, FrameListener,
    ImageQueues, NativeApi, RemovalListener,
};
use lavashell_core::prelude::PixelSize;
use lavashell_draw::{ExternalAlpha, ExternalColor};
use lavashell_renderer::{CompletionStatus, Sampling};
use lavashell_renderer_vulkan::{
    Completion, Error as RendererError, ForeignImport, ForeignImporter, SampledMemory,
    SwapchainImageAccess, VulkanRenderer, VulkanWindow,
};
use ndk::hardware_buffer::{HardwareBufferRef, HardwareBufferUsage};
use ndk::hardware_buffer_format::HardwareBufferFormat;
use ndk::media::image_reader::{AcquireResult, Image, ImageFormat, ImageReader};
use ndk::media_error::MediaError;
use ndk::native_window::NativeWindow;
use std::os::fd::OwnedFd;
use std::rc::Rc;

#[derive(Debug)]
pub enum Ndk {}

const USAGES: [(HardwareBufferUsage, BufferUsage); 3] = [
    (
        HardwareBufferUsage::GPU_SAMPLED_IMAGE,
        BufferUsage::GpuSampled,
    ),
    (
        HardwareBufferUsage::PROTECTED_CONTENT,
        BufferUsage::Protected,
    ),
    (
        HardwareBufferUsage::GPU_MIPMAP_COMPLETE,
        BufferUsage::MipmapComplete,
    ),
];

impl ImageQueues for Ndk {
    type Window = NativeWindow;
    type Reader = ImageReader;
    type Image = Image;
    type Buffer = HardwareBufferRef;
    type MediaError = MediaError;

    fn create_reader(
        (width, height): (i32, i32),
        format: StreamFormat,
        max_images: i32,
    ) -> Result<ImageReader, MediaError> {
        let format = match format {
            StreamFormat::Private => ImageFormat::PRIVATE,
            StreamFormat::Rgba8888 => ImageFormat::RGBA_8888,
        };
        let usage = HardwareBufferUsage::GPU_SAMPLED_IMAGE;
        ImageReader::new_with_usage(width, height, format, usage, max_images)
    }

    fn listen_for_frames(
        reader: &mut ImageReader,
        mut listener: FrameListener,
    ) -> Result<(), MediaError> {
        reader.set_image_listener(Box::new(move |_| listener()))
    }

    fn listen_for_removals(
        reader: &mut ImageReader,
        mut listener: RemovalListener,
    ) -> Result<(), MediaError> {
        reader.set_buffer_removed_listener(Box::new(move |_, buffer| listener(buffer.id())))
    }

    fn reader_window(reader: &ImageReader) -> Result<NativeWindow, MediaError> {
        reader.window()
    }

    unsafe fn acquire_next_image(
        reader: &ImageReader,
    ) -> Result<Option<FencedImage<Image>>, MediaError> {
        // SAFETY: ndk 0.9.0 offers the acquire that returns the acquire fence without waiting for it only as an unsafe
        // fn. Its condition is that the pixels of the image are accessed only after the fence has signalled, which is
        // the condition that the caller of this fn upholds.
        let acquired = unsafe { reader.acquire_next_image_async() }?;
        Ok(match acquired {
            AcquireResult::Image((image, fence)) => Some(FencedImage { image, fence }),
            AcquireResult::NoBufferAvailable | AcquireResult::MaxImagesAcquired => None,
        })
    }

    fn image_buffer(image: &Image) -> Result<HardwareBufferRef, MediaError> {
        image.hardware_buffer().map(|buffer| buffer.acquire())
    }

    fn image_crop(image: &Image) -> Result<CropRect, MediaError> {
        let crop = image.crop_rect()?;
        Ok(CropRect {
            left: crop.left,
            top: crop.top,
            right: crop.right,
            bottom: crop.bottom,
        })
    }

    fn return_image_after(image: Image, fence: OwnedFd) {
        image.delete_async(fence);
    }

    fn buffer_id(buffer: &HardwareBufferRef) -> std::io::Result<u64> {
        buffer.id()
    }

    fn describe_buffer(buffer: &HardwareBufferRef) -> BufferDescription {
        let description = buffer.describe();
        BufferDescription {
            size: PixelSize::new(description.width, description.height),
            layers: description.layers,
            usage: (USAGES.into_iter())
                .filter(|&(flag, _)| description.usage.contains(flag))
                .map(|(_, usage)| usage)
                .collect(),
            alpha: if description.format == HardwareBufferFormat::R8G8B8X8_UNORM {
                ExternalAlpha::Undefined
            } else {
                ExternalAlpha::Premultiplied
            },
        }
    }
}

impl ForeignImports for Ndk {
    type Gpu = VulkanRenderer;
    type Importer = ForeignImporter;
    type Memory = HardwareBufferMemory;
    type Sampled = SampledMemory<HardwareBufferMemory>;
    type Import = ForeignImport;
    type Completion = Completion;
    type PropertiesError = PropertiesError;
    type ReleaseError = RendererError;

    fn importer(gpu: &VulkanRenderer) -> Result<ForeignImporter, RendererError> {
        HardwareBufferMemory::importer(gpu)
    }

    fn supports_presentation_time(gpu: &VulkanRenderer) -> bool {
        gpu.supports_presentation_time()
    }

    fn read_memory(
        importer: &ForeignImporter,
        buffer: &HardwareBufferRef,
        size: PixelSize,
    ) -> Result<Option<HardwareBufferMemory>, PropertiesError> {
        HardwareBufferMemory::read(importer, buffer, size)
    }

    fn sampling(
        importer: &ForeignImporter,
        memory: HardwareBufferMemory,
    ) -> Sampling<SampledMemory<HardwareBufferMemory>> {
        importer.sampling(memory)
    }

    fn import(
        importer: &ForeignImporter,
        sampled: &SampledMemory<HardwareBufferMemory>,
    ) -> Result<ForeignImport, RendererError> {
        importer.import(sampled)
    }

    fn sampled_color(import: &ForeignImport, produced: ExternalColor) -> ExternalColor {
        import.sampled_color(produced)
    }

    fn release(
        importer: &mut ForeignImporter,
        gpu: &mut VulkanRenderer,
        imports: &[Rc<ForeignImport>],
    ) -> Result<Option<OwnedFd>, RendererError> {
        importer.release(gpu.queue_mut()?, imports.iter().map(Rc::as_ref))
    }

    fn completion(
        importer: &ForeignImporter,
        gpu: &mut VulkanRenderer,
    ) -> Result<Completion, RendererError> {
        importer.completion(gpu.queue_mut()?)
    }

    fn completion_status(completion: &Completion) -> Result<CompletionStatus, RendererError> {
        completion.poll_status()
    }

    fn poll(importer: &mut ForeignImporter, gpu: &mut VulkanRenderer) -> Result<(), RendererError> {
        importer.poll(gpu.queue_mut()?)
    }

    fn copy_release_fence(_: &ForeignImporter, fence: &OwnedFd) -> std::io::Result<OwnedFd> {
        fence.try_clone()
    }
}

impl NativeApi for Ndk {
    type Presentation = AospPresentation;

    fn window_lengths(window: &NativeWindow) -> (i32, i32) {
        (window.width(), window.height())
    }

    fn vulkan_window(window: &NativeWindow, access: SwapchainImageAccess) -> VulkanWindow {
        vulkan_window(window, access)
    }
}
