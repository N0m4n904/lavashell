// SPDX-License-Identifier: GPL-3.0-only
use crate::debug_messenger::{DebugMessenger, DebugMessengerError};
use ash::vk;
use lavashell_test_ash::SoleDeviceError;
use lavashell_vulkan::{
    Device, DeviceQueue, DeviceRequest, Error, Features, Instance, InstanceRequest, PhysicalDevice,
};
use std::sync::Arc;

#[derive(Debug, thiserror::Error)]
pub enum TestDeviceError {
    #[error(transparent)]
    Vulkan(#[from] Error),
    #[error(transparent)]
    Messenger(#[from] DebugMessengerError),
    #[error(transparent)]
    SoleDevice(#[from] SoleDeviceError),
    #[error("the sole graphics device is not among the physical devices of its instance")]
    UnlistedDevice,
}

pub fn sole_graphics_device(
    instance: &Arc<Instance>,
) -> Result<(PhysicalDevice<'_>, u32), TestDeviceError> {
    // SAFETY: The instance is live as long as its `Arc`.
    let (handle, family) = unsafe { lavashell_test_ash::sole_graphics_device(instance.ash()) }?;
    let physical = (instance.physical_devices()?.into_iter())
        .find(|physical| physical.handle() == handle)
        .ok_or(TestDeviceError::UnlistedDevice)?;
    Ok((physical, family))
}

pub fn open_test_device(
    features: Features,
) -> Result<(Arc<Device>, DeviceQueue, DebugMessenger), TestDeviceError> {
    let instance = Instance::create(&InstanceRequest {
        api_version: vk::API_VERSION_1_2,
        extensions: &[ash::ext::debug_utils::NAME],
    })?;
    let messenger = DebugMessenger::new(&instance)?;
    let (physical, queue_family) = sole_graphics_device(&instance)?;
    let (device, queue) = Device::create(
        physical,
        &DeviceRequest {
            queue_family,
            extensions: &[
                ash::khr::external_memory_fd::NAME,
                ash::khr::external_semaphore_fd::NAME,
                ash::ext::queue_family_foreign::NAME,
            ],
            features,
        },
    )?;
    Ok((device, queue, messenger))
}
