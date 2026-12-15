// SPDX-License-Identifier: GPL-3.0-only
use crate::{
    BufferError, CopyError, DescriptorError, DeviceFeature, DeviceIdentity, ImageState, PassError,
    PipelineError, RenderTargetError, ShaderError, SpanEdge, SwapchainProperty, ViewError,
};
use ash::vk;
use lavashell_error_chain::next_step::{NamesNextStep, NextStep};
use raw_window_handle::HandleError;
use std::ffi::{CStr, FromBytesUntilNulError};
use std::num::{NonZeroU32, TryFromIntError};
use std::str::Utf8Error;
use std::time::TryFromFloatSecsError;

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("cannot list the instance extensions")]
    InstanceExtensions(#[source] vk::Result),
    #[error("cannot create the Vulkan instance")]
    CreateInstance(#[source] vk::Result),
    #[error("cannot list the physical devices")]
    PhysicalDevices(#[source] vk::Result),
    #[error("cannot list the extensions of the physical device")]
    DeviceExtensions(#[source] vk::Result),
    #[error("the name of the physical device is not terminated")]
    DeviceName(#[source] FromBytesUntilNulError),
    #[error("the name of the physical device is not UTF-8")]
    DeviceNameEncoding(#[source] Utf8Error),
    #[error(
        "the query needs Vulkan {required:#x}, and the instance or the device offers {available:#x}"
    )]
    ApiVersion { required: u32, available: u32 },
    #[error("the Vulkan instance or device lacks {0:?}")]
    MissingExtension(&'static CStr),
    #[error("the device lacks sampler YCbCr conversion")]
    MissingYcbcrConversion,
    #[error(
        "the device lacks the swapchain maintenance feature that reports finished presentations"
    )]
    MissingSwapchainMaintenance,
    #[error("the device does not support dual-source blending")]
    MissingDualSrcBlend,
    #[error("the device does not support robust buffer access")]
    MissingRobustBufferAccess,
    #[error("the device has no queue family {0}")]
    QueueFamily(u32),
    #[error("cannot create the logical device")]
    CreateDevice(#[source] vk::Result),
    #[error("the device was lost")]
    DeviceLost,
    #[error("cannot wait until the device is idle")]
    WaitIdle(#[source] vk::Result),
    #[error("cannot create a fence")]
    CreateFence(#[source] vk::Result),
    #[error("cannot read the status of a fence")]
    FenceStatus(#[source] vk::Result),
    #[error("cannot wait for a fence")]
    WaitFence(#[source] vk::Result),
    #[error("cannot create a semaphore")]
    CreateSemaphore(#[source] vk::Result),
    #[error("cannot create a pipeline cache")]
    CreatePipelineCache(#[source] vk::Result),
    #[error("cannot read the bytes of a pipeline cache")]
    PipelineCacheData(#[source] vk::Result),
    #[error("cannot merge the pipelines of a copied pipeline cache into its original")]
    MergePipelineCaches(#[source] vk::Result),
    #[error("cannot export a sync fd of a semaphore")]
    ExportSemaphore(#[source] vk::Result),
    #[error("cannot submit to the queue")]
    Submit(#[source] vk::Result),
    #[error("cannot create a command pool")]
    CreateCommandPool(#[source] vk::Result),
    #[error("cannot allocate a command buffer")]
    AllocateCommandBuffer(#[source] vk::Result),
    #[error("the driver allocated no command buffer")]
    NoCommandBuffer,
    #[error("cannot reset a command pool")]
    ResetCommandPool(#[source] vk::Result),
    #[error("cannot begin recording commands")]
    BeginCommands(#[source] vk::Result),
    #[error("cannot finish recording commands")]
    EndCommands(#[source] vk::Result),
    #[error("the commands do not know the state of the image")]
    UnknownImageState,
    #[error("an image cannot move into {0:?}")]
    TargetLayout(vk::ImageLayout),
    #[error("an image outside the queue cannot change its layout")]
    ExternalTransition,
    #[error("the operation needs an image with {required:?}, but the image has {usage:?}")]
    ImageUsage {
        required: vk::ImageUsageFlags,
        usage: vk::ImageUsageFlags,
    },
    #[error(transparent)]
    Copy(#[from] CopyError),
    #[error(transparent)]
    RenderTarget(#[from] RenderTargetError),
    #[error(transparent)]
    Buffer(#[from] BufferError),
    #[error(transparent)]
    View(#[from] ViewError),
    #[error(transparent)]
    Pass(#[from] PassError),
    #[error(transparent)]
    Shader(#[from] ShaderError),
    #[error(transparent)]
    Descriptor(#[from] DescriptorError),
    #[error(transparent)]
    Pipeline(#[from] PipelineError),
    #[error("the operation needs {0:?}, which the device has not enabled")]
    FeatureNotEnabled(DeviceFeature),
    #[error("the object belongs to another device")]
    ForeignObject,
    #[error("the device cannot create the image")]
    ImageSupport(#[source] vk::Result),
    #[error("the device cannot share the memory of the image")]
    DeviceCannotShare,
    #[error("the image is larger than the device supports")]
    ImageExtent,
    #[error("cannot create an image")]
    CreateImage(#[source] vk::Result),
    #[error("no memory type suits the image")]
    NoMemoryType,
    #[error("cannot allocate memory")]
    AllocateMemory(#[source] vk::Result),
    #[error("cannot bind memory to an image")]
    BindMemory(#[source] vk::Result),
    #[error("cannot export the memory of an image")]
    ExportMemory(#[source] vk::Result),
    #[error("the driver exported the memory of an image without a file descriptor")]
    MemoryWithoutDescriptor,
    #[error("cannot duplicate the file descriptor of exported memory")]
    DuplicateDescriptor(#[source] std::io::Error),
    #[error("the exported memory does not contain the image")]
    ExportedMemoryMismatch,
    #[error("the release belongs to an image other than the imported one")]
    ForeignRelease,
    #[error("the foreign memory does not report a Vulkan format")]
    ForeignWithoutFormat,
    #[error("the foreign memory does not report an external format")]
    ForeignWithoutExternalFormat,
    #[error("the foreign memory does not report a memory type")]
    ForeignWithoutMemoryType,
    #[error("the foreign memory was exported on {exporter:?}, not on the importing {importer:?}")]
    ForeignFromAnotherDevice {
        exporter: Box<DeviceIdentity>,
        importer: Box<DeviceIdentity>,
    },
    #[error("the foreign memory refuses an import on this device into an image with usage {0:?}")]
    ForeignImportRefused(vk::ImageUsageFlags),
    #[error("an image in an external format supports only sampling, not {0:?}")]
    ExternalFormatUsage(vk::ImageUsageFlags),
    #[error("the queue family of the device records no timestamps")]
    NoTimestamps,
    #[error("cannot create a query pool")]
    CreateQueryPool(#[source] vk::Result),
    #[error(
        "the device reports {0} nanoseconds per timestamp tick, which is not a positive number"
    )]
    TimestampPeriod(f64),
    #[error("the time between two timestamps does not fit a duration")]
    TimestampDuration(#[source] TryFromFloatSecsError),
    #[error("cannot read the results of queries")]
    QueryResults(#[source] vk::Result),
    #[error("a timer of {0} spans needs more timestamp queries than Vulkan counts")]
    TimerSpans(NonZeroU32),
    #[error("the span {span} is outside the {spans} spans of the timer")]
    TimerSpan { span: u32, spans: NonZeroU32 },
    #[error("a recording stamps a timer it did not reset")]
    TimerNotReset,
    #[error("a recording stamps the {edge:?} of the span {span} twice")]
    TimerStampedTwice { span: u32, edge: SpanEdge },
    #[error(
        "a timer span ends more than half the range of the timestamp counter after its start, \
         so its end was stamped before its start"
    )]
    TimerSpanReversed,
    #[error("the native window is already destroyed")]
    DestroyedWindow,
    #[error("cannot read the handle of the native display or window")]
    NativeHandle(#[source] HandleError),
    #[error(
        "the native display or window returns a handle that the surface extension does not accept"
    )]
    UnsupportedNativeHandle,
    #[error("cannot create a surface")]
    CreateSurface(#[source] vk::Result),
    #[error("cannot query whether the surface presents")]
    SurfaceSupport(#[source] vk::Result),
    #[error("cannot query the capabilities of the surface")]
    SurfaceCapabilities(#[source] vk::Result),
    #[error("cannot list the formats of the surface")]
    SurfaceFormats(#[source] vk::Result),
    #[error("cannot list the present modes of the surface")]
    SurfacePresentModes(#[source] vk::Result),
    #[error("the queue cannot present to the surface")]
    SurfacePresentation,
    #[error("the surface does not support the requested {0:?}")]
    SwapchainRequest(SwapchainProperty),
    #[error("cannot create a swapchain")]
    CreateSwapchain(#[source] vk::Result),
    #[error("cannot list the images of a swapchain")]
    SwapchainImages(#[source] vk::Result),
    #[error("cannot acquire a swapchain image")]
    Acquire(#[source] vk::Result),
    #[error("the presentation engine returned image {0}, which the swapchain does not have")]
    UnknownSwapchainImage(u32),
    #[error("the recording leaves the swapchain image in {0:?} instead of the presentation layout")]
    NotPresentable(vk::ImageLayout),
    #[error(
        "the recording assumed a resident image in {assumed:?}, and a submission before it left the image in {found:?}"
    )]
    ResidentMoved {
        assumed: ImageState,
        found: ImageState,
    },
    #[error("a held image goes back to its producer while a render target still binds it")]
    HeldImageBound,
    #[error("the present time does not fit the nanoseconds of `VK_GOOGLE_display_timing`")]
    PresentTime(#[source] TryFromIntError),
    #[error("cannot present a swapchain image")]
    Present(#[source] vk::Result),
    #[error("cannot read the refresh cycle duration of a swapchain")]
    RefreshCycleDuration(#[source] vk::Result),
    #[error("cannot read the past presentation timings of a swapchain")]
    PastPresentationTimings(#[source] vk::Result),
}

impl Error {
    #[must_use]
    pub fn is_device_lost(&self) -> bool {
        matches!(self, Self::DeviceLost)
            || std::error::Error::source(self)
                .and_then(|source| source.downcast_ref::<vk::Result>())
                .is_some_and(|&result| result == vk::Result::ERROR_DEVICE_LOST)
    }
}

impl NamesNextStep for Error {
    fn next_step(&self) -> NextStep {
        match self {
            Self::InstanceExtensions(result)
            | Self::CreateInstance(result)
            | Self::PhysicalDevices(result)
            | Self::DeviceExtensions(result)
            | Self::CreateDevice(result)
            | Self::WaitIdle(result)
            | Self::CreateFence(result)
            | Self::FenceStatus(result)
            | Self::WaitFence(result)
            | Self::CreateSemaphore(result)
            | Self::CreatePipelineCache(result)
            | Self::PipelineCacheData(result)
            | Self::MergePipelineCaches(result)
            | Self::ExportSemaphore(result)
            | Self::Submit(result)
            | Self::CreateCommandPool(result)
            | Self::AllocateCommandBuffer(result)
            | Self::ResetCommandPool(result)
            | Self::BeginCommands(result)
            | Self::EndCommands(result)
            | Self::ImageSupport(result)
            | Self::CreateImage(result)
            | Self::AllocateMemory(result)
            | Self::BindMemory(result)
            | Self::ExportMemory(result)
            | Self::CreateQueryPool(result)
            | Self::QueryResults(result)
            | Self::CreateSurface(result)
            | Self::SurfaceSupport(result)
            | Self::SurfaceCapabilities(result)
            | Self::SurfaceFormats(result)
            | Self::SurfacePresentModes(result)
            | Self::CreateSwapchain(result)
            | Self::SwapchainImages(result)
            | Self::Acquire(result)
            | Self::Present(result)
            | Self::RefreshCycleDuration(result)
            | Self::PastPresentationTimings(result) => next_step_after(*result),
            Self::DuplicateDescriptor(_) => NextStep::FreeSystemResources,
            Self::ForeignWithoutFormat
            | Self::ForeignWithoutExternalFormat
            | Self::ForeignWithoutMemoryType
            | Self::ForeignFromAnotherDevice { .. }
            | Self::ForeignImportRefused(_) => NextStep::ChangeTheStreamProducer,
            Self::Copy(error) => error.next_step(),
            Self::RenderTarget(error) => error.next_step(),
            Self::Buffer(error) => error.next_step(),
            Self::View(error) => error.next_step(),
            Self::Pass(error) => error.next_step(),
            Self::Shader(error) => error.next_step(),
            Self::Descriptor(error) => error.next_step(),
            Self::Pipeline(error) => error.next_step(),
            Self::DeviceLost
            | Self::DeviceName(_)
            | Self::DeviceNameEncoding(_)
            | Self::ApiVersion { .. }
            | Self::MissingExtension(_)
            | Self::MissingYcbcrConversion
            | Self::MissingSwapchainMaintenance
            | Self::MissingDualSrcBlend
            | Self::MissingRobustBufferAccess
            | Self::NoCommandBuffer
            | Self::DeviceCannotShare
            | Self::NoMemoryType
            | Self::MemoryWithoutDescriptor
            | Self::NoTimestamps
            | Self::TimestampPeriod(_)
            | Self::SurfacePresentation
            | Self::SwapchainRequest(_)
            | Self::UnknownSwapchainImage(_) => NextStep::UpdateGraphicsDriver,
            Self::UnsupportedNativeHandle | Self::NativeHandle(HandleError::NotSupported) => {
                NextStep::UseSupportingPlatform
            }
            Self::QueueFamily(_)
            | Self::UnknownImageState
            | Self::TargetLayout(_)
            | Self::ExternalTransition
            | Self::ForeignObject
            | Self::ImageUsage { .. }
            | Self::FeatureNotEnabled(_)
            | Self::ImageExtent
            | Self::ExportedMemoryMismatch
            | Self::ForeignRelease
            | Self::NotPresentable(_)
            | Self::ResidentMoved { .. }
            | Self::HeldImageBound
            | Self::ExternalFormatUsage(_)
            | Self::TimestampDuration(_)
            | Self::TimerSpans(_)
            | Self::TimerSpan { .. }
            | Self::TimerNotReset
            | Self::TimerStampedTwice { .. }
            | Self::TimerSpanReversed
            | Self::DestroyedWindow
            | Self::NativeHandle(_)
            | Self::PresentTime(_) => NextStep::ReportTheFailure,
        }
    }
}

pub(crate) fn next_step_after(result: vk::Result) -> NextStep {
    match result {
        vk::Result::ERROR_OUT_OF_HOST_MEMORY | vk::Result::ERROR_TOO_MANY_OBJECTS => {
            NextStep::FreeSystemResources
        }
        vk::Result::ERROR_OUT_OF_DEVICE_MEMORY
        | vk::Result::ERROR_OUT_OF_POOL_MEMORY
        | vk::Result::ERROR_FRAGMENTED_POOL
        | vk::Result::ERROR_FRAGMENTATION => NextStep::FreeGpuMemory,
        vk::Result::ERROR_INITIALIZATION_FAILED
        | vk::Result::ERROR_DEVICE_LOST
        | vk::Result::ERROR_INCOMPATIBLE_DRIVER
        | vk::Result::ERROR_LAYER_NOT_PRESENT
        | vk::Result::ERROR_EXTENSION_NOT_PRESENT
        | vk::Result::ERROR_FEATURE_NOT_PRESENT
        | vk::Result::ERROR_FORMAT_NOT_SUPPORTED => NextStep::UpdateGraphicsDriver,
        vk::Result::ERROR_SURFACE_LOST_KHR => NextStep::StartInDesktopSession,
        _ => NextStep::ReportTheFailure,
    }
}

#[cfg(test)]
mod tests;
