// SPDX-License-Identifier: GPL-3.0-only

mod image;
mod importer;
mod reader;
mod simulation;

use super::TestError;
use crate::native_api::{
    BufferDescription, CropRect, FencedImage, ForeignImports, FrameListener, ImageQueues,
    NativeApi, RemovalListener,
};
use crate::surface_stream::StreamFormat;
use crate::{error, host, native_window, streams, surface_stream};
use ash::khr::android_surface;
use ash::vk;
pub(crate) use image::HardwareBufferFormat;
pub(super) use image::MediaError;
use image::{HardwareBuffer, Image};
pub(crate) use importer::ForeignImport;
use importer::{Completion, ForeignImporter, HardwareBufferMemory, ReleaseError, SampledMemory};
use lavashell_actor::lock_ignoring_poison;
use lavashell_core::prelude::PixelSize;
use lavashell_draw::{CanvasBackend, ExternalColor, OutputColorSpace, PixelExtent, select_backend};
use lavashell_platform::{FrameOutcome, SurfaceContents};
use lavashell_renderer::{
    BoundImport, CompletionStatus, DamageMode, FrameRequest, Painter, Sampling, SurfacePaint,
};
use lavashell_renderer_vulkan::{
    Error as RendererError, HeadlessPresentation, SwapchainImageAccess, VulkanWindow,
};
use lavashell_store::Store;
use lavashell_test_draw_reference::HostTarget;
use lavashell_vulkan::{Instance, Window};
pub(crate) use reader::{Buffer, Event as StreamEvent, Producer, Writing};
use reader::{ImageReader, Queue};
pub(crate) use simulation::Simulation;
use std::cell::{Cell, RefCell};
use std::convert::Infallible;
use std::os::fd::OwnedFd;
use std::rc::Rc;
use std::sync::{Arc, Mutex};

#[derive(Debug)]
pub(crate) enum Simulated {}

pub(crate) type AospBackend = host::AospBackend<Simulated>;
pub(crate) type AospHost = host::AospHost<Simulated>;
pub(crate) type AospReports = host::AospReports<Simulated>;
pub(crate) type AospStreams = streams::AospStreams<Simulated>;
pub(crate) type DisplayFrameDelivery = host::DisplayFrameDelivery<Simulated>;
pub(crate) type Error = error::Error<Simulated>;
pub(crate) type FrameTimeline = host::FrameTimeline<Simulated>;
pub(crate) type HostLink = host::HostLink<Simulated>;
pub(crate) type HostMessage = host::HostMessage<Simulated>;
pub(crate) type HostScreen = host::HostScreen<Simulated>;
pub(crate) type HostState = host::HostState<Simulated>;
pub(crate) type HostWindow = host::host_window::HostWindow<Simulated>;
pub(crate) type NativeWindow = native_window::NativeWindow<Simulated>;
pub(crate) type ScreenMessage = host::ScreenMessage<Simulated>;
pub(crate) type SurfaceStream = surface_stream::SurfaceStream<Simulated>;

#[derive(Default)]
pub(crate) struct Gpu {
    pub lost: Cell<bool>,
    pub fails_release: Cell<bool>,
    pub fails_completion: Cell<bool>,
    pub fails_fence_copy: Cell<bool>,
    pub busy: Cell<bool>,
    pub sampler_ycbcr_conversion: Cell<bool>,
    pub display_timing: Cell<bool>,
    pub pending: Cell<bool>,
}

impl Gpu {
    fn reachable(&self) -> Result<(), lavashell_vulkan::Error> {
        if self.lost.get() {
            return Err(lavashell_vulkan::Error::WaitIdle(
                vk::Result::ERROR_DEVICE_LOST,
            ));
        }
        Ok(())
    }
}

thread_local! {
    pub(crate) static GPU: RefCell<Rc<Gpu>> = RefCell::default();
}

const WINDOW_SIZE_FAILURE: (i32, i32) = (-1, -1);

pub(crate) const SIDE: i32 = 16;
pub(crate) const SURFACE_SIZE: PixelSize = PixelSize::new(SIDE_LENGTH, SIDE_LENGTH);
const SIDE_LENGTH: u32 = {
    assert!(SIDE >= 0);
    SIDE.cast_unsigned()
};

pub(crate) struct DisplaySurface(Arc<Mutex<(i32, i32)>>);

impl DisplaySurface {
    pub fn new(width: i32, height: i32) -> Self {
        Self(Arc::new(Mutex::new((width, height))))
    }

