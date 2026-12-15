// SPDX-License-Identifier: GPL-3.0-only
use super::{Device, DeviceRequest};
use crate::sync::Fence;
use crate::{
    DeviceFeature, DeviceQueue, Error, ExtensionSet, Features, Instance, InstanceRequest,
    Submission, Surface, Swapchain,
};
use ash::vk;
use lavashell_enum_values::FlagSet;
use lavashell_test_ash::SoleDeviceError;
use std::sync::Arc;

#[derive(Debug, thiserror::Error)]
enum DeviceTestError {
    #[error(transparent)]
    Vulkan(#[from] Error),
    #[error(transparent)]
    SoleDevice(#[from] SoleDeviceError),
}

fn open_device() -> Result<(Arc<Device>, DeviceQueue), DeviceTestError> {
    let instance = Instance::create(&InstanceRequest {
        api_version: vk::API_VERSION_1_2,
        extensions: &[],
    })?;
    let (physical, queue_family) = crate::tests::sole_graphics_device(&instance)?;
    Ok(Device::create(
        physical,
        &DeviceRequest {
            queue_family,
            extensions: &[],
            features: Features::default(),
        },
    )?)
}

fn require_send_sync<T: Send + Sync>() {}
fn require_send<T: Send>() {}

#[test]
fn device_is_send_and_sync_and_queue_is_send() {
    require_send_sync::<Device>();
    require_send::<DeviceQueue>();
}

#[test]
fn observe_result_marks_the_queue_lost_only_on_device_lost() -> Result<(), DeviceTestError> {
    let (_device, mut queue) = open_device()?;
    assert!(!queue.is_lost());
    assert_eq!(queue.observe_result(Ok(())), Ok(()));
    assert!(!queue.is_lost());
    assert_eq!(
        queue.observe_result(Err::<(), vk::Result>(vk::Result::ERROR_OUT_OF_HOST_MEMORY)),
        Err(vk::Result::ERROR_OUT_OF_HOST_MEMORY)
    );
    assert!(!queue.is_lost());
    assert_eq!(
        queue.observe_result(Err::<(), vk::Result>(vk::Result::ERROR_DEVICE_LOST)),
        Err(vk::Result::ERROR_DEVICE_LOST)
    );
    assert!(queue.is_lost());
    assert_eq!(queue.observe_result(Ok(())), Ok(()));
    assert!(queue.is_lost());
    Ok(())
}

#[test]
fn note_status_marks_the_queue_lost_only_on_device_lost() -> Result<(), DeviceTestError> {
    let (_device, mut queue) = open_device()?;
    queue.note_status(vk::Result::SUCCESS);
    queue.note_status(vk::Result::ERROR_OUT_OF_DATE_KHR);
    assert!(!queue.is_lost());
    queue.note_status(vk::Result::ERROR_DEVICE_LOST);
    assert!(queue.is_lost());
    queue.note_status(vk::Result::SUCCESS);
    assert!(queue.is_lost());
    Ok(())
}

#[test]
fn wait_until_idle_returns_device_lost_without_waiting_once_the_queue_is_lost()
-> Result<(), DeviceTestError> {
    let (_device, mut queue) = open_device()?;
    assert_eq!(
        queue.observe_result(Err::<(), vk::Result>(vk::Result::ERROR_DEVICE_LOST)),
        Err(vk::Result::ERROR_DEVICE_LOST)
    );
    assert!(matches!(
        queue.wait_until_idle(),
        Err(Error::WaitIdle(vk::Result::ERROR_DEVICE_LOST))
    ));
    Ok(())
}

#[test]
fn waiting_or_dropping_an_unsignaled_fence_returns_immediately_once_the_queue_is_lost()
-> Result<(), DeviceTestError> {
    let (device, mut queue) = open_device()?;
    let fence = Fence::new(&device)?;
    let submission = Submission::new(Fence::new(&device)?);
    assert_eq!(
        queue.observe_result(Err::<(), vk::Result>(vk::Result::ERROR_DEVICE_LOST)),
        Err(vk::Result::ERROR_DEVICE_LOST)
    );
    assert!(matches!(
        queue.wait_fence(&fence),
        Err(Error::WaitFence(vk::Result::ERROR_DEVICE_LOST))
    ));
    assert!(matches!(
        queue.wait_for_submission(&submission),
        Err(Error::WaitFence(vk::Result::ERROR_DEVICE_LOST))
    ));
    drop(submission);
    drop(fence);
    queue.poll_retired();
    Ok(())
}

#[test]
fn create_sibling_opens_an_isolated_logical_device_and_queue() -> Result<(), DeviceTestError> {
    let (device, mut queue) = open_device()?;
    let (sibling, mut sibling_queue) = device.create_sibling(None)?;
    assert!(!Arc::ptr_eq(&device, &sibling));
    assert_eq!(device.queue_family(), sibling.queue_family());
    let first = queue.signal()?;
    let second = sibling_queue.signal()?;
    queue.wait_for_submission(&first)?;
    sibling_queue.wait_for_submission(&second)?;
    drop((first, second));
    sibling_queue.retire_device();
    queue.retire_device();
    Ok(())
}

#[test]
fn create_sibling_filters_out_wsi_and_swapchain_dependent_extensions() -> Result<(), DeviceTestError>
{
    const NO_EXTENSIONS: &[&std::ffi::CStr] = &[];
    let instance_extensions = Surface::instance_extensions(ash::ext::headless_surface::NAME);
    let instance = Instance::create(&InstanceRequest {
        api_version: vk::API_VERSION_1_2,
        extensions: &instance_extensions,
    })?;
    let (physical, queue_family) = crate::tests::sole_graphics_device(&instance)?;
    let offered_extensions = physical.extensions()?;
    let mut enabled_extensions = Swapchain::device_extensions().to_vec();
    for optional in [
        ash::khr::swapchain_mutable_format::NAME,
        ash::ext::hdr_metadata::NAME,
        ash::google::display_timing::NAME,
    ] {
        if offered_extensions.contains(optional) && !enabled_extensions.contains(&optional) {
            enabled_extensions.push(optional);
        }
    }
    let offered_features = physical.features();
    let non_wsi_features = Features::new([
        DeviceFeature::DualSourceBlending,
        DeviceFeature::RobustBufferAccess,
        DeviceFeature::SamplerYcbcrConversion,
    ])
    .intersection(offered_features);
    let features = non_wsi_features.union(Features::new([DeviceFeature::SwapchainMaintenance]));
    let (device, queue) = Device::create(
        physical,
        &DeviceRequest {
            queue_family,
            extensions: &enabled_extensions,
            features,
        },
    )?;
    assert_ne!(device.extensions(), NO_EXTENSIONS);
    assert!(
        device
            .features()
            .contains(DeviceFeature::SwapchainMaintenance)
    );

    let (sibling, sibling_queue) = device.create_sibling(None)?;
    assert_eq!(sibling.extensions(), NO_EXTENSIONS);
    assert!(
        !sibling
            .features()
            .contains(DeviceFeature::SwapchainMaintenance)
    );
    assert_eq!(sibling.features(), non_wsi_features);
    sibling_queue.retire_device();
    queue.retire_device();
    Ok(())
}
