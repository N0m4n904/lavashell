// SPDX-License-Identifier: GPL-3.0-only
use crate::commands::FOREIGN;
use crate::image_memory::{AllocationCandidates, ImageMemory, Sharing};
use crate::memory_type::{MemoryNeeds, find_memory_type};
use crate::{Device, Error, Image, ImageFormat, ImageState, QueueFamily, ResidentImage};
use ash::vk;
use lavashell_enum_values::enum_with_values;
use std::ffi::CStr;
use std::num::NonZeroU64;
use std::sync::Arc;

enum_with_values! {
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum ForeignSampling {
        ReportedFormat,
        ExternalFormat,
    }

    pub(crate) const ALL;
}

#[derive(Clone, Copy, Debug)]
pub struct ForeignFormat {
    pub format: vk::Format,
    pub external_format: Option<NonZeroU64>,
    pub features: vk::FormatFeatureFlags,
    pub components: vk::ComponentMapping,
    pub model: vk::SamplerYcbcrModelConversion,
    pub range: vk::SamplerYcbcrRange,
    pub chroma_offsets: [vk::ChromaLocation; 2],
}

#[derive(Clone, Copy, Debug)]
pub struct ForeignMemoryDescription {
    pub allocation_size: vk::DeviceSize,
    pub memory_type_bits: u32,
    pub extent: vk::Extent2D,
    pub format: ForeignFormat,
}

#[derive(Clone, Copy, Debug)]
pub struct ImportableForeign {
    sampling: ForeignSampling,
}

impl ForeignMemoryDescription {
    pub fn importable(&self, sampling: ForeignSampling) -> Result<ImportableForeign, Error> {
        self.image_format(sampling)
            .map(|_| ImportableForeign { sampling })
    }

    fn image_format(&self, sampling: ForeignSampling) -> Result<ForeignImageFormat, Error> {
        if self.memory_type_bits == 0 {
            return Err(Error::ForeignWithoutMemoryType);
        }
        match sampling {
            ForeignSampling::ReportedFormat if self.format.format == vk::Format::UNDEFINED => {
                Err(Error::ForeignWithoutFormat)
            }
            ForeignSampling::ReportedFormat => Ok(ForeignImageFormat::Known(self.format.format)),
            ForeignSampling::ExternalFormat => (self.format.external_format)
                .map(ForeignImageFormat::External)
                .ok_or(Error::ForeignWithoutExternalFormat),
        }
    }
}

#[derive(Clone, Copy)]
enum ForeignImageFormat {
    Known(vk::Format),
    External(NonZeroU64),
}

/// # Safety
/// The structure chained by `memory_chain` imports one live allocation through `HANDLE_TYPE`. The fields of
/// `description` describe that allocation as the driver reports it: the allocation size is the size an import of it
/// allocates, and the memory type bits contain only memory types an import of it may allocate from. Every chained
/// structure lives through the call that receives the chain. For every handle type and for every device and usage
/// that `admits_import` admits, that allocation size and every memory type in the memory type bits satisfy the memory
/// requirements of the image that [`Image`] creates for the import with the extent and format of `description` and
/// that usage: the size is at least the size the image requires, and the image allows each of those memory types.
/// When `HANDLE_TYPE` imports only into an image identical to the one its allocation is dedicated to, `admits_import`
/// is true only for a device on the physical device and driver that image was created on and for the usage it was
/// created with, and that image has the extent and format of `description` and every other parameter as [`Image`]
/// creates the imported image.
pub unsafe trait ForeignMemory {
    const EXTENSIONS: &'static [&'static CStr];
    const HANDLE_TYPE: vk::ExternalMemoryHandleTypeFlags;

    fn description(&self) -> &ForeignMemoryDescription;

    fn admits_import(&self, importer: &Device, usage: vk::ImageUsageFlags) -> bool;

    fn memory_chain(
        &self,
        info: vk::MemoryAllocateInfo<'_>,
        allocate: impl FnOnce(&vk::MemoryAllocateInfo<'_>) -> Result<vk::DeviceMemory, Error>,
    ) -> Result<vk::DeviceMemory, Error>;
}

