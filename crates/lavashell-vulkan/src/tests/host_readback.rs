// SPDX-License-Identifier: GPL-3.0-only
use super::*;
use crate::memory_type::{MemoryNeeds, find_memory_type};
use std::num::NonZeroU64;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum HostReadbackStep {
    CreateBuffer,
    AllocateMemory,
    BindMemory,
    MapMemory,
}

const HOST_READABLE: vk::MemoryPropertyFlags = vk::MemoryPropertyFlags::from_raw(
    vk::MemoryPropertyFlags::HOST_VISIBLE.as_raw()
        | vk::MemoryPropertyFlags::HOST_COHERENT.as_raw(),
);

const COLOR_LAYER: vk::ImageSubresourceLayers = vk::ImageSubresourceLayers {
    aspect_mask: vk::ImageAspectFlags::COLOR,
    mip_level: 0,
    base_array_layer: 0,
    layer_count: 1,
};

pub(super) struct HostReadback {
    device: Arc<Device>,
    buffer: vk::Buffer,
    memory: vk::DeviceMemory,
    size: NonZeroU64,
}

fn failed_at(step: HostReadbackStep) -> impl FnOnce(vk::Result) -> TestError {
    move |source| TestError::HostReadback { step, source }
}

impl HostReadback {
    pub(super) fn new(device: &Arc<Device>, size: u64) -> Result<Self, TestError> {
        let size = NonZeroU64::try_from(size).map_err(TestError::BufferSize)?;
        let ash = device.ash();
        let info = vk::BufferCreateInfo::default()
            .size(size.get())
            .usage(vk::BufferUsageFlags::TRANSFER_DST)
            .sharing_mode(vk::SharingMode::EXCLUSIVE);
        // SAFETY: ash 0.38 offers vkCreateBuffer only as an unsafe function. The create info describes an exclusive
        // buffer of a size above zero with one valid usage, and the device is alive while `device` exists.
        let buffer = unsafe { ash.create_buffer(&info, None) }
            .map_err(failed_at(HostReadbackStep::CreateBuffer))?;
        // SAFETY: ash 0.38 offers vkGetBufferMemoryRequirements only as an unsafe function. The buffer was created
        // on this device just above.
        let requirements = unsafe { ash.get_buffer_memory_requirements(buffer) };
        let needs = MemoryNeeds {
            required: HOST_READABLE,
            preferred: vk::MemoryPropertyFlags::empty(),
        };
        let allocated = find_memory_type(device, requirements.memory_type_bits, needs)
            .ok_or(TestError::NoHostReadableMemory)
            .and_then(|memory_type| {
                let allocation = vk::MemoryAllocateInfo::default()
                    .allocation_size(requirements.size)
                    .memory_type_index(memory_type);
                // SAFETY: ash 0.38 offers vkAllocateMemory only as an unsafe function. The allocation asks for the
                // size the buffer requires from a memory type of this device that the buffer allows.
                unsafe { ash.allocate_memory(&allocation, None) }
                    .map_err(failed_at(HostReadbackStep::AllocateMemory))
            });
        let memory = match allocated {
            Ok(memory) => memory,
            Err(failure) => {
                // SAFETY: ash 0.38 offers vkDestroyBuffer only as an unsafe function. The buffer was created on this
                // device just above, has no memory bound and was never used by a command.
                unsafe { ash.destroy_buffer(buffer, None) };
                return Err(failure);
            }
        };
        let readback = Self {
            device: Arc::clone(device),
            buffer,
            memory,
            size,
        };
        // SAFETY: ash 0.38 offers vkBindBufferMemory only as an unsafe function. The memory was allocated just above
        // with the size and a memory type the requirements of the buffer allow, and the buffer has no memory bound.
        unsafe { ash.bind_buffer_memory(buffer, memory, 0) }
            .map_err(failed_at(HostReadbackStep::BindMemory))?;
        Ok(readback)
    }

    pub(super) fn record_image(
        &self,
        recording: &mut Recording,
        image: &Arc<Image>,
        region: CopyRegion,
    ) -> Result<(), TestError> {
        let source = ImageState::new(vk::ImageLayout::TRANSFER_SRC_OPTIMAL, QueueFamily::Device);
        recording.transition(image, source)?;
        let copy = vk::BufferImageCopy::default()
            .image_subresource(COLOR_LAYER)
            .image_offset(vk::Offset3D {
                x: i32::try_from(region.x).map_err(TestError::Offset)?,
                y: i32::try_from(region.y).map_err(TestError::Offset)?,
                z: 0,
            })
            .image_extent(vk::Extent3D {
                width: region.extent.width.get(),
                height: region.extent.height.get(),
                depth: 1,
            });
        // SAFETY: ash 0.38 offers vkCmdCopyImageToBuffer only as an unsafe function. A recording is outside a render
        // pass between its calls. The image and the readback buffer belong to the device of the recording, the
        // transition above brought the image to the transfer source layout after every earlier write of the
        // recording, and each test copies a region inside the image whose texels fit in the readback buffer. The test
        // keeps the image and the readback buffer until the submission completes.
        unsafe {
            recording.device().ash().cmd_copy_image_to_buffer(
                recording.buffer(),
                image.handle(),
                source.layout,
                self.buffer,
                &[copy],
            );
        }
        self.record_host_barrier(recording);
        Ok(())
    }

