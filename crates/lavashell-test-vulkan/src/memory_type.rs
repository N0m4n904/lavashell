// SPDX-License-Identifier: GPL-3.0-only
use ash::vk;
use lavashell_vulkan::Device;

const HOST_READABLE: vk::MemoryPropertyFlags = vk::MemoryPropertyFlags::from_raw(
    vk::MemoryPropertyFlags::HOST_VISIBLE.as_raw()
        | vk::MemoryPropertyFlags::HOST_COHERENT.as_raw(),
);

#[must_use]
pub fn host_readable_memory_type(device: &Device, allowed: u32) -> Option<u32> {
    memory_type_with(device, allowed, HOST_READABLE)
}

pub(crate) fn device_local_memory_type(device: &Device, allowed: u32) -> Option<u32> {
    memory_type_with(device, allowed, vk::MemoryPropertyFlags::DEVICE_LOCAL)
        .or_else(|| memory_type_with(device, allowed, vk::MemoryPropertyFlags::empty()))
}

fn memory_type_with(device: &Device, allowed: u32, flags: vk::MemoryPropertyFlags) -> Option<u32> {
    let properties = device.physical_device().memory_properties();
    (0_u32..)
        .zip(properties.memory_types_as_slice())
        .find(|(index, memory_type)| {
            let allowed_here = allowed
                .checked_shr(*index)
                .is_some_and(|bits| bits & 1 == 1);
            allowed_here && memory_type.property_flags.contains(flags)
        })
        .map(|(index, _memory_type)| index)
}
