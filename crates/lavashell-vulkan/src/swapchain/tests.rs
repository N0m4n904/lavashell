// SPDX-License-Identifier: GPL-3.0-only
use super::{Fit, FrameInFlight, FrameSemaphores, PresentOutcome, Presented, classify_present};
use crate::sync::Fence;
use crate::{Commands, Device, DeviceRequest, Error, Features, Instance, InstanceRequest, Status};
use ash::vk;
use lavashell_test_ash::{DebugMessenger, SoleDeviceError};
use std::sync::Arc;

#[derive(Debug, thiserror::Error)]
enum FrameTestError {
    #[error(transparent)]
    Vulkan(#[from] Error),
    #[error(transparent)]
    SoleDevice(#[from] SoleDeviceError),
    #[error("the Vulkan driver cannot create a debug messenger")]
    CreateMessenger(#[source] vk::Result),
}

struct ReportedErrors {
    messenger: DebugMessenger,
    _instance: Arc<Instance>,
}

impl Drop for ReportedErrors {
    fn drop(&mut self) {
        let errors = self.messenger.errors();
        assert!(
            errors.is_empty() || std::thread::panicking(),
            "Vulkan reported errors: {errors:?}"
        );
    }
}

struct ValidatedTestDevice {
    device: Arc<Device>,
    _errors: ReportedErrors,
}

fn open_device() -> Result<ValidatedTestDevice, FrameTestError> {
    let instance = Instance::create(&InstanceRequest {
        api_version: vk::API_VERSION_1_2,
        extensions: &[ash::ext::debug_utils::NAME],
    })?;
    // SAFETY: The instance enabled `VK_EXT_debug_utils` above, and `_instance` outlives `messenger` in
    // `ReportedErrors`.
    let messenger = unsafe { DebugMessenger::new(instance.entry(), instance.ash()) }
        .map_err(FrameTestError::CreateMessenger)?;
    let (physical, queue_family) = crate::tests::sole_graphics_device(&instance)?;
    let device = Device::create(
        physical,
        &DeviceRequest {
            queue_family,
            extensions: &[],
            features: Features::default(),
        },
    )?;
    Ok(ValidatedTestDevice {
        device,
        _errors: ReportedErrors {
            messenger,
            _instance: instance,
        },
    })
}

#[test]
fn queued_present_results_retain_their_present_fence() {
    assert!(matches!(
        classify_present(Ok(false)),
        PresentOutcome::Queued(Ok(Presented::Shown(Fit::Optimal)))
    ));
    assert!(matches!(
        classify_present(Ok(true)),
        PresentOutcome::Queued(Ok(Presented::Shown(Fit::Suboptimal)))
    ));
    assert!(matches!(
        classify_present(Err(vk::Result::ERROR_OUT_OF_DATE_KHR)),
        PresentOutcome::Queued(Ok(Presented::OutOfDate))
    ));
    for error in [
        vk::Result::ERROR_SURFACE_LOST_KHR,
        vk::Result::ERROR_FULL_SCREEN_EXCLUSIVE_MODE_LOST_EXT,
    ] {
        assert!(matches!(
            classify_present(Err(error)),
            PresentOutcome::Queued(Err(Error::Present(reported))) if reported == error
        ));
    }
}

#[test]
fn non_queued_present_errors_release_their_present_fence() {
    for error in [
        vk::Result::ERROR_OUT_OF_HOST_MEMORY,
        vk::Result::ERROR_OUT_OF_DEVICE_MEMORY,
        vk::Result::ERROR_DEVICE_LOST,
    ] {
        assert!(
            matches!(
                classify_present(Err(error)),
                PresentOutcome::NotQueued(Error::Present(reported)) if reported == error
            ),
            "{error:?} should not retain a present fence",
        );
    }
}

#[test]
fn completed_drawing_is_released_while_its_present_fence_is_still_pending()
-> Result<(), FrameTestError> {
    let validated = open_device()?;
    let device = &validated.device;
    let drawing = Commands::new(device)?.record()?.finish()?.submit()?;
    let completion = Arc::new(device.signal()?);
    completion.wait()?;
    let mut frame = FrameInFlight {
        completion: Some(completion),
        presented: Fence::new(device)?,
        semaphores: FrameSemaphores::new(device)?,
        drawing: Some(drawing),
    };

    assert_eq!(frame.release_completed_drawing()?, Status::Complete);
    assert!(frame.completion.is_none());
    assert!(frame.drawing.is_none());
    assert_eq!(frame.status()?, Status::Pending);
    Ok(())
}
