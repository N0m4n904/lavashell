// SPDX-License-Identifier: GPL-3.0-only
use super::Swapchain;
use crate::{DeviceQueue, Error};
use ash::vk;
use std::time::Duration;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PresentTiming {
    pub present_id: u32,
    pub desired_present_time: Option<Duration>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PastPresentationTiming {
    pub present_id: u32,
    pub actual_present_time: Duration,
}

impl Swapchain {
    #[must_use]
    pub fn supports_display_timing(&self) -> bool {
        self.owner.display_timing.is_some()
    }

    pub fn refresh_cycle_duration(
        &mut self,
        queue: &mut DeviceQueue,
    ) -> Result<Option<Duration>, Error> {
        self.owner.device.require_same_device(queue.device())?;
        let Some(display_timing) = &self.owner.display_timing else {
            return Ok(None);
        };
        // SAFETY: The swapchain is live, borrowed exclusively via `&mut self` (satisfying Vulkan external
        // synchronization on `swapchain`), and its device has VK_GOOGLE_display_timing enabled, as checked when
        // creating `display_timing`. ash 0.38 offers vkGetRefreshCycleDurationGOOGLE only as an unsafe function.
        let properties = unsafe { display_timing.get_refresh_cycle_duration(self.owner.raw) };
        let properties = queue
            .observe_result(properties)
            .map_err(Error::RefreshCycleDuration)?;
        Ok((properties.refresh_duration != 0)
            .then(|| Duration::from_nanos(properties.refresh_duration)))
    }

    pub fn take_past_presentation_timings(
        &mut self,
        queue: &mut DeviceQueue,
    ) -> Result<Vec<PastPresentationTiming>, Error> {
        self.owner.device.require_same_device(queue.device())?;
        let Some(display_timing) = &self.owner.display_timing else {
            return Ok(Vec::new());
        };
        let get_past = display_timing.fp().get_past_presentation_timing_google;
        let device = display_timing.device();
        let swapchain = self.owner.raw;
        let mut collected = Vec::new();
        let mut buffer = Vec::new();
        loop {
            let mut count = 0_u32;
            // SAFETY: The swapchain is live, borrowed exclusively via `&mut self` (satisfying Vulkan external
            // synchronization on `swapchain`), and its device has VK_GOOGLE_display_timing enabled, as checked when
            // creating `display_timing`. Passing a null array queries the count of available records; ash 0.38's
            // wrapper overwrites partial results on VK_INCOMPLETE, so the raw function pointer is called directly.
            let status =
                unsafe { get_past(device, swapchain, &raw mut count, std::ptr::null_mut()) };
            queue.note_status(status);
            match status {
                vk::Result::SUCCESS => {}
                vk::Result::ERROR_OUT_OF_DATE_KHR => return Ok(collected),
                error => return Err(Error::PastPresentationTimings(error)),
            }
            let Ok(expected) = usize::try_from(count) else {
                return Err(Error::PastPresentationTimings(vk::Result::ERROR_UNKNOWN));
            };
            if expected == 0 {
                return Ok(collected);
            }
            buffer.resize(expected, vk::PastPresentationTimingGOOGLE::default());
            let mut written = count;
            // SAFETY: The swapchain is live, borrowed exclusively via `&mut self`, and its device has
            // VK_GOOGLE_display_timing enabled. `buffer` holds `written` initialized elements, so the driver writes
            // at most `written` entries and updates `written` with the count written.
            let status =
                unsafe { get_past(device, swapchain, &raw mut written, buffer.as_mut_ptr()) };
            queue.note_status(status);
            match status {
                vk::Result::SUCCESS | vk::Result::INCOMPLETE => {
                    let written = usize::try_from(written)
                        .unwrap_or(buffer.len())
                        .min(buffer.len());
                    collected.extend(buffer.drain(..written).map(|timing| {
                        PastPresentationTiming {
                            present_id: timing.present_id,
                            actual_present_time: Duration::from_nanos(timing.actual_present_time),
                        }
                    }));
                    if status == vk::Result::SUCCESS {
                        return Ok(collected);
                    }
                }
                vk::Result::ERROR_OUT_OF_DATE_KHR => return Ok(collected),
                error => return Err(Error::PastPresentationTimings(error)),
            }
        }
    }
}
