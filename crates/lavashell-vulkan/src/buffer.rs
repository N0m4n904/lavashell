// SPDX-License-Identifier: GPL-3.0-only
use crate::Device;
use crate::error::next_step_after;
use crate::memory_type::{MemoryNeeds, allocate_from_memory_types, memory_types_for_device};
use ash::vk;
use lavashell_actor::lock_ignoring_poison;
use lavashell_enum_values::FlagSet;
use lavashell_enum_values::{enum_with_values, flag_set};
use lavashell_error_chain::next_step::{NamesNextStep, NextStep};
use std::num::{NonZeroU64, TryFromIntError};
use std::ptr::NonNull;
use std::sync::{Arc, Mutex};

flag_set!(pub enum BufferUse in BufferUses { TransferSource, TransferDestination, Storage } pub const ALL;);

enum_with_values! {
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum BufferMemoryKind {
        HostUpload,
        GpuOnly,
    }

    pub(crate) const ALL;
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct BufferDescription {
    pub size: NonZeroU64,
    pub uses: BufferUses,
    pub memory: BufferMemoryKind,
}

#[derive(Debug, thiserror::Error)]
pub enum BufferError {
    #[error("a buffer needs at least one use, but the description lists none")]
    WithoutUse,
    #[error("cannot create a buffer")]
    Create(#[source] vk::Result),
    #[error("the device has only memory types that do not suit a buffer in {0:?} memory")]
    MemoryType(BufferMemoryKind),
    #[error("cannot allocate memory for a buffer")]
    Allocate(#[source] vk::Result),
    #[error("cannot bind memory to a buffer")]
    Bind(#[source] vk::Result),
    #[error("cannot map the memory of a buffer")]
    Map(#[source] vk::Result),
    #[error("the buffer is larger than the address space of the host")]
    MappedLength(#[source] TryFromIntError),
    #[error("the driver mapped the memory of a buffer at address zero")]
    NullMapping,
    #[error("{length} bytes at offset {offset} do not fit in a buffer of {size} bytes")]
    Range {
        offset: usize,
        length: usize,
        size: usize,
    },
    #[error("the host cannot access the buffer while a pending submission uses it")]
    InUse,
    #[error("the host cannot access a GPU-only buffer")]
    GpuOnly,
    #[error("the operation needs a buffer with {required:?}, but the buffer has {uses:?}")]
    Use {
        required: BufferUse,
        uses: BufferUses,
    },
}

pub struct Buffer {
    handle: BufferHandle,
    _memory: BufferMemory,
    mapping: Mutex<Mapping>,
    uses: BufferUses,
    size: NonZeroU64,
}

pub(crate) struct BufferHold(Arc<Buffer>);

struct BufferHandle {
    device: Arc<Device>,
    raw: vk::Buffer,
}

struct BufferMemory {
    device: Arc<Device>,
    raw: vk::DeviceMemory,
    size: vk::DeviceSize,
}

struct Mapping {
    host: Option<HostMapping>,
    holds: usize,
}

struct HostMapping {
    start: NonNull<u8>,
    length: usize,
}

impl Buffer {
    pub fn new(
        device: &Arc<Device>,
        description: BufferDescription,
    ) -> Result<Arc<Self>, BufferError> {
        if description.uses.is_empty() {
            return Err(BufferError::WithoutUse);
        }
        let usage = (description.uses.iter())
            .map(BufferUse::flags)
            .fold(vk::BufferUsageFlags::empty(), |all, flags| all | flags);
        let info = vk::BufferCreateInfo::default()
            .size(description.size.get())
            .usage(usage)
            .sharing_mode(vk::SharingMode::EXCLUSIVE);
        // SAFETY: ash 0.38 offers vkCreateBuffer only as an unsafe function. The device exists as long as its `Arc`.
        // The size is above zero, because it is a `NonZeroU64`. The usage has at least one flag, because the
        // description lists at least one use.
        let raw =
            unsafe { device.ash().create_buffer(&info, None) }.map_err(BufferError::Create)?;
        let handle = BufferHandle {
            device: device.clone(),
            raw,
        };
        let memory = BufferMemory::allocate(&handle, description.memory)?;
        // SAFETY: ash 0.38 offers vkBindBufferMemory only as an unsafe function. The buffer and the memory belong to
        // the device. The buffer has no memory bound yet. The memory was allocated for the requirements of the buffer,
        // so it fits the buffer at offset 0.
        unsafe { device.ash().bind_buffer_memory(raw, memory.raw, 0) }
            .map_err(BufferError::Bind)?;
        let host = (description.memory.is_host_mapped())
            .then(|| memory.map(description.size))
            .transpose()?;
        let mapping = Mutex::new(Mapping { host, holds: 0 });
        Ok(Arc::new(Self {
            handle,
            _memory: memory,
            mapping,
            uses: description.uses,
            size: description.size,
        }))
    }

    #[must_use]
    pub fn handle(&self) -> vk::Buffer {
        self.handle.raw
    }

    #[must_use]
    pub fn device(&self) -> &Arc<Device> {
        &self.handle.device
    }

    #[must_use]
    pub fn size(&self) -> NonZeroU64 {
        self.size
    }

    pub fn write(&self, offset: usize, bytes: &[u8]) -> Result<(), BufferError> {
        self.with_idle_range(offset, bytes.len(), |start| {
            // SAFETY: The mapped memory is reachable only through a raw pointer. `with_idle_range` checked that the
            // bytes from `start` on lie inside the mapping, which stays valid as long as the buffer. No pending
            // submission uses the buffer, and the lock on the mapping blocks new submissions and other host accesses
            // until the copy ends. The source is host memory outside the mapping.
            unsafe { std::ptr::copy_nonoverlapping(bytes.as_ptr(), start, bytes.len()) };
        })
    }

    pub(crate) fn require_use(&self, required: BufferUse) -> Result<(), BufferError> {
        if self.uses.contains(required) {
            Ok(())
        } else {
            Err(BufferError::Use {
                required,
                uses: self.uses,
            })
        }
    }

    fn with_idle_range<T>(
        &self,
        offset: usize,
        length: usize,
        access: impl FnOnce(*mut u8) -> T,
    ) -> Result<T, BufferError> {
        let mapping = lock_ignoring_poison(&self.mapping);
        if mapping.holds > 0 {
            return Err(BufferError::InUse);
        }
        Ok(access(mapping.range(offset, length)?))
    }
}

impl BufferHold {
    pub(crate) fn new(buffer: Arc<Buffer>) -> Self {
        lock_ignoring_poison(&buffer.mapping).holds += 1;
        Self(buffer)
    }
}

impl Drop for BufferHold {
    fn drop(&mut self) {
        lock_ignoring_poison(&self.0.mapping).holds -= 1;
    }
}

impl BufferUse {
    const fn flags(self) -> vk::BufferUsageFlags {
        match self {
            Self::TransferSource => vk::BufferUsageFlags::TRANSFER_SRC,
            Self::TransferDestination => vk::BufferUsageFlags::TRANSFER_DST,
            Self::Storage => vk::BufferUsageFlags::STORAGE_BUFFER,
        }
    }
}

impl BufferMemoryKind {
    const fn is_host_mapped(self) -> bool {
        match self {
            Self::HostUpload => true,
            Self::GpuOnly => false,
        }
    }

    fn memory_needs(self) -> MemoryNeeds {
        let host = vk::MemoryPropertyFlags::HOST_VISIBLE | vk::MemoryPropertyFlags::HOST_COHERENT;
        match self {
            Self::HostUpload => MemoryNeeds {
                required: host,
                preferred: vk::MemoryPropertyFlags::empty(),
            },
            Self::GpuOnly => MemoryNeeds::preferring_device_local(vk::MemoryPropertyFlags::empty()),
        }
    }
}

impl NamesNextStep for BufferError {
    fn next_step(&self) -> NextStep {
        match self {
            Self::Create(result)
            | Self::Allocate(result)
            | Self::Bind(result)
            | Self::Map(result) => next_step_after(*result),
            Self::MemoryType(_) | Self::NullMapping => NextStep::UpdateGraphicsDriver,
            Self::WithoutUse
            | Self::MappedLength(_)
            | Self::Range { .. }
            | Self::InUse
            | Self::GpuOnly
            | Self::Use { .. } => NextStep::ReportTheFailure,
        }
    }
}

impl BufferMemory {
    fn allocate(buffer: &BufferHandle, kind: BufferMemoryKind) -> Result<Self, BufferError> {
        let device = &buffer.device;
        // SAFETY: ash 0.38 offers vkGetBufferMemoryRequirements only as an unsafe function. The buffer belongs to the
        // device.
        let requirements = unsafe { device.ash().get_buffer_memory_requirements(buffer.raw) };
        let candidates =
            memory_types_for_device(device, requirements.memory_type_bits, kind.memory_needs());
        let raw = allocate_buffer_memory(&candidates, kind, |memory_type| {
            let info = vk::MemoryAllocateInfo::default()
                .allocation_size(requirements.size)
                .memory_type_index(memory_type);
            // SAFETY: ash 0.38 offers vkAllocateMemory only as an unsafe function. The device exists as long as its `Arc`.
            // The memory type is one that the requirements of the buffer allow, and the size is the one they name.
            unsafe { device.ash().allocate_memory(&info, None) }.map_err(BufferError::Allocate)
        })?;
        device.count_allocated(requirements.size);
        Ok(Self {
            device: device.clone(),
            raw,
            size: requirements.size,
        })
    }

    fn map(&self, size: NonZeroU64) -> Result<HostMapping, BufferError> {
        let length = usize::try_from(size.get()).map_err(BufferError::MappedLength)?;
        let flags = vk::MemoryMapFlags::empty();
        // SAFETY: ash 0.38 offers vkMapMemory only as an unsafe function. The memory belongs to the device and is not
        // mapped yet. Its memory type is host-visible. It has at least `size` bytes, because a buffer of that size is
        // bound to it at offset 0.
        let start = unsafe { (self.device.ash()).map_memory(self.raw, 0, size.get(), flags) }
            .map_err(BufferError::Map)?;
        let start = NonNull::new(start.cast::<u8>()).ok_or(BufferError::NullMapping)?;
        Ok(HostMapping { start, length })
    }
}

impl Mapping {
    fn range(&self, offset: usize, length: usize) -> Result<*mut u8, BufferError> {
        (self.host.as_ref())
            .ok_or(BufferError::GpuOnly)?
            .range(offset, length)
    }
}

impl HostMapping {
    fn range(&self, offset: usize, length: usize) -> Result<*mut u8, BufferError> {
        if (offset.checked_add(length)).is_none_or(|end| end > self.length) {
            return Err(BufferError::Range {
                offset,
                length,
                size: self.length,
            });
        }
        Ok(self.start.as_ptr().wrapping_add(offset))
    }
}

// SAFETY: The pointer addresses device memory that the owning buffer mapped. The mapping is not bound to the thread
// that created it. The buffer accesses the mapping only through the `Mutex` around this value, so a move to another
// thread hands over the whole access.
unsafe impl Send for HostMapping {}

impl Drop for BufferHandle {
    fn drop(&mut self) {
        // SAFETY: ash 0.38 offers vkDestroyBuffer only as an unsafe function. The buffer belongs to the device. Every
        // recording that uses the buffer has an `Arc` of it until its submission completes.
        unsafe { self.device.ash().destroy_buffer(self.raw, None) };
    }
}

impl Drop for BufferMemory {
    fn drop(&mut self) {
        // SAFETY: ash 0.38 offers vkFreeMemory only as an unsafe function. The memory belongs to the device. Rust drops
        // the fields of `Buffer` in their order, so the buffer bound to the memory is destroyed first. Freeing the
        // memory unmaps it, and the mapping is dropped with the buffer.
        unsafe { self.device.ash().free_memory(self.raw, None) };
        self.device.count_freed(self.size);
    }
}

fn allocate_buffer_memory<M>(
    candidates: &[u32],
    kind: BufferMemoryKind,
    allocate: impl FnMut(u32) -> Result<M, BufferError>,
) -> Result<M, BufferError> {
    allocate_from_memory_types(
        candidates,
        || BufferError::MemoryType(kind),
        allocate,
        |failure| {
            matches!(
                failure,
                BufferError::Allocate(vk::Result::ERROR_OUT_OF_DEVICE_MEMORY)
            )
        },
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn allocate_buffer_memory_falls_back_only_on_out_of_device_memory() {
        let mut tried = Vec::new();
        let fallback = allocate_buffer_memory(&[1, 3], BufferMemoryKind::GpuOnly, |memory_type| {
            tried.push(memory_type);
            if memory_type == 1 {
                Err(BufferError::Allocate(
                    vk::Result::ERROR_OUT_OF_DEVICE_MEMORY,
                ))
            } else {
                Ok(memory_type)
            }
        });
        assert_eq!(tried, vec![1, 3]);
        assert!(matches!(fallback, Ok(3)));

        let mut stopped = Vec::new();
        let host_oom = allocate_buffer_memory(&[1, 3], BufferMemoryKind::GpuOnly, |memory_type| {
            stopped.push(memory_type);
            Err::<u32, BufferError>(BufferError::Allocate(vk::Result::ERROR_OUT_OF_HOST_MEMORY))
        });
        assert_eq!(stopped, vec![1]);
        assert!(matches!(
            host_oom,
            Err(BufferError::Allocate(vk::Result::ERROR_OUT_OF_HOST_MEMORY))
        ));

        let missing = allocate_buffer_memory(&[], BufferMemoryKind::GpuOnly, Ok);
        assert!(matches!(
            missing,
            Err(BufferError::MemoryType(BufferMemoryKind::GpuOnly))
        ));
    }
}
