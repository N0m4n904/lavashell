// SPDX-License-Identifier: GPL-3.0-only
use super::Error;
use ash::vk;
use lavashell_error_chain::next_step::NamesNextStep;

#[test]
fn a_failed_vulkan_call_takes_its_next_step_from_the_result_whatever_the_call() {
    for result in [
        vk::Result::ERROR_OUT_OF_HOST_MEMORY,
        vk::Result::ERROR_OUT_OF_DEVICE_MEMORY,
        vk::Result::ERROR_DEVICE_LOST,
        vk::Result::ERROR_SURFACE_LOST_KHR,
    ] {
        assert_eq!(
            Error::Submit(result).next_step(),
            Error::Present(result).next_step(),
            "{result:?}"
        );
    }
    assert_ne!(
        Error::Submit(vk::Result::ERROR_OUT_OF_HOST_MEMORY).next_step(),
        Error::Submit(vk::Result::ERROR_OUT_OF_DEVICE_MEMORY).next_step()
    );
}

#[test]
fn is_device_lost_matches_only_vulkan_errors_caused_by_device_loss() {
    assert!(Error::DeviceLost.is_device_lost());
    assert_eq!(
        Error::DeviceLost.next_step(),
        Error::Submit(vk::Result::ERROR_DEVICE_LOST).next_step()
    );
    assert!(Error::WaitIdle(vk::Result::ERROR_DEVICE_LOST).is_device_lost());
    assert!(Error::WaitFence(vk::Result::ERROR_DEVICE_LOST).is_device_lost());
    assert!(Error::Submit(vk::Result::ERROR_DEVICE_LOST).is_device_lost());
    assert!(!Error::WaitIdle(vk::Result::ERROR_OUT_OF_HOST_MEMORY).is_device_lost());
    assert!(!Error::ForeignObject.is_device_lost());
}
