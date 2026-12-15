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
use lavashell_actor::Outlet;
use lavashell_core::frame::FrameTime;
use lavashell_core::prelude::PixelSize;
use lavashell_core::surface::SurfaceId;
use lavashell_draw::DrawError;
use lavashell_enum_values::FlagSet;
use lavashell_platform::SurfaceAlpha;
use lavashell_store::Store;
use lavashell_vulkan::{
    DMA_BUF_EXTENSIONS, Device, DeviceFeature, DeviceFeatureRequests, DeviceQueue, DeviceRequest,
    ExtensionSet, Features, GpuProgress, Instance, InstanceRequest, QueuedTarget, Surface, Window,
};
use std::sync::{Arc, Once, Weak};
use std::time::Duration;

#[derive(Clone, Copy)]
pub(crate) struct PresentTarget {
    pub(crate) size: PixelSize,
    pub(crate) time: Option<Duration>,
    pub(crate) tracked_frame: Option<FrameTime>,
}

struct RetiringSurface {
    id: SurfaceId,
    surface: Weak<Surface>,
}

pub struct VulkanRenderer {
    imported: external::Imports,
    retiring_surfaces: Vec<RetiringSurface>,
    queue: Option<DeviceQueue>,
    device: Arc<Device>,
    pub device_name: String,
    transform: Option<vk::SurfaceTransformFlagsKHR>,
    presentation_time_dropped: Once,
    clean_shutdown: bool,
    waiter_stopping: bool,
}

impl VulkanRenderer {
    pub fn headless() -> Result<Self, Error> {
        Self::new(&HeadlessPresentation::without_surfaces(), &Store::default())
    }

    pub fn new(backend: &impl PresentationBackend, registered: &Store) -> Result<Self, Error> {
        Self::new_with_progress(backend, registered, None)
    }