    pub fn window(&self) -> SimulatedWindow {
        SimulatedWindow(Surface::Display(self.0.clone()))
    }

    pub fn resize(&self, width: i32, height: i32) {
        *lock_ignoring_poison(&self.0) = (width, height);
    }
}

#[derive(Clone)]
pub(crate) struct SimulatedWindow(Surface);

#[derive(Clone)]
enum Surface {
    Display(Arc<Mutex<(i32, i32)>>),
    Reader { key: usize, size: PixelSize },
}

impl SimulatedWindow {
    pub(crate) fn of_reader(queue: &Queue) -> Self {
        Self(Surface::Reader {
            key: queue.key,
            size: queue.size,
        })
    }

    pub(crate) fn reader(&self) -> Option<usize> {
        match self.0 {
            Surface::Reader { key, .. } => Some(key),
            Surface::Display(_) => None,
        }
    }

    fn lengths(&self) -> (i32, i32) {
        match &self.0 {
            Surface::Display(lengths) => *lock_ignoring_poison(lengths),
            Surface::Reader { size, .. } => size.signed().unwrap_or(WINDOW_SIZE_FAILURE),
        }
    }
}

impl PartialEq for SimulatedWindow {
    fn eq(&self, other: &Self) -> bool {
        match (&self.0, &other.0) {
            (Surface::Display(one), Surface::Display(other)) => Arc::ptr_eq(one, other),
            (Surface::Reader { key: one, .. }, Surface::Reader { key: other, .. }) => one == other,
            (Surface::Display(_), Surface::Reader { .. })
            | (Surface::Reader { .. }, Surface::Display(_)) => false,
        }
    }
}

struct UnpresentableWindow(SwapchainImageAccess);

// SAFETY: The trait is unsafe because a `Surface` destroys the handle that `create_surface` returns. This
// `create_surface` returns no handle, so no surface can outlive a native window.
unsafe impl Window for UnpresentableWindow {
    fn create_surface(&self, _: &Instance) -> Result<vk::SurfaceKHR, lavashell_vulkan::Error> {
        Err(lavashell_vulkan::Error::MissingExtension(
            android_surface::NAME,
        ))
    }

    fn swapchain_image_access(&self) -> SwapchainImageAccess {
        self.0
    }
}

pub struct VulkanRenderer {
    gpu: Rc<Gpu>,
    backend: Box<dyn CanvasBackend<HostTarget>>,
    paint: SurfacePaint,
    frame: HostTarget,
}

impl VulkanRenderer {
    pub(crate) fn new(registered: &Store) -> Result<Self, TestError> {
        let selected =
            select_backend::<dyn CanvasBackend<HostTarget>>(registered, &Store::default())
                .map_err(TestError::SelectDrawBackend)?;
        let extent =
            PixelExtent::new(SIDE_LENGTH, SIDE_LENGTH).map_err(TestError::SurfaceExtent)?;
        Ok(Self {
            gpu: GPU.with_borrow(Rc::clone),
            backend: selected.value,
            paint: SurfacePaint::new(DamageMode::Whole, None),
            frame: HostTarget::new(extent, OutputColorSpace::SrgbRgba8),
        })
    }

    fn foreign_importer(&self) -> Result<ForeignImporter, RendererError> {
        (self.gpu.reachable()).map_err(RendererError::ForeignExtensions)?;
        Ok(ForeignImporter::new(&self.gpu))
    }

    pub(crate) fn present(
        &mut self,
        painter: &mut Painter,
        request: FrameRequest<'_>,
        imports: &[BoundImport<ForeignImport>],
    ) -> Result<FrameOutcome, TestError> {
        self.gpu.reachable().map_err(TestError::LostDevice)?;
        if self.gpu.pending.replace(false) {
            return Ok(FrameOutcome::Pending);
        }
        *self.frame.external_mut() = (imports.iter())
            .map(|bound| (bound.image.clone(), bound.import.acquire()))
            .collect();
        let kept_pixels = || Ok::<_, Infallible>(SurfaceContents::Current);
        let plan = (painter.plan_frame(&mut self.paint, request, kept_pixels))
            .map_err(TestError::PlanFrame)?;
        let drawn = (self.backend).execute_plan(&mut self.frame, plan);
        let _simulated_frames_take_no_gpu_time = drawn
            .inspect_err(|_| self.paint.invalidate())
            .map_err(TestError::DrawFrame)?;
        Ok(FrameOutcome::Shown)
    }

