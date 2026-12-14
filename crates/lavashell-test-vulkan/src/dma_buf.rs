// SPDX-License-Identifier: GPL-3.0-only
use crate::debug_messenger::{DebugMessenger, DebugMessengerError};
use crate::test_device::{TestDeviceError, sole_graphics_device};
use ash::vk;
use lavashell_vulkan::{
    DMA_BUF_EXTENSIONS, Device, DeviceQueue, DeviceRequest, DmaBufAccess, DmaBufError, DmaBufPlan,
    DrmRenderNode, Error, Features, Instance, InstanceRequest,
};
use rustix::fs::fstatfs;
use rustix::ioctl::{Setter, ioctl, opcode};
use rustix::mm::{MapFlags, ProtFlags, mmap, munmap};
use std::ffi::c_void;
use std::io;
use std::num::TryFromIntError;
use std::os::fd::{AsRawFd, FromRawFd, IntoRawFd, OwnedFd};
use std::ptr::{NonNull, null_mut};
use std::slice;
use std::sync::Arc;

// https://github.com/torvalds/linux/blob/v7.2/include/uapi/linux/magic.h
const DMA_BUF_MAGIC: u64 = 0x444d_4142;

// https://github.com/torvalds/linux/blob/v7.2/include/uapi/drm/drm_fourcc.h
// https://github.com/torvalds/linux/blob/v7.2/include/uapi/linux/dma-buf.h
const DMA_BUF_SYNC_WRITE: u64 = 1 << 1;
const DMA_BUF_SYNC_START: u64 = 0;
const DMA_BUF_SYNC_END: u64 = 1 << 2;

#[repr(C)]
struct DmaBufSync {
    flags: u64,
}

