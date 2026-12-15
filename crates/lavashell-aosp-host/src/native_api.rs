// SPDX-License-Identifier: GPL-3.0-only
use crate::surface_stream::StreamFormat;
use lavashell_core::prelude::PixelSize;
use lavashell_draw::{ExternalAlpha, ExternalColor};
use lavashell_renderer::{CompletionStatus, Sampling};
use lavashell_renderer_vulkan::{
    Error as RendererError, PresentationBackend, SwapchainImageAccess, VulkanWindow,
};
use std::collections::BTreeSet;
use std::fmt::Debug;
use std::os::fd::OwnedFd;
use std::rc::Rc;

pub struct CropRect {
    pub left: i32,
    pub top: i32,
    pub right: i32,
    pub bottom: i32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum BufferUsage {
    GpuSampled,
    Protected,
    MipmapComplete,
}

pub struct BufferDescription {
    pub size: PixelSize,
    pub layers: u32,
    pub usage: BTreeSet<BufferUsage>,
    pub alpha: ExternalAlpha,
}

pub struct FencedImage<I> {
    pub image: I,
    pub fence: Option<OwnedFd>,
}

pub type FrameListener = Box<dyn FnMut() + Send>;
pub type RemovalListener = Box<dyn FnMut(std::io::Result<u64>) + Send>;

pub trait ImageQueues: Debug + Sized + 'static {
    type Window: Clone + PartialEq + Send + 'static;
    type Reader;
    type Image;
    type Buffer;
    type MediaError: std::error::Error + Send + Sync + 'static;

    fn create_reader(
        lengths: (i32, i32),
        format: StreamFormat,
        max_images: i32,
    ) -> Result<Self::Reader, Self::MediaError>;

    fn listen_for_frames(
        reader: &mut Self::Reader,
        listener: FrameListener,
    ) -> Result<(), Self::MediaError>;

    fn listen_for_removals(
        reader: &mut Self::Reader,
        listener: RemovalListener,
    ) -> Result<(), Self::MediaError>;

    fn reader_window(reader: &Self::Reader) -> Result<Self::Window, Self::MediaError>;

    /// # Safety
    /// The pixels of an image must be read only after the returned fence has signalled.
    unsafe fn acquire_next_image(
        reader: &Self::Reader,
    ) -> Result<Option<FencedImage<Self::Image>>, Self::MediaError>;

    fn image_buffer(image: &Self::Image) -> Result<Self::Buffer, Self::MediaError>;

    fn image_crop(image: &Self::Image) -> Result<CropRect, Self::MediaError>;

    fn return_image_after(image: Self::Image, fence: OwnedFd);

    fn buffer_id(buffer: &Self::Buffer) -> std::io::Result<u64>;

    fn describe_buffer(buffer: &Self::Buffer) -> BufferDescription;
}

pub trait ForeignImports: ImageQueues {
    type Gpu;
    type Importer;
    type Memory;
    type Sampled;
    type Import;
    type Completion;
    type PropertiesError: std::error::Error + Send + Sync + 'static;
    type ReleaseError: std::error::Error + Send + Sync + 'static;

    fn importer(gpu: &Self::Gpu) -> Result<Self::Importer, RendererError>;

    fn supports_presentation_time(gpu: &Self::Gpu) -> bool;

    fn read_memory(
        importer: &Self::Importer,
        buffer: &Self::Buffer,
        size: PixelSize,
    ) -> Result<Option<Self::Memory>, Self::PropertiesError>;

    fn sampling(importer: &Self::Importer, memory: Self::Memory) -> Sampling<Self::Sampled>;

    fn import(
        importer: &Self::Importer,
        sampled: &Self::Sampled,
    ) -> Result<Self::Import, RendererError>;

    fn sampled_color(import: &Self::Import, produced: ExternalColor) -> ExternalColor;

    fn release(
        importer: &mut Self::Importer,
        gpu: &mut Self::Gpu,
        imports: &[Rc<Self::Import>],
    ) -> Result<Option<OwnedFd>, Self::ReleaseError>;

    fn completion(
        importer: &Self::Importer,
        gpu: &mut Self::Gpu,
    ) -> Result<Self::Completion, RendererError>;

    fn completion_status(completion: &Self::Completion) -> Result<CompletionStatus, RendererError>;

    fn poll(importer: &mut Self::Importer, gpu: &mut Self::Gpu) -> Result<(), RendererError>;

    fn copy_release_fence(importer: &Self::Importer, fence: &OwnedFd) -> std::io::Result<OwnedFd>;
}

pub trait NativeApi: ForeignImports {
    type Presentation: PresentationBackend + Send + 'static;

    fn window_lengths(window: &Self::Window) -> (i32, i32);

    fn vulkan_window(window: &Self::Window, access: SwapchainImageAccess) -> VulkanWindow;
}