    pub(super) fn record_buffer(&self, recording: &mut Recording, buffer: &Arc<Buffer>) {
        let earlier_writes = vk::BufferMemoryBarrier::default()
            .src_access_mask(vk::AccessFlags::MEMORY_WRITE)
            .dst_access_mask(vk::AccessFlags::TRANSFER_READ)
            .src_queue_family_index(vk::QUEUE_FAMILY_IGNORED)
            .dst_queue_family_index(vk::QUEUE_FAMILY_IGNORED)
            .buffer(buffer.handle())
            .size(vk::WHOLE_SIZE);
        let commands = recording.buffer();
        let ash = recording.device().ash();
        // SAFETY: ash 0.38 offers vkCmdPipelineBarrier only as an unsafe function. A recording is outside a render
        // pass between its calls, and the buffer belongs to the device of the recording. The barrier orders every
        // earlier write to the buffer before the copy below.
        unsafe {
            ash.cmd_pipeline_barrier(
                commands,
                vk::PipelineStageFlags::ALL_COMMANDS,
                vk::PipelineStageFlags::TRANSFER,
                vk::DependencyFlags::empty(),
                &[],
                &[earlier_writes],
                &[],
            );
        }
        let region = vk::BufferCopy::default().size(self.size.get());
        // SAFETY: ash 0.38 offers vkCmdCopyBuffer only as an unsafe function. A recording is outside a render pass
        // between its calls. Both buffers belong to the device of the recording, each test reads a buffer with the
        // transfer source use that holds at least the size of the readback buffer, and the test keeps both buffers
        // until the submission completes.
        unsafe { ash.cmd_copy_buffer(commands, buffer.handle(), self.buffer, &[region]) };
        self.record_host_barrier(recording);
    }

    fn record_host_barrier(&self, recording: &Recording) {
        let to_host = vk::BufferMemoryBarrier::default()
            .src_access_mask(vk::AccessFlags::TRANSFER_WRITE)
            .dst_access_mask(vk::AccessFlags::HOST_READ)
            .src_queue_family_index(vk::QUEUE_FAMILY_IGNORED)
            .dst_queue_family_index(vk::QUEUE_FAMILY_IGNORED)
            .buffer(self.buffer)
            .size(vk::WHOLE_SIZE);
        // SAFETY: ash 0.38 offers vkCmdPipelineBarrier only as an unsafe function. A recording is outside a render
        // pass between its calls, and the readback buffer belongs to the device of the recording. The barrier makes
        // the copy into the readback buffer visible to reads of the host.
        unsafe {
            recording.device().ash().cmd_pipeline_barrier(
                recording.buffer(),
                vk::PipelineStageFlags::TRANSFER,
                vk::PipelineStageFlags::HOST,
                vk::DependencyFlags::empty(),
                &[],
                &[to_host],
                &[],
            );
        }
    }

    pub(super) fn read(&self) -> Result<Vec<u8>, TestError> {
        let length = usize::try_from(self.size.get()).map_err(TestError::BufferSize)?;
        let ash = self.device.ash();
        // SAFETY: ash 0.38 offers vkMapMemory only as an unsafe function. The memory is host visible, holds at least
        // `size` bytes, and is not mapped.
        let mapped =
            unsafe { ash.map_memory(self.memory, 0, self.size.get(), vk::MemoryMapFlags::empty()) }
                .map_err(failed_at(HostReadbackStep::MapMemory))?;
        let mut bytes = vec![0; length];
        // SAFETY: Mapped memory is reachable only through a raw pointer. The mapping covers `length` bytes from
        // `mapped` on and stays valid until the unmap below. Each test reads after the submission that copied into the
        // buffer completed, and its barrier made the copy visible to host reads of coherent memory. The destination is
        // a new vector of `length` bytes outside the mapping.
        unsafe { std::ptr::copy_nonoverlapping(mapped.cast::<u8>(), bytes.as_mut_ptr(), length) };
        // SAFETY: ash 0.38 offers vkUnmapMemory only as an unsafe function. The memory was mapped just above, and no
        // reference into the mapping outlives the copy.
        unsafe { ash.unmap_memory(self.memory) };
        Ok(bytes)
    }
}

pub(super) fn read_buffer(
    device: &Arc<Device>,
    queue: &mut DeviceQueue,
    buffer: &Arc<Buffer>,
    size: u64,
) -> Result<Vec<u8>, TestError> {
    let readback = HostReadback::new(device, size)?;
    let mut recording = Commands::new(device)?.record()?;
    readback.record_buffer(&mut recording, buffer);
    let submitted = recording.finish()?.submit(queue)?;
    let _idle_commands: Commands = queue.wait_for(submitted)?;
    readback.read()
}

impl Drop for HostReadback {
    fn drop(&mut self) {
        let ash = self.device.ash();
        // SAFETY: ash 0.38 offers vkDestroyBuffer only as an unsafe function. The buffer belongs to this device, and
        // each test drops it after the submission that copied into it completed or the device was lost.
        unsafe { ash.destroy_buffer(self.buffer, None) };
        // SAFETY: ash 0.38 offers vkFreeMemory only as an unsafe function. The memory belongs to this device, is not
        // mapped, and the buffer bound to it was destroyed just above.
        unsafe { ash.free_memory(self.memory, None) };
    }
}