#[derive(Debug, thiserror::Error)]
pub enum DmaBufWriteError {
    #[error("the descriptor is not a dma-buf")]
    NotADmaBuf,
    #[error("the dma-buf row layout overflows address arithmetic")]
    LayoutOverflow,
    #[error("a row of {row} bytes exceeds the dma-buf row stride of {stride} bytes")]
    RowWiderThanStride { row: usize, stride: usize },
    #[error("cannot map, inspect or sync the dma-buf file descriptor")]
    System(#[from] rustix::io::Errno),
    #[error("cannot duplicate the dma-buf file descriptor")]
    DuplicateFd(#[source] io::Error),
    #[error(transparent)]
    TestDevice(#[from] TestDeviceError),
    #[error(transparent)]
    Graphics(#[from] Error),
    #[error(transparent)]
    DmaBuf(#[from] DmaBufError),
    #[error(transparent)]
    Messenger(#[from] DebugMessengerError),
    #[error("the guest graphics device has no memory type matching the dma-buf import")]
    NoCompatibleMemoryType,
    #[error("cannot execute graphics dma-buf import work")]
    GraphicsCall(#[source] vk::Result),
    #[error("the exported sync_file descriptor was invalid ({0})")]
    InvalidSyncFd(i32),
    #[error("a dma-buf plane layout value overflows image subresource layout")]
    LayoutConversion(#[from] TryFromIntError),
}

struct MappedRegion {
    ptr: NonNull<c_void>,
    len: usize,
}

impl Drop for MappedRegion {
    fn drop(&mut self) {
        // SAFETY: `ptr` and `len` were returned by `rustix::mm::mmap` for this exclusive mapping and are unmapped once.
        let unmapped = unsafe { munmap(self.ptr.as_ptr(), self.len) };
        if let Err(error) = unmapped {
            log::error!("cannot unmap dma-buf region: {error}");
        }
    }
}

fn verify_dma_buf(fd: &OwnedFd) -> Result<(), DmaBufWriteError> {
    let stat = fstatfs(fd)?;
    if u64::try_from(stat.f_type) == Ok(DMA_BUF_MAGIC) {
        Ok(())
    } else {
        Err(DmaBufWriteError::NotADmaBuf)
    }
}

fn dma_buf_sync(fd: &OwnedFd, flags: u64) -> Result<(), rustix::io::Errno> {
    let sync = DmaBufSync { flags };
    // SAFETY: `DMA_BUF_IOCTL_SYNC` (`_IOW('b', 0, struct dma_buf_sync)`) takes a pointer to `DmaBufSync` on a dma-buf
    // descriptor verified by `verify_dma_buf`.
    let setter =
        unsafe { Setter::<{ opcode::write::<DmaBufSync>(b'b', 0) }, DmaBufSync>::new(sync) };
    // SAFETY: `fd` is an open dma-buf descriptor verified above and `setter` holds a valid `DmaBufSync`.
    unsafe { ioctl(fd, setter) }
}

pub fn write_linear_dma_buf(
    fd: &OwnedFd,
    offset: u64,
    row_stride: u32,
    rows: &[&[u8]],
) -> Result<(), DmaBufWriteError> {
    verify_dma_buf(fd)?;
    let offset = usize::try_from(offset)?;
    let stride = usize::try_from(row_stride)?;
    let body_len = rows
        .len()
        .checked_mul(stride)
        .ok_or(DmaBufWriteError::LayoutOverflow)?;
    let map_len = offset
        .checked_add(body_len)
        .ok_or(DmaBufWriteError::LayoutOverflow)?;
    if map_len == 0 {
        return Ok(());
    }
    for row in rows {
        if row.len() > stride {
            return Err(DmaBufWriteError::RowWiderThanStride {
                row: row.len(),
                stride,
            });
        }
    }
    // SAFETY: `fd` is a verified dma-buf descriptor; `rustix::mm::mmap` has no safe wrapper and `MappedRegion` owns
    // the mapping until drop.
    let raw = unsafe {
        mmap(
            null_mut(),
            map_len,
            ProtFlags::READ | ProtFlags::WRITE,
            MapFlags::SHARED,
            fd,
            0,
        )?
    };
    let ptr = NonNull::new(raw).ok_or(DmaBufWriteError::LayoutOverflow)?;
    let region = MappedRegion { ptr, len: map_len };
    dma_buf_sync(fd, DMA_BUF_SYNC_START | DMA_BUF_SYNC_WRITE)?;
    // SAFETY: `region` holds an exclusive mutable view of `map_len` mapped bytes while `DMA_BUF_SYNC_WRITE` is active.
    let bytes = unsafe { slice::from_raw_parts_mut(region.ptr.as_ptr().cast::<u8>(), region.len) };
    for (row_index, row) in rows.iter().enumerate() {
        let start = offset + row_index * stride;
        bytes[start..start + row.len()].copy_from_slice(row);
    }
    dma_buf_sync(fd, DMA_BUF_SYNC_END | DMA_BUF_SYNC_WRITE)?;
    drop(region);
    Ok(())
}

struct ImportedSubmission {
    image: vk::Image,
    memory: vk::DeviceMemory,
    semaphore: vk::Semaphore,
    fence: vk::Fence,
    command_buffer: vk::CommandBuffer,
}

struct StagedImport {
    device: Arc<Device>,
    command_pool: vk::CommandPool,
    image: Option<vk::Image>,
    memory: Option<vk::DeviceMemory>,
    command_buffer: Option<vk::CommandBuffer>,
    semaphore: Option<vk::Semaphore>,
    fence: Option<vk::Fence>,
}

impl StagedImport {
    fn new(device: Arc<Device>, command_pool: vk::CommandPool) -> Self {
        Self {
            device,
            command_pool,
            image: None,
            memory: None,
            command_buffer: None,
            semaphore: None,
            fence: None,
        }
    }

    fn into_submission(mut self) -> Option<ImportedSubmission> {
        Some(ImportedSubmission {
            image: self.image.take()?,
            memory: self.memory.take()?,
            semaphore: self.semaphore.take()?,
            fence: self.fence.take()?,
            command_buffer: self.command_buffer.take()?,
        })
    }
}

impl Drop for StagedImport {
    fn drop(&mut self) {
        if let Some(command_buffer) = self.command_buffer.take() {
            // SAFETY: unsubmitted command buffer belongs to `self.command_pool` on `self.device`.
            unsafe {
                self.device
                    .ash()
                    .free_command_buffers(self.command_pool, &[command_buffer]);
            }
        }
        if let Some(fence) = self.fence.take() {
            // SAFETY: unsubmitted fence belongs to `self.device`.
            unsafe { self.device.ash().destroy_fence(fence, None) };
        }
        if let Some(semaphore) = self.semaphore.take() {
            // SAFETY: unsubmitted semaphore belongs to `self.device`.
            unsafe { self.device.ash().destroy_semaphore(semaphore, None) };
        }
        if let Some(image) = self.image.take() {
            // SAFETY: unsubmitted image belongs to `self.device`.
            unsafe { self.device.ash().destroy_image(image, None) };
        }
        if let Some(memory) = self.memory.take() {
            // SAFETY: unsubmitted memory belongs to `self.device` and `image` was destroyed above.
            unsafe { self.device.ash().free_memory(memory, None) };
        }
    }
}

pub struct DmaBufGpuWriter {
    device: Arc<Device>,
    device_queue: DeviceQueue,
    queue: vk::Queue,
    command_pool: vk::CommandPool,
    submissions: Vec<ImportedSubmission>,
    messenger: DebugMessenger,
}

impl DmaBufGpuWriter {
    pub fn new() -> Result<Self, DmaBufWriteError> {
        let instance = Instance::create(&InstanceRequest {
            api_version: vk::API_VERSION_1_2,
            extensions: &[ash::ext::debug_utils::NAME],
        })?;
        let messenger = DebugMessenger::new(&instance)?;
        let (physical, queue_family) = sole_graphics_device(&instance)?;
        let extensions: Vec<_> = DMA_BUF_EXTENSIONS
            .into_iter()
            .chain([
                ash::ext::queue_family_foreign::NAME,
                ash::khr::external_semaphore_fd::NAME,
            ])
            .collect();
        let (device, device_queue) = Device::create(
            physical,
            &DeviceRequest {
                queue_family,
                extensions: &extensions,
                features: Features::default(),
            },
        )?;
        // SAFETY: `device` was created with queue 0 in `queue_family`; ash exposes `get_device_queue` only as unsafe.
        // `DmaBufGpuWriter` owns `device_queue` exclusively so every raw queue call is serialized with `self.device_queue`
        // behind `&mut self`.
        let queue = unsafe { device.ash().get_device_queue(device.queue_family(), 0) };
        let pool_info = vk::CommandPoolCreateInfo::default()
            .queue_family_index(device.queue_family())
            .flags(vk::CommandPoolCreateFlags::RESET_COMMAND_BUFFER);
        // SAFETY: `device` is live and `pool_info` names its graphics queue family.
        let command_pool = unsafe { device.ash().create_command_pool(&pool_info, None) }
            .map_err(DmaBufWriteError::GraphicsCall)?;
        Ok(Self {
            device,
            device_queue,
            queue,
            command_pool,
            submissions: Vec::new(),
            messenger,
        })
    }

    #[must_use]
    pub fn validation_errors(&self) -> Vec<String> {
        self.messenger.errors()
    }

    pub fn render_node_id(&self) -> Result<Option<u64>, DmaBufWriteError> {
        Ok(self
            .device
            .physical_device()
            .drm_render_node()?
            .map(DrmRenderNode::linux_device_id))
    }

    pub fn supported_modifiers(
        &self,
        format: vk::Format,
        extent: vk::Extent2D,
    ) -> Result<Vec<u64>, DmaBufWriteError> {
        let plan = DmaBufPlan::resolve(
            &self.device,
            format,
            extent,
            vk::ImageUsageFlags::TRANSFER_DST | vk::ImageUsageFlags::SAMPLED,
            DmaBufAccess::Gpu,
            None,
        )?;
        Ok(plan.modifiers().collect())
    }

    pub fn clear_and_export_fence(
        &mut self,
        fd: &OwnedFd,
        format: vk::Format,
        extent: vk::Extent2D,
        modifier: u64,
        planes: &[(u64, u32)],
        color: [f32; 4],
    ) -> Result<Option<OwnedFd>, DmaBufWriteError> {
        let dup_fd = fd.try_clone().map_err(DmaBufWriteError::DuplicateFd)?;
        let memory_fd = ash::khr::external_memory_fd::Device::new(
            self.device.instance().ash(),
            self.device.ash(),
        );
        let mut fd_properties = vk::MemoryFdPropertiesKHR::default();
        // SAFETY: `VK_KHR_external_memory_fd` is enabled on `device` and `dup_fd` is a valid dma-buf descriptor.
        unsafe {
            memory_fd.get_memory_fd_properties(
                vk::ExternalMemoryHandleTypeFlags::DMA_BUF_EXT,
                dup_fd.as_raw_fd(),
                &mut fd_properties,
            )
        }
        .map_err(DmaBufWriteError::GraphicsCall)?;

        let layouts: Vec<vk::SubresourceLayout> = planes
            .iter()
            .map(|&(offset, row_stride)| vk::SubresourceLayout {
                offset,
                size: 0,
                row_pitch: u64::from(row_stride),
                array_pitch: 0,
                depth_pitch: 0,
            })
            .collect();
        let mut modifier_info = vk::ImageDrmFormatModifierExplicitCreateInfoEXT::default()
            .drm_format_modifier(modifier)
            .plane_layouts(&layouts);
        let mut external_info = vk::ExternalMemoryImageCreateInfo::default()
            .handle_types(vk::ExternalMemoryHandleTypeFlags::DMA_BUF_EXT);
        let image_info = vk::ImageCreateInfo::default()
            .image_type(vk::ImageType::TYPE_2D)
            .format(format)
            .extent(vk::Extent3D {
                width: extent.width,
                height: extent.height,
                depth: 1,
            })
            .mip_levels(1)
            .array_layers(1)
            .samples(vk::SampleCountFlags::TYPE_1)
            .tiling(vk::ImageTiling::DRM_FORMAT_MODIFIER_EXT)
            .usage(vk::ImageUsageFlags::TRANSFER_DST | vk::ImageUsageFlags::SAMPLED)
            .sharing_mode(vk::SharingMode::EXCLUSIVE)
            .initial_layout(vk::ImageLayout::UNDEFINED)
            .push_next(&mut modifier_info)
            .push_next(&mut external_info);

        let mut staged = StagedImport::new(Arc::clone(&self.device), self.command_pool);
        // SAFETY: `device` enabled `VK_EXT_image_drm_format_modifier` and `VK_EXT_external_memory_dma_buf` and all
        // `pNext` structs live through the call.
        let image = unsafe { self.device.ash().create_image(&image_info, None) }
            .map_err(DmaBufWriteError::GraphicsCall)?;
        staged.image = Some(image);

        // SAFETY: `image` was just created on `self.device`.
        let requirements = unsafe { self.device.ash().get_image_memory_requirements(image) };
        let memory_type_bits = requirements.memory_type_bits & fd_properties.memory_type_bits;
        let memory_type_index = (0..self
            .device
            .physical_device()
            .memory_properties()
            .memory_type_count)
            .find(|&index| (memory_type_bits & (1_u32 << index)) != 0)
            .ok_or(DmaBufWriteError::NoCompatibleMemoryType)?;

        let raw_fd = dup_fd.as_raw_fd();
        let mut import_info = vk::ImportMemoryFdInfoKHR::default()
            .handle_type(vk::ExternalMemoryHandleTypeFlags::DMA_BUF_EXT)
            .fd(raw_fd);
        let mut dedicated_info = vk::MemoryDedicatedAllocateInfo::default().image(image);
        let allocate_info = vk::MemoryAllocateInfo::default()
            .allocation_size(requirements.size)
            .memory_type_index(memory_type_index)
            .push_next(&mut import_info)
            .push_next(&mut dedicated_info);
        // SAFETY: `raw_fd` is owned by `dup_fd` and transferred to the driver iff `allocate_memory` succeeds.
        let memory = unsafe { self.device.ash().allocate_memory(&allocate_info, None) }
            .map_err(DmaBufWriteError::GraphicsCall)?;
        let consumed_raw_fd = dup_fd.into_raw_fd();
        debug_assert_eq!(consumed_raw_fd, raw_fd);
        staged.memory = Some(memory);

        // SAFETY: `memory` was imported with `image`'s requirements and compatible memory type.
        unsafe { self.device.ash().bind_image_memory(image, memory, 0) }
            .map_err(DmaBufWriteError::GraphicsCall)?;

        let command_buffer = self.record_clear(image, color)?;
        staged.command_buffer = Some(command_buffer);
        self.submit_staged(staged, command_buffer)
    }

    fn submit_staged(
        &mut self,
        mut staged: StagedImport,
        command_buffer: vk::CommandBuffer,
    ) -> Result<Option<OwnedFd>, DmaBufWriteError> {
        let mut export_sem = vk::ExportSemaphoreCreateInfo::default()
            .handle_types(vk::ExternalSemaphoreHandleTypeFlags::SYNC_FD);
        let sem_info = vk::SemaphoreCreateInfo::default().push_next(&mut export_sem);
        // SAFETY: `device` enabled `VK_KHR_external_semaphore_fd`.
        let semaphore = unsafe { self.device.ash().create_semaphore(&sem_info, None) }
            .map_err(DmaBufWriteError::GraphicsCall)?;
        staged.semaphore = Some(semaphore);
        let fence_info = vk::FenceCreateInfo::default();
        // SAFETY: `device` is live.
        let fence = unsafe { self.device.ash().create_fence(&fence_info, None) }
            .map_err(DmaBufWriteError::GraphicsCall)?;
        staged.fence = Some(fence);

        let command_buffers = [command_buffer];
        let signal_semaphores = [semaphore];
        let submit_info = vk::SubmitInfo::default()
            .command_buffers(&command_buffers)
            .signal_semaphores(&signal_semaphores);
        // SAFETY: `&mut self` serializes access to `self.queue` with `self.device_queue` because `DmaBufGpuWriter`
        // owns `device_queue` exclusively. Every submitted handle moves into `self.submissions` right below and stays
        // live until `Drop` waits for queue idle.
        unsafe {
            self.device
                .ash()
                .queue_submit(self.queue, &[submit_info], fence)
        }
        .map_err(DmaBufWriteError::GraphicsCall)?;
        if let Some(submission) = staged.into_submission() {
            self.submissions.push(submission);
        }

        let sem_fd_loader = ash::khr::external_semaphore_fd::Device::new(
            self.device.instance().ash(),
            self.device.ash(),
        );
        let get_fd = vk::SemaphoreGetFdInfoKHR::default()
            .semaphore(semaphore)
            .handle_type(vk::ExternalSemaphoreHandleTypeFlags::SYNC_FD);
        // SAFETY: `semaphore` was just signaled by `queue_submit` with `SYNC_FD` export enabled.
        let raw_sync_fd = unsafe { sem_fd_loader.get_semaphore_fd(&get_fd) }
            .map_err(DmaBufWriteError::GraphicsCall)?;
        if raw_sync_fd == -1 {
            return Ok(None);
        }
        if raw_sync_fd < 0 {
            return Err(DmaBufWriteError::InvalidSyncFd(raw_sync_fd));
        }
        // SAFETY: `vkGetSemaphoreFdKHR` returned a new non-negative owned `sync_file` descriptor.
        Ok(Some(unsafe { OwnedFd::from_raw_fd(raw_sync_fd) }))
    }

    fn record_clear(
        &self,
        image: vk::Image,
        color: [f32; 4],
    ) -> Result<vk::CommandBuffer, DmaBufWriteError> {
        let alloc_info = vk::CommandBufferAllocateInfo::default()
            .command_pool(self.command_pool)
            .level(vk::CommandBufferLevel::PRIMARY)
            .command_buffer_count(1);
        // SAFETY: `command_pool` belongs to `self.device`.
        let buffers = unsafe { self.device.ash().allocate_command_buffers(&alloc_info) }
            .map_err(DmaBufWriteError::GraphicsCall)?;
        let command_buffer = buffers[0];

        let begin_info = vk::CommandBufferBeginInfo::default()
            .flags(vk::CommandBufferUsageFlags::ONE_TIME_SUBMIT);
        // SAFETY: `command_buffer` was freshly allocated from `self.command_pool`.
        if let Err(error) = unsafe {
            self.device
                .ash()
                .begin_command_buffer(command_buffer, &begin_info)
        } {
            // SAFETY: `command_buffer` was never submitted.
            unsafe {
                self.device
                    .ash()
                    .free_command_buffers(self.command_pool, &[command_buffer]);
            }
            return Err(DmaBufWriteError::GraphicsCall(error));
        }

        let range = vk::ImageSubresourceRange {
            aspect_mask: vk::ImageAspectFlags::COLOR,
            base_mip_level: 0,
            level_count: 1,
            base_array_layer: 0,
            layer_count: 1,
        };
        let to_clear = vk::ImageMemoryBarrier::default()
            .src_access_mask(vk::AccessFlags::empty())
            .dst_access_mask(vk::AccessFlags::TRANSFER_WRITE)
            .old_layout(vk::ImageLayout::UNDEFINED)
            .new_layout(vk::ImageLayout::TRANSFER_DST_OPTIMAL)
            .src_queue_family_index(vk::QUEUE_FAMILY_IGNORED)
            .dst_queue_family_index(vk::QUEUE_FAMILY_IGNORED)
            .image(image)
            .subresource_range(range);
        // SAFETY: `command_buffer` is recording and `image` is bound on `self.device`.
        unsafe {
            self.device.ash().cmd_pipeline_barrier(
                command_buffer,
                vk::PipelineStageFlags::TOP_OF_PIPE,
                vk::PipelineStageFlags::TRANSFER,
                vk::DependencyFlags::empty(),
                &[],
                &[],
                &[to_clear],
            );
        }
        let clear = vk::ClearColorValue { float32: color };
        // SAFETY: `image` was transitioned to `TRANSFER_DST_OPTIMAL` by the barrier above.
        unsafe {
            self.device.ash().cmd_clear_color_image(
                command_buffer,
                image,
                vk::ImageLayout::TRANSFER_DST_OPTIMAL,
                &clear,
                &[range],
            );
        }
        let to_foreign = vk::ImageMemoryBarrier::default()
            .src_access_mask(vk::AccessFlags::TRANSFER_WRITE)
            .dst_access_mask(vk::AccessFlags::empty())
            .old_layout(vk::ImageLayout::TRANSFER_DST_OPTIMAL)
            .new_layout(vk::ImageLayout::GENERAL)
            .src_queue_family_index(self.device.queue_family())
            .dst_queue_family_index(vk::QUEUE_FAMILY_FOREIGN_EXT)
            .image(image)
            .subresource_range(range);
        // SAFETY: `command_buffer` is recording and releases `image` to `QUEUE_FAMILY_FOREIGN_EXT`.
        unsafe {
            self.device.ash().cmd_pipeline_barrier(
                command_buffer,
                vk::PipelineStageFlags::TRANSFER,
                vk::PipelineStageFlags::BOTTOM_OF_PIPE,
                vk::DependencyFlags::empty(),
                &[],
                &[],
                &[to_foreign],
            );
        }
        // SAFETY: `command_buffer` is in the recording state.
        if let Err(error) = unsafe { self.device.ash().end_command_buffer(command_buffer) } {
            // SAFETY: `command_buffer` was never submitted.
            unsafe {
                self.device
                    .ash()
                    .free_command_buffers(self.command_pool, &[command_buffer]);
            }
            return Err(DmaBufWriteError::GraphicsCall(error));
        }
        Ok(command_buffer)
    }
}

impl Drop for DmaBufGpuWriter {
    fn drop(&mut self) {
        if let Err(error) = self.device_queue.wait_until_idle() {
            log::error!("cannot wait for guest graphics device idle on drop: {error}");
        }
        let device = self.device.ash();
        for submission in self.submissions.drain(..) {
            // SAFETY: `wait_until_idle` finished above, so `command_buffer` is no longer in use.
            unsafe { device.free_command_buffers(self.command_pool, &[submission.command_buffer]) };
            // SAFETY: `wait_until_idle` finished above, so `fence` is no longer in use.
            unsafe { device.destroy_fence(submission.fence, None) };
            // SAFETY: `wait_until_idle` finished above, so `semaphore` is no longer in use.
            unsafe { device.destroy_semaphore(submission.semaphore, None) };
            // SAFETY: `wait_until_idle` finished above, so `image` is no longer in use.
            unsafe { device.destroy_image(submission.image, None) };
            // SAFETY: `wait_until_idle` finished above and `image` was destroyed above.
            unsafe { self.device.ash().free_memory(submission.memory, None) };
        }
        // SAFETY: all command buffers were freed above and `wait_until_idle` finished.
        unsafe {
            self.device
                .ash()
                .destroy_command_pool(self.command_pool, None);
        }
    }
}
