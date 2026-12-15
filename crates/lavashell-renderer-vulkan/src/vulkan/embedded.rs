// SPDX-License-Identifier: GPL-3.0-only

use super::PresentingBackend;
use crate::Error;
use ash::vk;
use lavashell_draw::{CompletedFrame, ExecutionPlan, FrameSlotReadiness, select_backend};
use lavashell_ids::SurfaceKey;
use lavashell_store::Store;
use lavashell_vulkan::{Device, DeviceQueue, HostImage, ImageFormat, OfferedDevice, RenderTarget};
use std::num::NonZeroUsize;
use std::sync::Arc;

pub struct EmbeddedVulkanRenderer {
    backend: Box<PresentingBackend>,
    surface: Option<HostSurface>,
    pub device_name: String,
}

struct HostSurface {
    key: SurfaceKey,
    extent: vk::Extent2D,
    format: ImageFormat,
}

impl EmbeddedVulkanRenderer {
    pub fn new(device: &Arc<Device>, registered: &Store) -> Result<Self, Error> {
        let api_version = device.instance().api_version();
        if api_version < vk::API_VERSION_1_1 {
            return Err(Error::HostApiVersion(api_version));
        }
        let physical = device.physical_device();
        let device_name = physical.name().map_err(Error::PhysicalDevice)?;
        let mut offered = Store::default();
        offered.layer(|layer: &mut OfferedDevice| layer.offer(Arc::clone(device)));
        let selected = select_backend::<PresentingBackend>(registered, &offered)
            .map_err(Error::SelectEmbeddedBackend)?;
        Ok(Self {
            backend: selected.value,
            surface: None,
            device_name,
        })
    }

    pub fn draw(
        &mut self,
        queue: &mut DeviceQueue,
        image: HostImage,
        color_space: vk::ColorSpaceKHR,
        image_count: NonZeroUsize,
        plan: &ExecutionPlan,
    ) -> Result<CompletedFrame, Error> {
        queue.require_live().map_err(Error::DeviceLost)?;
        let key = self.surface_of(&image);
        let slot_readiness =
            match self
                .backend
                .frame_slot_readiness(key.clone(), image_count.get(), queue)
            {
                Ok(readiness) => readiness,
                Err(error) => {
                    queue.poll_retired();
                    return Err(Error::DrawEmbedded(error));
                }
            };
        if slot_readiness == FrameSlotReadiness::Busy {
            queue.wait_until_idle().map_err(Error::WaitFrame)?;
        }
        let mut target = RenderTarget::hosted(key, image, color_space)
            .map_err(Error::EmbeddedTarget)?
            .with_image_count(image_count);
        (self.backend)
            .execute_plan(&mut target.on(queue), plan)
            .map_err(Error::DrawEmbedded)
    }

    pub fn forget_host_images(&mut self) {
        if let Some(surface) = self.surface.take() {
            self.backend.retire(&surface.key);
        }
    }

    fn surface_of(&mut self, image: &HostImage) -> SurfaceKey {
        let (extent, format) = (image.extent(), image.format());
        let changed =
            |surface: &mut HostSurface| surface.extent != extent || surface.format != format;
        if let Some(earlier) = self.surface.take_if(changed) {
            self.backend.retire(&earlier.key);
        }
        let surface = self.surface.get_or_insert_with(|| HostSurface {
            key: SurfaceKey::unique(),
            extent,
            format,
        });
        surface.key.clone()
    }
}

#[cfg(test)]
mod tests;
