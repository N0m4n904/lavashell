// SPDX-License-Identifier: GPL-3.0-only
mod buffer_format;
mod completion;
mod deferred_release;
mod driver;
mod embedded;
mod external;
mod foreign;
mod presentation;
mod scene;
mod scene_mailbox;
mod wsi;

pub use completion::Completion;
pub use embedded::EmbeddedVulkanRenderer;
pub(crate) use external::SCENE_COLOR;
pub use external::{CompletedRelease, ExternalImage, PendingRelease, ReleaseProgress, SceneImage};
pub use foreign::{FOREIGN_IMPORT_EXTENSIONS, ForeignImport, ForeignImporter, SampledMemory};
pub use presentation::{HeadlessPresentation, PresentationBackend};
pub use scene::{PendingScene, SceneCompletion, SceneSource};
pub use scene_mailbox::{CompletedScene, SceneMailbox};
pub(crate) use wsi::DrawnFrame;
pub use wsi::{PresentingBackend, SurfaceTarget};

#[cfg(test)]
mod tests;

use crate::Error;
use ash::vk;
use lavashell_core::frame::FrameTime;
use lavashell_core::prelude::PixelSize;
use lavashell_draw::DrawError;
use lavashell_enum_values::FlagSet;
use lavashell_platform::SurfaceAlpha;
use lavashell_store::Store;
use lavashell_vulkan::{
    DMA_BUF_EXTENSIONS, Device, DeviceFeature, DeviceFeatureRequests, DeviceRequest, ExtensionSet,
    Features, Instance, InstanceRequest, RenderTarget, Window,
};
use std::sync::{Arc, Once};
use std::time::Duration;

#[derive(Clone, Copy)]
pub(crate) struct PresentTarget {
    pub(crate) size: PixelSize,
    pub(crate) time: Option<Duration>,
    pub(crate) tracked_frame: Option<FrameTime>,
}

pub struct VulkanRenderer {
    device: Arc<Device>,
    pub device_name: String,
    imported: external::Imports,
    transform: Option<vk::SurfaceTransformFlagsKHR>,
    presentation_time_dropped: Once,
    finished_a_frame: bool,
}

impl VulkanRenderer {
    pub fn headless() -> Result<Self, Error> {
        Self::new(&HeadlessPresentation::without_surfaces(), &Store::default())
    }

    pub fn new(backend: &impl PresentationBackend, registered: &Store) -> Result<Self, Error> {
        let available = Instance::available_extensions().map_err(Error::InstanceExtensions)?;
        let extended = available.contains(ash::ext::swapchain_colorspace::NAME);
        let extensions = presentation::instance_extensions(backend.surface_extension(), extended);
        let request = InstanceRequest {
            api_version: vk::API_VERSION_1_1,
            extensions: &extensions,
        };
        let instance = Instance::create(&request).map_err(Error::Instance)?;
        let device = create_device(&instance, backend, registered)?;
        let physical = device.physical_device();
        let device_name = physical.name().map_err(Error::PhysicalDevice)?;
        Ok(Self {
            device,
            device_name,
            imported: external::Imports::default(),
            transform: backend.transform(),
            presentation_time_dropped: Once::new(),
            finished_a_frame: false,
        })
    }

    pub fn surface_target(
        &self,
        window: Arc<dyn Window>,
        alpha: SurfaceAlpha,
    ) -> Result<SurfaceTarget, Error> {
        SurfaceTarget::new(Arc::clone(&self.device), window, alpha, self.transform)
    }

    #[must_use]
    pub fn device(&self) -> &Arc<Device> {
        &self.device
    }

    #[must_use]
    pub fn supports_presentation_time(&self) -> bool {
        has_display_timing(&self.device)
    }

    pub(crate) fn lost_after_a_finished_frame(&mut self) -> bool {
        self.finished_a_frame
            && matches!(
                self.device.wait_idle(),
                Err(lavashell_vulkan::Error::WaitIdle(
                    vk::Result::ERROR_DEVICE_LOST
                ))
            )
    }

    pub(crate) fn draw_in<T>(
        &mut self,
        target: &mut SurfaceTarget,
        backend: &mut PresentingBackend,
        present: PresentTarget,
        draw: impl FnOnce(&mut PresentingBackend, &mut RenderTarget) -> Result<T, DrawError>,
        before_present: impl FnOnce(),
    ) -> Result<DrawnFrame<T>, Error> {
        if !target.belongs_to(&self.device) {
            return Err(Error::ForeignTarget);
        }
        let schedule = wsi::PresentSchedule {
            presentation_time: self.presentation_time(present.time)?,
            tracked_frame: present.tracked_frame,
        };
        let drawn = target.draw(backend, present.size, schedule, draw, before_present)?;
        if !self.finished_a_frame && matches!(drawn, DrawnFrame::Drawn { .. }) {
            target.finish_frames()?;
            self.finished_a_frame = true;
        }
        Ok(drawn)
    }

    fn presentation_time(
        &self,
        time: Option<Duration>,
    ) -> Result<Option<wsi::PresentationTime>, Error> {
        match time {
            Some(time) if self.supports_presentation_time() => {
                wsi::PresentationTime::new(time).map(Some)
            }
            Some(_) => {
                self.presentation_time_dropped.call_once(|| {
                    log::warn!(
                        "the Vulkan device {} does not support VK_GOOGLE_display_timing, so it presents frames at once instead of at their presentation time",
                        self.device_name
                    );
                });
                Ok(None)
            }
            None => Ok(None),
        }
    }
}

impl Drop for VulkanRenderer {
    fn drop(&mut self) {
        if let Err(error) = self.poll_scene_imports()
            && !self.device.is_lost()
        {
            log::error!("the renderer is dropped with scene imports it cannot release: {error}");
        }
        if let Err(error) = self.device.wait_idle()
            && !error.is_device_lost()
        {
            log::error!("the renderer is dropped without finishing its GPU work: {error}");
        }
        self.imported.clear();
    }
}

fn has_display_timing(device: &Device) -> bool {
    device.contains(ash::google::display_timing::NAME)
}

fn create_device(
    instance: &Arc<Instance>,
    backend: &impl PresentationBackend,
    registered: &Store,
) -> Result<Arc<Device>, Error> {
    let picked = driver::pick_device(instance, backend)?;
    let mut extensions = Vec::new();
    for name in DMA_BUF_EXTENSIONS
        .into_iter()
        .chain(FOREIGN_IMPORT_EXTENSIONS)
        .chain(presentation::device_extensions(backend))
    {
        if picked.extensions.contains(name) && !extensions.contains(&name) {
            extensions.push(name);
        }
    }
    let offered = picked.physical.features();
    let maintenance = backend
        .surface_extension()
        .map(|_| DeviceFeature::SwapchainMaintenance);
    let presented = Features::new(maintenance);
    let request = DeviceRequest {
        queue_family: picked.family,
        extensions: &extensions,
        features: (backend.feature_requests())
            .union(
                registered
                    .get::<DeviceFeatureRequests>()
                    .copied()
                    .unwrap_or_default(),
            )
            .supported_by(offered)
            .union(presented),
    };
    Device::create(picked.physical, &request).map_err(Error::Device)
}
