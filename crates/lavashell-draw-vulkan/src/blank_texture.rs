// SPDX-License-Identifier: GPL-3.0-only
use crate::error::{BackendStep, VulkanDrawError};
use crate::sampled_state::SAMPLED;
use crate::surface_state::{TRANSPARENT, created};
use ash::vk;
use lavashell_vulkan::{
    ColorFormat, Device, DeviceQueue, ImageDescription, ImageView, Recording, ResidentImage,
};
use std::sync::Arc;

pub(crate) struct BlankTexture {
    resident: ResidentImage,
    view: Arc<ImageView>,
}

impl BlankTexture {
    pub(crate) fn new(device: &Arc<Device>) -> Result<Self, VulkanDrawError> {
        let description = ImageDescription {
            format: ColorFormat::R8G8B8A8Unorm.format(),
            extent: vk::Extent2D {
                width: 1,
                height: 1,
            },
            usage: vk::ImageUsageFlags::SAMPLED | vk::ImageUsageFlags::TRANSFER_DST,
        };
        let resident = created(ResidentImage::cleared(
            device,
            &description,
            SAMPLED.layout,
            TRANSPARENT,
        ))?;
        let view = created(ImageView::new(resident.image()))?;
        Ok(Self { resident, view })
    }

    pub(crate) const fn view(&self) -> &Arc<ImageView> {
        &self.view
    }

    pub(crate) fn track(
        &self,
        recording: &mut Recording,
        queue: &DeviceQueue,
    ) -> Result<(), VulkanDrawError> {
        (recording.track_resident(queue, &self.resident))
            .and_then(|()| recording.transition(self.resident.image(), SAMPLED))
            .map_err(VulkanDrawError::at(BackendStep::RecordFrame))
    }
}