struct Imported<'a, M> {
    memory: &'a M,
    external_format: Option<NonZeroU64>,
}

impl ResidentImage {
    pub fn import_foreign<M: ForeignMemory>(
        device: &Arc<Device>,
        memory: &M,
        importable: &ImportableForeign,
        usage: vk::ImageUsageFlags,
        resting: vk::ImageLayout,
    ) -> Result<Self, Error> {
        if !memory.admits_import(device, usage) {
            return Err(Error::ForeignImportRefused(usage));
        }
        let description = memory.description();
        let (format, external_format) = match description.image_format(importable.sampling)? {
            ForeignImageFormat::Known(format) => (ImageFormat::Known(format), None),
            ForeignImageFormat::External(_) if usage != vk::ImageUsageFlags::SAMPLED => {
                return Err(Error::ExternalFormatUsage(usage));
            }
            ForeignImageFormat::External(format) => (ImageFormat::External(format), Some(format)),
        };
        let imported = Imported {
            memory,
            external_format,
        };
        let image = Image::create(device, format, description.extent, usage, &imported)?;
        let resting = ImageState::new(resting, QueueFamily::Device);
        Ok(Self::found_in(Arc::new(image), resting, FOREIGN))
    }
}

// SAFETY: `ForeignMemory` binds the memory chain, the handle type, the allocation size, the memory type bits, the
// extent and the formats from its description to the imported allocation. `allocation` returns that allocation size,
// and a memory type among the described bits. `import_foreign` refuses every device and usage that `admits_import` does
// not admit, and for an admitted import the contract of `ForeignMemory` makes that size and memory type satisfy the
// memory requirements of the image `Image` creates, since it creates the image with the described extent and format,
// the admitted usage, and the handle type of the memory. `import_foreign` creates an image in a known format only in
// the described format. It creates an image in an external format only for sampling, and `image_chain` chains the
// described external format exactly for that image. For a handle type that imports only into an identical image, the
// contract of `ForeignMemory` makes an admitted import match the image the allocation is dedicated to.
unsafe impl<M: ForeignMemory> ImageMemory for Imported<'_, M> {
    fn sharing(&self) -> Sharing {
        Sharing::Import(M::HANDLE_TYPE)
    }

    fn required_extensions(&self) -> &'static [&'static CStr] {
        M::EXTENSIONS
    }

    fn allocation_candidates(
        &self,
        device: &Device,
        _foreign_memory_reports_its_requirements: impl FnOnce() -> vk::MemoryRequirements,
    ) -> Result<AllocationCandidates, Error> {
        let description = self.memory.description();
        let allowed_types = description.memory_type_bits;
        let needs = MemoryNeeds::preferring_device_local(vk::MemoryPropertyFlags::empty());
        let memory_types = find_memory_type(device, allowed_types, needs)
            .into_iter()
            .collect();
        Ok(AllocationCandidates {
            size: description.allocation_size,
            memory_types,
        })
    }

    fn memory_chain(
        &self,
        info: vk::MemoryAllocateInfo<'_>,
        allocate: impl FnOnce(&vk::MemoryAllocateInfo<'_>) -> Result<vk::DeviceMemory, Error>,
    ) -> Result<vk::DeviceMemory, Error> {
        self.memory.memory_chain(info, allocate)
    }

    fn image_chain(
        &self,
        info: vk::ImageCreateInfo<'_>,
        create: impl FnOnce(&vk::ImageCreateInfo<'_>) -> Result<vk::Image, Error>,
    ) -> Result<vk::Image, Error> {
        match self.external_format {
            None => create(&info),
            Some(format) => {
                let mut external =
                    vk::ExternalFormatANDROID::default().external_format(format.get());
                create(&info.push_next(&mut external))
            }
        }
    }
}
