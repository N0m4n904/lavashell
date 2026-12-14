// SPDX-License-Identifier: GPL-3.0-only
use super::Reader;
use crate::error::{ReadbackError, ReadbackStep};
use crate::readable_image::ReadableImage;
use crate::readback_resources::{ReadbackCopy, ReadbackFence};
use ash::vk;

const COLOR_LAYER: vk::ImageSubresourceLayers = vk::ImageSubresourceLayers {
    aspect_mask: vk::ImageAspectFlags::COLOR,
    mip_level: 0,
    base_array_layer: 0,
    layer_count: 1,
};

const COLOR_RANGE: vk::ImageSubresourceRange = vk::ImageSubresourceRange {
    aspect_mask: vk::ImageAspectFlags::COLOR,
    base_mip_level: 0,
    level_count: 1,
    base_array_layer: 0,
    layer_count: 1,
};

impl Reader {
    pub(super) fn copy_released(
        &mut self,
        image: &ReadableImage,
    ) -> Result<Vec<u8>, ReadbackError> {
        let size = image.byte_size();
        let copy = match self.idle_copy.take() {
            Some(idle) => idle.reuse_for(&self.device, size)?,
            None => ReadbackCopy::new(&self.device, size)?,
        };
        self.record_copy(copy.commands(), image, copy.buffer())?;
        self.submit(copy.commands(), copy.fence())?;
        if let Err(failure) = self.wait_for(copy.fence()) {
            self.abandon(copy);
            return Err(failure);
        }
        let bytes = copy.read()?;
        self.idle_copy = Some(copy);
        Ok(bytes)
    }

    fn abandon(&mut self, copy: ReadbackCopy) {
        match self.device_queue.wait_until_idle() {
            Ok(()) => drop(copy),
            Err(_lost) => std::mem::forget(copy),
        }
    }

    fn record_copy(
        &self,
        commands: vk::CommandBuffer,
        image: &ReadableImage,
        buffer: vk::Buffer,
    ) -> Result<(), ReadbackError> {
        let ash = self.device.ash();
        let general = vk::ImageLayout::GENERAL;
        let handed = vk::ImageMemoryBarrier::default()
            .old_layout(general)
            .new_layout(general)
            .image(image.reader_handle())
            .subresource_range(COLOR_RANGE);
        let acquire = handed
            .src_queue_family_index(vk::QUEUE_FAMILY_EXTERNAL)
            .dst_queue_family_index(self.device.queue_family())
            .dst_access_mask(vk::AccessFlags::TRANSFER_READ);
        let release = handed
            .src_queue_family_index(self.device.queue_family())
            .dst_queue_family_index(vk::QUEUE_FAMILY_EXTERNAL);
        let to_host = vk::BufferMemoryBarrier::default()
            .src_access_mask(vk::AccessFlags::TRANSFER_WRITE)
            .dst_access_mask(vk::AccessFlags::HOST_READ)
            .src_queue_family_index(vk::QUEUE_FAMILY_IGNORED)
            .dst_queue_family_index(vk::QUEUE_FAMILY_IGNORED)
            .buffer(buffer)
            .size(vk::WHOLE_SIZE);
        let region = vk::BufferImageCopy::default()
            .image_subresource(COLOR_LAYER)
            .image_extent(vk::Extent3D::from(image.extent()).depth(1));
        let begin = vk::CommandBufferBeginInfo::default()
            .flags(vk::CommandBufferUsageFlags::ONE_TIME_SUBMIT);
        // SAFETY: ash 0.38 offers vkBeginCommandBuffer only as an unsafe function. The command buffer comes from a pool
        // of the reader device that only this reader records into, and that pool was either created for this read or
        // reset after the submission of its last read completed, so the command buffer is in the initial state.
        unsafe { ash.begin_command_buffer(commands, &begin) }
            .map_err(ReadbackError::at(ReadbackStep::BeginCommands))?;
        let record_barrier = |before,
                              after,
                              buffers: &[vk::BufferMemoryBarrier<'_>],
                              images: &[vk::ImageMemoryBarrier<'_>]| {
            // SAFETY: ash 0.38 offers vkCmdPipelineBarrier only as an unsafe function. The command buffer began
            // recording above and ends below, outside a render pass, and each barrier names the reader image of the
            // readable image or the readback buffer, which both belong to the reader device.
            unsafe {
                ash.cmd_pipeline_barrier(
                    commands,
                    before,
                    after,
                    vk::DependencyFlags::empty(),
                    &[],
                    buffers,
                    images,
                );
            }
        };
        let transfer = vk::PipelineStageFlags::TRANSFER;
        record_barrier(
            vk::PipelineStageFlags::TOP_OF_PIPE,
            transfer,
            &[],
            &[acquire],
        );
        // SAFETY: ash 0.38 offers vkCmdCopyImageToBuffer only as an unsafe function. The command buffer is recording
        // outside a render pass. The image is the reader image of a readable image, which the device that draws into it
        // released to the external queue family in the general layout before the read waited for it to go idle: a held
        // image reaches this copy only after its hand-back submitted that release and saw it complete. No submission on
        // that device uses the image while the copy runs: a target reaches this copy only while it holds its render
        // target, which a frame needs mutably, behind the borrow of the read. A host image reaches it only while its
        // readable host image keeps the host image, which a frame takes out mutably, or once nothing outside the
        // readable image holds the image, so no host image, render target or recording that could submit with it is
        // left, and the acquire fence after the holder count orders every use by a dropped holder before this read. A
        // held image reaches it only after its hand-back consumed it. The barrier above acquired it for the reader
        // queue family in that layout. The readable image has the transfer source usage, and the buffer has the
        // transfer destination usage and the size of the single-layer color image.
        unsafe {
            ash.cmd_copy_image_to_buffer(
                commands,
                image.reader_handle(),
                general,
                buffer,
                &[region],
            );
        };
        let after_copy = vk::PipelineStageFlags::HOST | vk::PipelineStageFlags::BOTTOM_OF_PIPE;
        record_barrier(transfer, after_copy, &[to_host], &[release]);
        // SAFETY: ash 0.38 offers vkEndCommandBuffer only as an unsafe function. The command buffer is recording and is
        // outside a render pass.
        unsafe { ash.end_command_buffer(commands) }
            .map_err(ReadbackError::at(ReadbackStep::EndCommands))
    }

    fn submit(
        &mut self,
        commands: vk::CommandBuffer,
        fence: &ReadbackFence,
    ) -> Result<(), ReadbackError> {
        let buffers = [commands];
        let submit = vk::SubmitInfo::default().command_buffers(&buffers);
        // SAFETY: ash 0.38 offers vkQueueSubmit only as an unsafe function. The queue belongs to the reader device,
        // which never leaves this crate. Its only submissions are this one and the releases of new readable images,
        // and both run behind a mutable borrow of the reader, so no other use of the queue overlaps this one. The
        // command buffer finished recording, and the fence is unsignaled and belongs to the reader device.
        unsafe {
            self.device
                .ash()
                .queue_submit(self.queue, &[submit], fence.handle())
        }
        .map_err(ReadbackError::at(ReadbackStep::Submit))
    }

    fn wait_for(&self, fence: &ReadbackFence) -> Result<(), ReadbackError> {
        // SAFETY: ash 0.38 offers vkWaitForFences only as an unsafe function. The fence belongs to the reader device,
        // and the submission before this wait signals it.
        unsafe {
            self.device
                .ash()
                .wait_for_fences(&[fence.handle()], true, u64::MAX)
        }
        .map_err(ReadbackError::at(ReadbackStep::WaitForCopy))
    }
}
