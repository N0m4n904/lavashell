// SPDX-License-Identifier: GPL-3.0-only
mod batch;

use crate::error::next_step_after;
use crate::{Buffer, Device, ImageView, Sampler, ShaderStages};
use ash::vk;
use lavashell_enum_values::enum_with_values;
use lavashell_error_chain::next_step::{NamesNextStep, NextStep};
use std::collections::BTreeMap;
use std::num::{NonZeroU32, NonZeroU64};
use std::sync::Arc;

enum_with_values! {
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum DescriptorKind {
        StorageBuffer,
        SampledImage,
        Sampler,
        CombinedImageSampler,
    }

    pub(crate) const ALL;
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SampledLayout {
    ShaderReadOnly,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DescriptorBinding {
    pub binding: u32,
    pub kind: DescriptorKind,
    pub stages: ShaderStages,
}

#[derive(Debug, thiserror::Error)]
pub enum DescriptorError {
    #[error("the set layout declares binding {0} twice")]
    DuplicateBinding(u32),
    #[error("cannot create a descriptor set layout")]
    CreateLayout(#[source] vk::Result),
    #[error("cannot create a descriptor pool")]
    CreatePool(#[source] vk::Result),
    #[error("cannot reset a descriptor pool")]
    ResetPool(#[source] vk::Result),
    #[error("cannot reset a descriptor pool while sets allocated from it are still live")]
    PoolInUse,
    #[error("cannot allocate a descriptor set")]
    Allocate(#[source] vk::Result),
    #[error("the driver allocated no descriptor set")]
    NoSet,
    #[error("the set layout lacks binding {binding} of {kind:?}")]
    Binding { binding: u32, kind: DescriptorKind },
    #[error(
        "a storage buffer of {size} bytes is larger than the {maximum} bytes that the device binds"
    )]
    StorageRange { size: NonZeroU64, maximum: u32 },
    #[error(
        "the view written to binding {0} does not convert as an immutable sampler of the binding does"
    )]
    Conversion(u32),
    #[error("binding {0} declares a combined image sampler without its immutable sampler")]
    CombinedWithoutSampler(u32),
    #[error("a pool of {sets} sets holds more descriptors of one type than 32 bits count")]
    PoolSize { sets: NonZeroU32 },
}

// https://registry.khronos.org/vulkan/specs/latest/html/vkspec.html#VkImageAspectFlagBits
const MOST_PLANES_OF_A_FORMAT: u32 = 3;

pub struct ImmutablySampled {
    pub binding: u32,
    pub stages: ShaderStages,
    pub sampler: Arc<Sampler>,
}

pub struct DescriptorSetLayout {
    device: Arc<Device>,
    handle: vk::DescriptorSetLayout,
    bindings: BTreeMap<u32, (DescriptorKind, ShaderStages)>,
    immutable_sampler: Option<Arc<Sampler>>,
}

struct DescriptorPoolHandle {
    raw: vk::DescriptorPool,
    layout: Arc<DescriptorSetLayout>,
}

pub struct DescriptorPool {
    handle: Arc<DescriptorPoolHandle>,
}

pub struct DescriptorSet {
    handle: vk::DescriptorSet,
    pool: Arc<DescriptorPoolHandle>,
    resources: BTreeMap<u32, DescriptorResource>,
}

pub(crate) enum DescriptorResource {
    Buffer(Arc<Buffer>),
    Image(Arc<ImageView>, SampledLayout),
    Sampler { _kept_alive: Arc<Sampler> },
}

impl DescriptorKind {
    const fn descriptor_type(self) -> vk::DescriptorType {
        match self {
            Self::StorageBuffer => vk::DescriptorType::STORAGE_BUFFER,
            Self::SampledImage => vk::DescriptorType::SAMPLED_IMAGE,
            Self::Sampler => vk::DescriptorType::SAMPLER,
            Self::CombinedImageSampler => vk::DescriptorType::COMBINED_IMAGE_SAMPLER,
        }
    }

    const fn descriptors_per_binding(self) -> u32 {
        match self {
            Self::StorageBuffer | Self::SampledImage | Self::Sampler => 1,
            Self::CombinedImageSampler => MOST_PLANES_OF_A_FORMAT,
        }
    }

    pub(crate) const fn limits(self, limits: &vk::PhysicalDeviceLimits) -> Option<(u32, u32)> {
        match self {
            Self::StorageBuffer => Some((
                limits.max_per_stage_descriptor_storage_buffers,
                limits.max_descriptor_set_storage_buffers,
            )),
            Self::SampledImage => Some((
                limits.max_per_stage_descriptor_sampled_images,
                limits.max_descriptor_set_sampled_images,
            )),
            Self::Sampler => Some((
                limits.max_per_stage_descriptor_samplers,
                limits.max_descriptor_set_samplers,
            )),
            Self::CombinedImageSampler => None,
        }
    }

    pub(crate) fn counts_against(self, limited: Self) -> bool {
        self == limited
            || (self == Self::CombinedImageSampler
                && matches!(limited, Self::SampledImage | Self::Sampler))
    }
}

impl SampledLayout {
    pub(crate) const fn layout(self) -> vk::ImageLayout {
        match self {
            Self::ShaderReadOnly => vk::ImageLayout::SHADER_READ_ONLY_OPTIMAL,
        }
    }
}

impl DescriptorSetLayout {
    pub fn new(
        device: &Arc<Device>,
        bindings: &[DescriptorBinding],
    ) -> Result<Arc<Self>, DescriptorError> {
        Self::create(device, bindings, None)
    }

    pub fn with_immutable_sampler(
        bindings: &[DescriptorBinding],
        combined: &ImmutablySampled,
    ) -> Result<Arc<Self>, DescriptorError> {
        Self::create(combined.sampler.device(), bindings, Some(combined))
    }

    fn create(
        device: &Arc<Device>,
        bindings: &[DescriptorBinding],
        combined: Option<&ImmutablySampled>,
    ) -> Result<Arc<Self>, DescriptorError> {
        if let Some(unsampled) =
            (bindings.iter()).find(|binding| binding.kind == DescriptorKind::CombinedImageSampler)
        {
            return Err(DescriptorError::CombinedWithoutSampler(unsampled.binding));
        }
        let combined_binding = combined.map(|combined| DescriptorBinding {
            binding: combined.binding,
            kind: DescriptorKind::CombinedImageSampler,
            stages: combined.stages,
        });
        let every_binding = bindings.iter().chain(&combined_binding);
        let mut declared = BTreeMap::new();
        if let Some(twice) = every_binding.clone().find(|binding| {
            declared
                .insert(binding.binding, (binding.kind, binding.stages))
                .is_some()
        }) {
            return Err(DescriptorError::DuplicateBinding(twice.binding));
        }
        let immutable = combined.map(|combined| (combined.binding, [combined.sampler.handle()]));
        let vulkan_bindings = (declared.iter())
            .map(|(&binding, &(kind, stages))| {
                let described = vk::DescriptorSetLayoutBinding::default()
                    .binding(binding)
                    .descriptor_type(kind.descriptor_type())
                    .descriptor_count(1)
                    .stage_flags(stages.flags());
                match &immutable {
                    Some((sampled, samplers)) if *sampled == binding => {
                        described.immutable_samplers(samplers)
                    }
                    Some(_) | None => described,
                }
            })
            .collect::<Vec<_>>();
        let info = vk::DescriptorSetLayoutCreateInfo::default().bindings(&vulkan_bindings);
        // SAFETY: ash 0.38 offers vkCreateDescriptorSetLayout only as an unsafe function. The device exists as long as
        // its `Arc`, and an immutable sampler belongs to it. Each binding number appears once, and each binding has one
        // descriptor. Only the combined image sampler has an immutable sampler, which the layout keeps alive.
        let handle = unsafe { device.ash().create_descriptor_set_layout(&info, None) }
            .map_err(DescriptorError::CreateLayout)?;
        Ok(Arc::new(Self {
            device: device.clone(),
            handle,
            bindings: declared,
            immutable_sampler: combined.map(|combined| Arc::clone(&combined.sampler)),
        }))
    }

    #[must_use]
    pub fn handle(&self) -> vk::DescriptorSetLayout {
        self.handle
    }

    #[must_use]
    pub fn device(&self) -> &Arc<Device> {
        &self.device
    }

    fn converts_as(&self, view: &ImageView) -> bool {
        let Some(immutable) = &self.immutable_sampler else {
            return false;
        };
        match (immutable.conversion(), view.conversion()) {
            (None, None) => true,
            (Some(immutable), Some(viewed)) => immutable.key() == viewed.key(),
            (None, Some(_)) | (Some(_), None) => false,
        }
    }

    pub(crate) fn binding(&self, binding: u32) -> Option<(DescriptorKind, ShaderStages)> {
        self.bindings.get(&binding).copied()
    }

    pub(crate) fn bindings(&self) -> impl Iterator<Item = (DescriptorKind, ShaderStages)> + '_ {
        self.bindings.values().copied()
    }

    fn pool_sizes(&self, sets: NonZeroU32) -> Result<Vec<vk::DescriptorPoolSize>, DescriptorError> {
        let descriptors = |kind: DescriptorKind| {
            (self.bindings())
                .filter(|&(declared, _)| declared == kind)
                .try_fold(0_u32, |count, _| {
                    count.checked_add(kind.descriptors_per_binding())
                })
                .and_then(|per_set| per_set.checked_mul(sets.get()))
                .ok_or(DescriptorError::PoolSize { sets })
        };
        (DescriptorKind::ALL.into_iter())
            .filter_map(|kind| match descriptors(kind) {
                Ok(0) => None,
                counted => Some(counted.map(|count| {
                    vk::DescriptorPoolSize::default()
                        .ty(kind.descriptor_type())
                        .descriptor_count(count)
                })),
            })
            .collect()
    }
}

impl Drop for DescriptorSetLayout {
    fn drop(&mut self) {
        // SAFETY: ash 0.38 offers vkDestroyDescriptorSetLayout only as an unsafe function. The layout belongs to the
        // device. Pools and pipeline layouts made from it have an `Arc` of it.
        unsafe {
            (self.device.ash()).destroy_descriptor_set_layout(self.handle, None);
        };
    }
}

impl Drop for DescriptorPoolHandle {
    fn drop(&mut self) {
        // SAFETY: ash 0.38 offers vkDestroyDescriptorPool only as an unsafe function. The pool belongs to the device.
        // The owning `DescriptorPool` and every `DescriptorSet` allocated from it hold an `Arc` of this handle, so
        // no set or pending command buffer referencing it remains when it drops.
        unsafe { (self.layout.device.ash()).destroy_descriptor_pool(self.raw, None) };
    }
}

impl DescriptorPool {
    pub fn new(
        layout: &Arc<DescriptorSetLayout>,
        sets: NonZeroU32,
    ) -> Result<Self, DescriptorError> {
        let sizes = layout.pool_sizes(sets)?;
        let info = vk::DescriptorPoolCreateInfo::default()
            .max_sets(sets.get())
            .pool_sizes(&sizes);
        let device = &layout.device;
        // SAFETY: ash 0.38 offers vkCreateDescriptorPool only as an unsafe function. The device exists as long as the
        // `Arc` of the layout. The pool has room for `sets` sets, which is above zero, with every binding of the layout
        // once per set, and a combined image sampler as often as the most planes a sampler conversion can take.
        let raw = unsafe { device.ash().create_descriptor_pool(&info, None) }
            .map_err(DescriptorError::CreatePool)?;
        Ok(Self {
            handle: Arc::new(DescriptorPoolHandle {
                raw,
                layout: layout.clone(),
            }),
        })
    }

    pub fn allocate(&mut self) -> Result<DescriptorSet, DescriptorError> {
        let layouts = [self.handle.layout.handle];
        let info = vk::DescriptorSetAllocateInfo::default()
            .descriptor_pool(self.handle.raw)
            .set_layouts(&layouts);
        // SAFETY: ash 0.38 offers vkAllocateDescriptorSets only as an unsafe function. The pool and its layout belong
        // to the live device. `&mut self` grants exclusive access to the pool, satisfying Vulkan external
        // synchronization on the pool, and no per-set free runs from `DescriptorSet::drop`.
        let sets = unsafe {
            self.handle
                .layout
                .device
                .ash()
                .allocate_descriptor_sets(&info)
        };
        let handle = (sets.map_err(DescriptorError::Allocate)?.first().copied())
            .ok_or(DescriptorError::NoSet)?;
        Ok(DescriptorSet {
            handle,
            pool: Arc::clone(&self.handle),
            resources: BTreeMap::new(),
        })
    }

    pub fn reset(&mut self) -> Result<(), DescriptorError> {
        let Some(pool) = Arc::get_mut(&mut self.handle) else {
            return Err(DescriptorError::PoolInUse);
        };
        // SAFETY: ash 0.38 offers vkResetDescriptorPool only as an unsafe function. The pool belongs to the live
        // device. `&mut self` provides external synchronization on the pool, and `Arc::get_mut` guarantees that
        // every `DescriptorSet` allocated from this pool has already dropped (including every pending submission that
        // bound one).
        unsafe {
            pool.layout
                .device
                .ash()
                .reset_descriptor_pool(pool.raw, vk::DescriptorPoolResetFlags::empty())
        }
        .map_err(DescriptorError::ResetPool)
    }

    #[must_use]
    pub fn handle(&self) -> vk::DescriptorPool {
        self.handle.raw
    }
}

impl DescriptorSet {
    #[must_use]
    pub fn handle(&self) -> vk::DescriptorSet {
        self.handle
    }

    #[must_use]
    pub fn layout(&self) -> &Arc<DescriptorSetLayout> {
        &self.pool.layout
    }

    pub(crate) fn resources(&self) -> &BTreeMap<u32, DescriptorResource> {
        &self.resources
    }

    pub(crate) fn unwritten_binding(&self) -> Option<u32> {
        (self.pool.layout.bindings.keys())
            .find(|binding| !self.resources.contains_key(binding))
            .copied()
    }
}

impl NamesNextStep for DescriptorError {
    fn next_step(&self) -> NextStep {
        match self {
            Self::CreateLayout(result)
            | Self::CreatePool(result)
            | Self::ResetPool(result)
            | Self::Allocate(result) => next_step_after(*result),
            Self::NoSet => NextStep::UpdateGraphicsDriver,
            Self::PoolInUse
            | Self::DuplicateBinding(_)
            | Self::Binding { .. }
            | Self::StorageRange { .. }
            | Self::Conversion(_)
            | Self::CombinedWithoutSampler(_)
            | Self::PoolSize { .. } => NextStep::ReportTheFailure,
        }
    }
}
