// SPDX-License-Identifier: GPL-3.0-only
use crate::{Device, Error};
use ash::vk;
use std::ffi::CStr;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Allocation {
    pub size: vk::DeviceSize,
    pub memory_type: u32,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct AllocationCandidates {
    pub size: vk::DeviceSize,
    pub memory_types: Vec<u32>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Sharing {
    Private,
    Export(vk::ExternalMemoryHandleTypeFlags),
    Import(vk::ExternalMemoryHandleTypeFlags),
}

impl Sharing {
    pub(crate) fn handle_type(self) -> Option<vk::ExternalMemoryHandleTypeFlags> {
        match self {
            Self::Private => None,
            Self::Export(handle_type) | Self::Import(handle_type) => Some(handle_type),
        }
    }

    pub(crate) fn required_features(self) -> vk::ExternalMemoryFeatureFlags {
        match self {
            Self::Private => vk::ExternalMemoryFeatureFlags::empty(),
            Self::Export(_) => vk::ExternalMemoryFeatureFlags::EXPORTABLE,
            Self::Import(_) => vk::ExternalMemoryFeatureFlags::IMPORTABLE,
        }
    }
}

/// # Safety
/// For [`Sharing::Import`], the structure chained by `memory_chain` imports one live allocation of that handle type.
/// `allocation_candidates` returns the size of that allocation and the single memory type that the driver reports for
/// it. For non-import backings, every memory type in `allocation_candidates` is allowed by the image's requirements.
/// For an image in an external format, `image_chain` chains the external format that the driver reports for the
/// allocation. When `tiling` returns a tiling other than `vk::ImageTiling::OPTIMAL`, the implementer has verified
/// format, extent, usage, tiling and handle-type support on the physical device, and `image_chain` chains every tiling
/// structure the specification requires (for `vk::ImageTiling::DRM_FORMAT_MODIFIER_EXT`, a modifier list or explicit
/// modifier layout). Every chained structure lives through the call that receives the chain.
pub(crate) unsafe trait ImageMemory {
    fn sharing(&self) -> Sharing;

    fn tiling(&self) -> vk::ImageTiling {
        vk::ImageTiling::OPTIMAL
    }

    fn required_extensions(&self) -> &'static [&'static CStr];

    fn allocation_candidates(
        &self,
        device: &Device,
        requirements: impl FnOnce() -> vk::MemoryRequirements,
    ) -> Result<AllocationCandidates, Error>;

    fn memory_chain(
        &self,
        info: vk::MemoryAllocateInfo<'_>,
        allocate: impl FnOnce(&vk::MemoryAllocateInfo<'_>) -> Result<vk::DeviceMemory, Error>,
    ) -> Result<vk::DeviceMemory, Error>;

    fn image_chain(
        &self,
        info: vk::ImageCreateInfo<'_>,
        create: impl FnOnce(&vk::ImageCreateInfo<'_>) -> Result<vk::Image, Error>,
    ) -> Result<vk::Image, Error> {
        create(&info)
    }
}
