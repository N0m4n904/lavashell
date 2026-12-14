// SPDX-License-Identifier: GPL-3.0-only
use crate::error::{BackendStep, VulkanDrawError};
use lavashell_draw_gpu::{BufferGrowth, CapacityLimit, CountedValue, HeldBuffer, ReservedSpace};
use lavashell_enum_values::FlagSet;
use lavashell_vulkan::{
    Buffer, BufferDescription, BufferMemoryKind, BufferUse, BufferUses, DescriptorPool,
    DescriptorSet, DescriptorSetLayout, Device,
};
use std::num::{NonZeroU32, NonZeroU64, NonZeroUsize};
use std::sync::Arc;

#[derive(Clone)]
pub(crate) struct GrowingBuffer {
    uses: BufferUses,
    memory: BufferMemoryKind,
    held: HeldBuffer<Buffer>,
}

impl GrowingBuffer {
    pub(crate) fn storage() -> Self {
        Self::new([BufferUse::Storage], BufferMemoryKind::HostUpload)
    }

    pub(crate) fn storage_written_by_copies() -> Self {
        Self::new(BufferUse::ALL, BufferMemoryKind::GpuOnly)
    }

    pub(crate) fn staging() -> Self {
        Self::new([BufferUse::TransferSource], BufferMemoryKind::HostUpload)
    }

    fn new(uses: impl IntoIterator<Item = BufferUse>, memory: BufferMemoryKind) -> Self {
        Self {
            uses: BufferUses::new(uses),
            memory,
            held: HeldBuffer::new(0),
        }
    }

    pub(crate) fn never_shrinking(self) -> Self {
        Self {
            held: self.held.never_shrinking(),
            ..self
        }
    }

    fn limit(&self, device: &Device) -> Option<CapacityLimit> {
        let limits = device.physical_device().properties().limits;
        let storage_range = (self.uses.contains(BufferUse::Storage))
            .then(|| u64::from(limits.max_storage_buffer_range));
        CapacityLimit::tightest(storage_range, NonZeroU64::MIN)
    }

    fn create<'device>(
        &self,
        device: &'device Arc<Device>,
    ) -> impl FnOnce(NonZeroU64) -> Result<Arc<Buffer>, VulkanDrawError> + use<'device> {
        let (uses, memory) = (self.uses, self.memory);
        move |size| {
            let description = BufferDescription { size, uses, memory };
            Buffer::new(device, description)
                .map_err(VulkanDrawError::at(BackendStep::UploadFrameData))
        }
    }

    pub(crate) fn with_room(
        &mut self,
        device: &Arc<Device>,
        bytes: usize,
    ) -> Result<(Arc<Buffer>, BufferGrowth), VulkanDrawError> {
        let limit = self.limit(device);
        let create = self.create(device);
        let room = self.held.with_room(bytes, limit, create)?;
        Ok((room.buffer, room.growth))
    }

    pub(crate) fn reserve(
        &mut self,
        device: &Arc<Device>,
        bytes: usize,
    ) -> Result<ReservedSpace<Buffer>, VulkanDrawError> {
        let limit = self.limit(device);
        let create = self.create(device);
        self.held.reserve(bytes, limit, create)
    }

    pub(crate) fn upload(
        &mut self,
        device: &Arc<Device>,
        bytes: &[u8],
    ) -> Result<(Arc<Buffer>, BufferGrowth), VulkanDrawError> {
        let (buffer, growth) = self.with_room(device, bytes.len())?;
        buffer
            .write(0, bytes)
            .map_err(VulkanDrawError::at(BackendStep::UploadFrameData))?;
        Ok((buffer, growth))
    }
}

pub(crate) struct SetPool {
    layout: Arc<DescriptorSetLayout>,
    pool: Option<(Arc<DescriptorPool>, NonZeroUsize)>,
}

pub(crate) struct ReservedSets {
    unallocated: Option<(Arc<DescriptorPool>, NonZeroUsize)>,
}

impl SetPool {
    pub(crate) const fn new(layout: Arc<DescriptorSetLayout>) -> Self {
        Self { layout, pool: None }
    }

    pub(crate) fn reserve(&mut self, sets: usize) -> Result<ReservedSets, VulkanDrawError> {
        let Some(sets) = NonZeroUsize::new(sets) else {
            return Ok(ReservedSets { unallocated: None });
        };
        let pool = match &self.pool {
            Some((pool, capacity)) if *capacity >= sets => Arc::clone(pool),
            Some(_) | None => {
                let capacity = (sets.checked_next_power_of_two())
                    .ok_or(VulkanDrawError::too_large(CountedValue::DescriptorSets))?;
                let count = (u32::try_from(capacity.get()).and_then(NonZeroU32::try_from))
                    .map_err(VulkanDrawError::range(CountedValue::DescriptorSets))?;
                let pool = DescriptorPool::new(&self.layout, count)
                    .map_err(VulkanDrawError::at(BackendStep::BindFrameData))?;
                self.pool = Some((Arc::clone(&pool), capacity));
                pool
            }
        };
        Ok(ReservedSets {
            unallocated: Some((pool, sets)),
        })
    }
}

impl ReservedSets {
    pub(crate) fn allocate(&mut self) -> Result<DescriptorSet, VulkanDrawError> {
        let (pool, left) =
            (self.unallocated.as_ref()).ok_or(VulkanDrawError::UnreservedDescriptorSet)?;
        let set = (pool.allocate()).map_err(VulkanDrawError::at(BackendStep::BindFrameData))?;
        self.unallocated = NonZeroUsize::new(left.get() - 1).map(|left| (Arc::clone(pool), left));
        Ok(set)
    }
}

#[cfg(test)]
mod tests;