    pub fn new_with_progress(
        backend: &impl PresentationBackend,
        registered: &Store,
        gpu_progress: Option<Outlet<()>>,
    ) -> Result<Self, Error> {
        let available = Instance::available_extensions().map_err(Error::InstanceExtensions)?;
        let extended = available.contains(ash::ext::swapchain_colorspace::NAME);
        let extensions = presentation::instance_extensions(backend.surface_extension(), extended);
        let request = InstanceRequest {
            api_version: vk::API_VERSION_1_1,
            extensions: &extensions,
        };
        let instance = Instance::create(&request).map_err(Error::Instance)?;
        let progress = gpu_progress.map(|wake| {
            Outlet::new(move |update: GpuProgress| match update {
                GpuProgress::Advanced | GpuProgress::Lost => wake.push(()),
            })
        });
        let (device, queue) = create_device(&instance, backend, registered, progress)?;
        let physical = device.physical_device();
        let device_name = physical.name().map_err(Error::PhysicalDevice)?;
        Ok(Self {
            imported: external::Imports::default(),
            retiring_surfaces: Vec::new(),
            queue: Some(queue),
            device,
            device_name,
            transform: backend.transform(),
            presentation_time_dropped: Once::new(),
            clean_shutdown: false,
            waiter_stopping: false,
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

    pub fn queue_mut(&mut self) -> Result<&mut DeviceQueue, Error> {
        self.queue.as_mut().ok_or(Error::QueueRetired)
    }

    pub fn poll_retired(&mut self) {
        if let Some(queue) = &mut self.queue {
            queue.poll_retired();
        }
    }

    #[must_use]
    pub fn is_lost(&self) -> bool {
        self.queue.as_ref().is_none_or(DeviceQueue::is_lost)
    }

    #[must_use]
    pub fn has_finished_a_frame(&self) -> bool {
        self.queue
            .as_ref()
            .is_some_and(DeviceQueue::has_finished_a_frame)
    }

    #[must_use]
    pub fn supports_presentation_time(&self) -> bool {
        has_display_timing(&self.device)
    }

    pub(crate) fn retire_target(&mut self, surface: SurfaceId, target: SurfaceTarget) {
        let weak = target.downgrade_surface();
        drop(target);
        self.poll_retired();
        if !self.is_lost() && weak.upgrade().is_some() {
            if let Some(queue) = &mut self.queue
                && !queue.watch_unwatched_pending()
            {
                log::error!(
                    "cannot watch retiring fences for a detached surface; waiting for later polls"
                );
            }
            self.retiring_surfaces.push(RetiringSurface {
                id: surface,
                surface: weak,
            });
        }
    }

    pub(crate) fn retire_completed(&mut self) -> Vec<SurfaceId> {
        self.poll_retired();
        let mut retired = Vec::new();
        if self.is_lost() {
            for entry in self.retiring_surfaces.drain(..) {
                if entry.surface.upgrade().is_none() {
                    retired.push(entry.id);
                } else {
                    log::error!(
                        "surface {:?} remained referenced after device loss; not reporting it as retired",
                        entry.id
                    );
                }
            }
            return retired;
        }
        self.retiring_surfaces.retain(|entry| {
            if entry.surface.upgrade().is_none() {
                retired.push(entry.id);
                false
            } else {
                true
            }
        });
        retired
    }

    pub(crate) fn retiring_surfaces(&self) -> Vec<SurfaceId> {
        self.retiring_surfaces
            .iter()
            .map(|entry| entry.id)
            .collect()
    }

    pub(crate) fn begin_shutdown(&mut self) {
        if let Err(error) = self.poll_scene_imports()
            && !self.is_lost()
        {
            log::error!(
                "the renderer began shutting down with scene imports it cannot release: {error}"
            );
        }
        self.imported.clear();
        self.poll_retired();
    }

    pub(crate) fn poll_shutdown(
        &mut self,
        backend_done: bool,
        wake: &Arc<dyn Fn() + Send + Sync>,
    ) -> (Vec<SurfaceId>, bool) {
        let mut retired = self.retire_completed();
        if !backend_done {
            return (retired, false);
        }
        if let Some(queue) = &mut self.queue
            && !queue.is_lost()
            && !queue.poll_shutdown_drain()
        {
            retired.extend(self.retire_completed());
            return (retired, false);
        }
        retired.extend(self.retire_completed());
        if let Some(queue) = &mut self.queue {
            if !self.waiter_stopping {
                self.waiter_stopping = true;
                if queue.is_lost() {
                    queue.begin_waiter_stop_lost(Arc::clone(wake));
                } else {
                    queue.begin_waiter_stop(Arc::clone(wake));
                }
            }
            if !queue.poll_waiter_reaped() {
                return (retired, false);
            }
        }
        self.clean_shutdown = true;
        retired.extend(self.retire_completed());
        for entry in self.retiring_surfaces.drain(..) {
            if entry.surface.upgrade().is_none() {
                retired.push(entry.id);
            } else {
                log::error!(
                    "surface {:?} remained referenced at shutdown; not reporting it as retired",
                    entry.id
                );
            }
        }
        (retired, true)
    }

    pub(crate) fn draw_in<T>(
        &mut self,
        target: &mut SurfaceTarget,
        backend: &mut PresentingBackend,
        present: PresentTarget,
        draw: impl FnOnce(&mut PresentingBackend, &mut QueuedTarget<'_>) -> Result<T, DrawError>,
        before_present: impl FnOnce(),
    ) -> Result<DrawnFrame<T>, Error> {
        if !target.belongs_to(&self.device) {
            return Err(Error::ForeignTarget);
        }
        let schedule = wsi::PresentSchedule {
            presentation_time: self.presentation_time(present.time)?,
            tracked_frame: present.tracked_frame,
        };
        let queue = self.queue_mut()?;
        queue.require_live().map_err(Error::DeviceLost)?;
        target.draw(queue, backend, present.size, schedule, draw, before_present)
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
            && !self.is_lost()
        {
            log::error!("the renderer is dropped with scene imports it cannot release: {error}");
        }
        self.imported.clear();
        self.retiring_surfaces.clear();
        if let Some(queue) = self.queue.take() {
            if queue.is_lost() {
                queue.retire_lost();
            } else if self.clean_shutdown {
                drop(queue);
            } else {
                queue.hand_to_waiter();
            }
        }
    }
}

fn has_display_timing(device: &Device) -> bool {
    device.contains(ash::google::display_timing::NAME)
}

fn create_device(
    instance: &Arc<Instance>,
    backend: &impl PresentationBackend,
    registered: &Store,
    progress: Option<Outlet<GpuProgress>>,
) -> Result<(Arc<Device>, DeviceQueue), Error> {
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
    Device::create_with_progress(picked.physical, &request, progress).map_err(Error::Device)
}