    pub(crate) fn pixel(&self, x: u32, y: u32) -> Result<[u8; 4], TestError> {
        (self.frame.output().pixel_rgba8(x, y)).map_err(TestError::ReadPixel)
    }
}

impl ImageQueues for Simulated {
    type Window = SimulatedWindow;
    type Reader = ImageReader;
    type Image = Image;
    type Buffer = HardwareBuffer;
    type MediaError = MediaError;

    fn create_reader(
        lengths: (i32, i32),
        _: StreamFormat,
        max_images: i32,
    ) -> Result<ImageReader, MediaError> {
        ImageReader::new(lengths, max_images)
    }

    fn listen_for_frames(
        reader: &mut ImageReader,
        listener: FrameListener,
    ) -> Result<(), MediaError> {
        reader.set_image_listener(listener)
    }

    fn listen_for_removals(
        reader: &mut ImageReader,
        listener: RemovalListener,
    ) -> Result<(), MediaError> {
        reader.set_buffer_removed_listener(listener)
    }

    fn reader_window(reader: &ImageReader) -> Result<SimulatedWindow, MediaError> {
        reader.window()
    }

    unsafe fn acquire_next_image(
        reader: &ImageReader,
    ) -> Result<Option<FencedImage<Image>>, MediaError> {
        reader.acquire_next_image()
    }

    fn image_buffer(image: &Image) -> Result<HardwareBuffer, MediaError> {
        image.hardware_buffer()
    }

    fn image_crop(image: &Image) -> Result<CropRect, MediaError> {
        image.crop_rect()
    }

    fn return_image_after(image: Image, fence: OwnedFd) {
        image.delete_async(fence);
    }

    fn buffer_id(buffer: &HardwareBuffer) -> std::io::Result<u64> {
        buffer.id()
    }

    fn describe_buffer(buffer: &HardwareBuffer) -> BufferDescription {
        buffer.describe()
    }
}

impl ForeignImports for Simulated {
    type Gpu = VulkanRenderer;
    type Importer = ForeignImporter;
    type Memory = HardwareBufferMemory;
    type Sampled = SampledMemory;
    type Import = ForeignImport;
    type Completion = Completion;
    type PropertiesError = RendererError;
    type ReleaseError = ReleaseError;

    fn importer(gpu: &VulkanRenderer) -> Result<ForeignImporter, RendererError> {
        gpu.foreign_importer()
    }

    fn supports_presentation_time(gpu: &VulkanRenderer) -> bool {
        gpu.gpu.display_timing.get()
    }

    fn read_memory(
        importer: &ForeignImporter,
        buffer: &HardwareBuffer,
        size: PixelSize,
    ) -> Result<Option<HardwareBufferMemory>, RendererError> {
        HardwareBufferMemory::read(importer, buffer, size)
    }

    fn sampling(
        importer: &ForeignImporter,
        memory: HardwareBufferMemory,
    ) -> Sampling<SampledMemory> {
        importer.sampling(memory)
    }

    fn import(
        importer: &ForeignImporter,
        sampled: &SampledMemory,
    ) -> Result<ForeignImport, RendererError> {
        importer.import(sampled)
    }

    fn sampled_color(_: &ForeignImport, produced: ExternalColor) -> ExternalColor {
        produced
    }

    fn release(
        importer: &mut ForeignImporter,
        _: &mut VulkanRenderer,
        imports: &[Rc<ForeignImport>],
    ) -> Result<Option<OwnedFd>, ReleaseError> {
        importer.release(imports)
    }

    fn completion(
        importer: &ForeignImporter,
        _: &mut VulkanRenderer,
    ) -> Result<Completion, RendererError> {
        importer.completion()
    }

    fn completion_status(completion: &Completion) -> Result<CompletionStatus, RendererError> {
        completion.status()
    }

    fn poll(importer: &mut ForeignImporter, _: &mut VulkanRenderer) -> Result<(), RendererError> {
        importer.poll()
    }

    fn copy_release_fence(importer: &ForeignImporter, fence: &OwnedFd) -> std::io::Result<OwnedFd> {
        importer.copy_release_fence(fence)
    }
}

impl NativeApi for Simulated {
    type Presentation = HeadlessPresentation;

    fn window_lengths(window: &SimulatedWindow) -> (i32, i32) {
        window.lengths()
    }

    fn vulkan_window(_window: &SimulatedWindow, access: SwapchainImageAccess) -> VulkanWindow {
        Arc::new(UnpresentableWindow(access))
    }
}
