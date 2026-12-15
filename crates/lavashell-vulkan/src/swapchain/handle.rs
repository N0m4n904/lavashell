// SPDX-License-Identifier: GPL-3.0-only
use crate::device_queue::retirement::QueueUpdate;
use crate::{Device, DeviceQueue, Surface};
use ash::vk;
use lavashell_ids::UniqueId;
use std::sync::Arc;

pub(crate) struct SwapchainHandle {
    pub(super) id: UniqueId,
    pub(super) raw: vk::SwapchainKHR,
    pub(super) image_count: usize,
    pub(super) functions: ash::khr::swapchain::Device,
    pub(super) maintenance: ash::ext::swapchain_maintenance1::Device,
    pub(super) display_timing: Option<ash::google::display_timing::Device>,
    pub(super) device: Arc<Device>,
    pub(super) surface: Arc<Surface>,
}

impl SwapchainHandle {
    pub(crate) fn device(&self) -> &Arc<Device> {
        &self.device
    }

    pub(crate) fn release_image(&self, queue: &mut DeviceQueue, index: u32) {
        if queue.is_lost() || queue.is_swapchain_retired(&self.id) {
            return;
        }
        let indices = [index];
        let info = vk::ReleaseSwapchainImagesInfoEXT::default()
            .swapchain(self.raw)
            .image_indices(&indices);
        // SAFETY: The swapchain belongs to the live device which enabled VK_EXT_swapchain_maintenance1 as checked in
        // `Swapchain::new`. Every operation on `self.raw` (`vkCreateSwapchainKHR`, `vkAcquireNextImageKHR`,
        // `vkQueuePresentKHR`, `vkReleaseSwapchainImagesEXT`, `vkSetHdrMetadataEXT`) requires `&mut DeviceQueue`,
        // externally synchronizing `self.raw`. The image was acquired from this swapchain, never presented, and its
        // pending acquire or draw semaphore was consumed by a wait submission whose fence signaled before this
        // cleanup callback ran, so no queue operation uses the image. `queue.is_swapchain_retired(&self.id)` applies
        // pending queue updates and prevents releasing images on a swapchain that has been replaced or dropped.
        // ash 0.38 offers vkReleaseSwapchainImagesEXT only as an unsafe function.
        let result = unsafe { self.maintenance.release_swapchain_images(&info) };
        if let Err(error) = queue.observe_result(result)
            && !matches!(
                error,
                vk::Result::ERROR_DEVICE_LOST
                    | vk::Result::ERROR_OUT_OF_DATE_KHR
                    | vk::Result::ERROR_SURFACE_LOST_KHR
            )
        {
            log::warn!("cannot release an abandoned swapchain image: {error}");
        }
    }
}

impl Drop for SwapchainHandle {
    fn drop(&mut self) {
        // SAFETY: Every holder of this value finished its use before it dropped. `Swapchain::drop` retired every
        // acquisition, drawing and presentation fence along with an `Arc` of this handle, and every unpresented
        // `AcquiredImage` retired its work along with an `Arc` of this handle. So the presentation engine and the
        // queue no longer use the images or the semaphores (or the device is lost). The surface and the device
        // outlive the swapchain, because this value contains an `Arc` of each. ash 0.38 offers vkDestroySwapchainKHR
        // only as an unsafe function.
        unsafe { self.functions.destroy_swapchain(self.raw, None) };
        self.device
            .send_update(QueueUpdate::ForgetSwapchain(self.id.clone()));
    }
}
