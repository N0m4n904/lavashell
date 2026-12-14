// SPDX-License-Identifier: GPL-3.0-only
use crate::debug_messenger::DebugMessenger;
use crate::test_device::{TestDeviceError, open_test_device};
use ash::vk;
use lavashell_actor::lock_ignoring_poison;
use lavashell_vulkan::{Device, DeviceQueue, Features, HostDevice, HostInstance, KeepAlive};
use std::sync::{Arc, Mutex};

static REPORTED_GRANULARITIES: Mutex<Vec<ReportedGranularity>> = Mutex::new(Vec::new());

struct ReportedGranularity {
    device: vk::Device,
    report: vk::PFN_vkGetRenderAreaGranularity,
}

struct RegisteredDevice {
    device: vk::Device,
    _owned: Arc<Device>,
}

pub fn open_test_device_reporting_render_area_tiles<const WIDTH: u32, const HEIGHT: u32>(
    features: Features,
) -> Result<(Arc<Device>, DeviceQueue, DebugMessenger), TestDeviceError> {
    let (owned, owned_queue, messenger) = open_test_device(features)?;
    let tables = owned.ash();
    lock_ignoring_poison(&REPORTED_GRANULARITIES).push(ReportedGranularity {
        device: tables.handle(),
        report: tables.fp_v1_0().get_render_area_granularity,
    });
    let instance = owned.instance();
    let device = ash::Device::from_parts_1_3(
        tables.handle(),
        ash::DeviceFnV1_0 {
            get_render_area_granularity: report_render_area_tiles::<WIDTH, HEIGHT>,
            ..tables.fp_v1_0().clone()
        },
        tables.fp_v1_1().clone(),
        tables.fp_v1_2().clone(),
        tables.fp_v1_3().clone(),
    );
    let queue_family = owned.queue_family();
    // SAFETY: ash 0.38 offers vkGetDeviceQueue only as an unsafe function. `Device::create` created the device with
    // one queue of this family, which is index 0.
    let queue = unsafe { device.get_device_queue(queue_family, 0) };
    let host = HostDevice {
        instance: HostInstance {
            entry: instance.entry().clone(),
            handle: instance.ash().clone(),
            api_version: instance.api_version(),
            extensions: instance.extensions().to_vec(),
        },
        device,
        physical: owned.physical_device().handle(),
        queue,
        queue_family,
        extensions: owned.extensions().to_vec(),
        features: owned.features(),
        keep_alive: registered(owned),
    };
    owned_queue.retire_device();
    // SAFETY: The handles come from the owned device and its instance, which `keep_alive` holds until the borrowed
    // device drops, so they stay valid as long as it exists. They describe that device with the extensions and
    // features it was created with. `owned_queue` is retired right above and never used again, so every use of the
    // queue goes through the returned `DeviceQueue`, which serializes it.
    let (borrowed, borrowed_queue) = unsafe { Device::borrow(host) };
    Ok((borrowed, borrowed_queue, messenger))
}

fn registered(owned: Arc<Device>) -> KeepAlive {
    Arc::new(RegisteredDevice {
        device: owned.ash().handle(),
        _owned: owned,
    })
}

impl Drop for RegisteredDevice {
    fn drop(&mut self) {
        lock_ignoring_poison(&REPORTED_GRANULARITIES)
            .retain(|registered| registered.device != self.device);
    }
}

fn reported_granularity_of(device: vk::Device) -> Option<vk::PFN_vkGetRenderAreaGranularity> {
    (lock_ignoring_poison(&REPORTED_GRANULARITIES).iter())
        .find(|registered| registered.device == device)
        .map(|registered| registered.report)
}

unsafe extern "system" fn report_render_area_tiles<const WIDTH: u32, const HEIGHT: u32>(
    device: vk::Device,
    render_pass: vk::RenderPass,
    granularity: *mut vk::Extent2D,
) {
    // SAFETY: Vulkan passes a pointer to an extent that the caller owns through the call.
    let Some(granularity) = (unsafe { granularity.as_mut() }) else {
        return;
    };
    *granularity = match reported_granularity_of(device) {
        Some(reported) => {
            // SAFETY: `open_test_device_reporting_render_area_tiles` registered `reported` as the
            // vkGetRenderAreaGranularity that the loader returned for this device handle, and `RegisteredDevice`
            // removes the entry before the device drops, so the handle names that live device, whose instance keeps
            // the library of `reported` loaded. Vulkan calls this function with the arguments of that one.
            unsafe { reported(device, render_pass, granularity) };
            vk::Extent2D {
                width: common_multiple(granularity.width, WIDTH),
                height: common_multiple(granularity.height, HEIGHT),
            }
        }
        None => vk::Extent2D::default(),
    };
}

fn common_multiple(reported: u32, tile: u32) -> u32 {
    let (mut divisor, mut rest) = (reported, tile);
    while rest != 0 {
        (divisor, rest) = (rest, divisor % rest);
    }
    (reported.checked_div(divisor))
        .and_then(|factor| factor.checked_mul(tile))
        .unwrap_or_default()
}

#[cfg(test)]
mod tests;
