// SPDX-License-Identifier: GPL-3.0-only
use ash::vk;
use lavashell_error_chain::InOrder;
use lavashell_error_chain::next_step::{NamesNextStep, NextStep};
use lavashell_renderer::MultipleFailures;
use lavashell_store::SelectionError;

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("cannot list the Vulkan instance extensions")]
    InstanceExtensions(#[source] lavashell_vulkan::Error),
    #[error("cannot create the Vulkan instance")]
    Instance(#[source] lavashell_vulkan::Error),
    #[error("cannot list the Vulkan physical devices")]
    PhysicalDevices(#[source] lavashell_vulkan::Error),
    #[error("cannot query a Vulkan physical device")]
    PhysicalDevice(#[source] lavashell_vulkan::Error),
    #[error("cannot find a Vulkan 1.1 device with a graphics queue for the renderer")]
    NoDevice,
    #[error("cannot create the Vulkan device")]
    Device(#[source] lavashell_vulkan::Error),
    #[error("cannot draw a frame")]
    DeviceLost(#[source] lavashell_vulkan::Error),
    #[error("cannot submit a signal that GPU work has completed")]
    SubmitCompletion(#[source] lavashell_vulkan::Error),
    #[error("cannot read whether GPU work has completed")]
    CompletionStatus(#[source] lavashell_vulkan::Error),
    #[error("the Vulkan device cannot import foreign memory")]
    ForeignExtensions(#[source] lavashell_vulkan::Error),
    #[error("cannot export a scene image")]
    ExportScene(#[source] lavashell_vulkan::Error),
    #[error("an imported scene image of {0:?} cannot be sampled as sRGB RGBA")]
    SceneFormat(vk::Format),
    #[error("cannot import a scene image")]
    ImportScene(#[source] lavashell_vulkan::Error),
    #[error("cannot acquire a scene image from the producer that made it")]
    AcquireScene(#[source] lavashell_vulkan::Error),
    #[error("cannot hand a scene image back to the producer that made it")]
    ReleaseScene(#[source] lavashell_vulkan::Error),
    #[error("cannot read whether a scene image went back to the producer that made it")]
    ReleaseSceneStatus(#[source] lavashell_vulkan::Error),
    #[error("the scene mailbox is full with pending scenes")]
    SceneMailboxFull,
    #[error("scene generation {generation} is not newer than the published generation {published}")]
    StaleScene { generation: u64, published: u64 },
    #[error("cannot import foreign memory")]
    ImportForeign(#[source] lavashell_vulkan::Error),
    #[error("cannot sample an imported foreign image")]
    SampleForeign(#[source] lavashell_vulkan::Error),
    #[error("cannot hand imported images back to the foreign queue family")]
    HandBackForeign(#[source] lavashell_vulkan::Error),
    #[error("cannot signal the release fence of the frames of streams")]
    SignalRelease(#[source] lavashell_vulkan::Error),
    #[error("embedded rendering needs Vulkan 1.1, and the host instance has {0:#x}")]
    HostApiVersion(u32),
    #[error("no drawing backend registered for render targets could start on the host device")]
    SelectEmbeddedBackend(#[source] SelectionError<lavashell_draw::DrawError>),
    #[error("the host image and its ready semaphore make no render target")]
    EmbeddedTarget(#[source] lavashell_vulkan::Error),
    #[error("cannot draw a frame into a host image")]
    DrawEmbedded(#[source] lavashell_draw::DrawError),
    #[error("cannot create a Vulkan surface for the window")]
    CreateSurface(#[source] lavashell_vulkan::Error),
    #[error("cannot ask whether the graphics queue can present to the Vulkan surface")]
    QuerySurfacePresentation(#[source] lavashell_vulkan::Error),
    #[error("cannot read the capabilities of the Vulkan surface")]
    QuerySurfaceCapabilities(#[source] lavashell_vulkan::Error),
    #[error("cannot list the formats of the Vulkan surface")]
    QuerySurfaceFormats(#[source] lavashell_vulkan::Error),
    #[error("cannot query swapchain image support")]
    QuerySwapchainImageSupport(#[source] lavashell_vulkan::Error),
    #[error("the graphics queue cannot present to the surface")]
    SurfacePresentation,
    #[error("cannot find an SDR sRGB format on the surface")]
    NoSurfaceFormat,
    #[error("cannot find a composite alpha mode that the target can use on the surface")]
    NoCompositeAlpha,
    #[error("cannot create the swapchain")]
    CreateSwapchain(#[source] lavashell_vulkan::Error),
    #[error("cannot wait for an earlier frame of the swapchain")]
    WaitFrame(#[source] lavashell_vulkan::Error),
    #[error("the HDR mastering metadata is invalid")]
    InvalidHdrMetadata,
    #[error("the HDR mastering metadata lies beyond the range of a Vulkan float")]
    HdrMetadataRange(#[source] lavashell_draw::DrawError),
    #[error("cannot set the HDR mastering metadata of the swapchain")]
    SetHdrMetadata(#[source] lavashell_vulkan::Error),
    #[error("the surface target belongs to another renderer")]
    ForeignTarget,
    #[error("cannot acquire a swapchain image")]
    Acquire(#[source] lavashell_vulkan::Error),
    #[error("cannot draw a frame into a swapchain image")]
    DrawFrame(#[source] lavashell_draw::DrawError),
    #[error("cannot hand a drawn swapchain image on to its presentation")]
    FinishDrawing(#[source] lavashell_vulkan::Error),
    #[error("cannot present a swapchain image")]
    Present(#[source] lavashell_vulkan::Error),
    #[error("the presentation time {0:?} is outside 1..=i64::MAX nanoseconds")]
    PresentationTimeRange(std::time::Duration),
    #[error("the surface requires an explicit timestamp on every frame after the first")]
    ExplicitTimestampRequired,
    #[error("the Vulkan graphics queue has already retired")]
    QueueRetired,
    #[error("{}", InOrder(.0))]
    Several(Vec<Error>),
}

impl Error {
    #[must_use]
    pub fn is_device_lost(&self) -> bool {
        match self {
            Self::Several(failures) => failures.iter().any(Self::is_device_lost),
            other => std::error::Error::source(other)
                .and_then(|source| source.downcast_ref::<lavashell_vulkan::Error>())
                .is_some_and(lavashell_vulkan::Error::is_device_lost),
        }
    }
}

impl MultipleFailures for Error {
    fn several(failures: Vec<Self>) -> Self {
        Self::Several(failures)
    }

    fn into_failures(self) -> Vec<Self> {
        match self {
            Self::Several(failures) => failures,
            failure => vec![failure],
        }
    }
}

impl NamesNextStep for Error {
    fn next_step(&self) -> NextStep {
        match self {
            Self::InstanceExtensions(error)
            | Self::Instance(error)
            | Self::PhysicalDevices(error)
            | Self::PhysicalDevice(error)
            | Self::Device(error)
            | Self::DeviceLost(error)
            | Self::SubmitCompletion(error)
            | Self::CompletionStatus(error)
            | Self::ForeignExtensions(error)
            | Self::ExportScene(error)
            | Self::ImportScene(error)
            | Self::AcquireScene(error)
            | Self::ReleaseScene(error)
            | Self::ReleaseSceneStatus(error)
            | Self::ImportForeign(error)
            | Self::SampleForeign(error)
            | Self::HandBackForeign(error)
            | Self::SignalRelease(error)
            | Self::EmbeddedTarget(error)
            | Self::CreateSurface(error)
            | Self::QuerySurfacePresentation(error)
            | Self::QuerySurfaceCapabilities(error)
            | Self::QuerySurfaceFormats(error)
            | Self::QuerySwapchainImageSupport(error)
            | Self::CreateSwapchain(error)
            | Self::WaitFrame(error)
            | Self::SetHdrMetadata(error)
            | Self::Acquire(error)
            | Self::FinishDrawing(error)
            | Self::Present(error) => error.next_step(),
            Self::DrawFrame(error) | Self::DrawEmbedded(error) => error.next_step(),
            Self::SelectEmbeddedBackend(error) => error.next_step(),
            Self::HdrMetadataRange(failure) => failure.next_step(),
            Self::NoDevice
            | Self::HostApiVersion(_)
            | Self::SurfacePresentation
            | Self::NoSurfaceFormat
            | Self::NoCompositeAlpha => NextStep::UpdateGraphicsDriver,
            Self::SceneFormat(_)
            | Self::SceneMailboxFull
            | Self::StaleScene { .. }
            | Self::InvalidHdrMetadata
            | Self::ForeignTarget
            | Self::PresentationTimeRange(_)
            | Self::ExplicitTimestampRequired
            | Self::QueueRetired => NextStep::ReportTheFailure,
            Self::Several(failures) => failures.next_step(),
        }
    }
}

#[cfg(test)]
mod tests;
