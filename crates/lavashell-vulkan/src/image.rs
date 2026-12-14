// SPDX-License-Identifier: GPL-3.0-only
use crate::export::ExportableImage;
use crate::image_memory::{Allocation, AllocationCandidates, ImageMemory, Sharing};
use crate::image_support::check_support;
use crate::memory_type::{MemoryNeeds, allocate_from_memory_types, memory_types_for_device};
use crate::ownership::KeepAlive;
use crate::swapchain::SwapchainHandle;
use crate::{Device, Error, ExtensionSet, OpaqueFdExport};
use ash::vk;
use std::ffi::CStr;
use std::num::NonZeroU64;
use std::os::fd::{AsRawFd, IntoRawFd};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ImageDescription {
    pub format: vk::Format,
    pub extent: vk::Extent2D,
    pub usage: vk::ImageUsageFlags,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ImageFormat {
    Known(vk::Format),
    External(NonZeroU64),
}

pub(crate) const OPAQUE_FD_EXTENSIONS: &[&CStr] = &[ash::khr::external_memory_fd::NAME];

struct DevicePreferred;

struct Exported;

pub struct Image {
    raw: vk::Image,
    device: Arc<Device>,
    _owner: Owner,
    format: ImageFormat,
    extent: vk::Extent2D,
    usage: vk::ImageUsageFlags,
    render_target_claims: AtomicUsize,
}

enum Owner {
    Allocation {
        _handle: ImageHandle,
        _memory: Memory,
    },
    Swapchain {
        _handle: Arc<SwapchainHandle>,
    },
    Host {
        _keep_alive: KeepAlive,
    },
}

struct ImageHandle {
    device: Arc<Device>,
    raw: vk::Image,
}

struct Memory {
    device: Arc<Device>,
    handle: vk::DeviceMemory,
    allocation: Allocation,
}

impl Image {
    pub fn new(device: &Arc<Device>, description: &ImageDescription) -> Result<Arc<Self>, Error> {
        Self::create_described(device, description, &DevicePreferred).map(Arc::new)
    }

    pub fn exportable(
        device: &Arc<Device>,
        description: &ImageDescription,
    ) -> Result<ExportableImage, Error> {
        let (image, memory, allocation) = Self::allocate(
            device,
            ImageFormat::Known(description.format),
            description.extent,
            description.usage,
            &Exported,
        )?;
        Ok(ExportableImage::new(
            image,
            *description,
            memory,
            allocation,
        ))
    }

    pub fn import(device: &Arc<Device>, export: &OpaqueFdExport) -> Result<Arc<Self>, Error> {
        (device.physical_device().identity()?).require_exporter(export.exporter())?;
        Self::create_described(device, &export.description(), export).map(Arc::new)
    }

    fn create_described(
        device: &Arc<Device>,
        description: &ImageDescription,
        backing: &impl ImageMemory,
    ) -> Result<Self, Error> {
        let format = ImageFormat::Known(description.format);
        Self::create(
            device,
            format,
            description.extent,
            description.usage,
            backing,
        )
    }

    pub(crate) fn create(
        device: &Arc<Device>,
        format: ImageFormat,
        extent: vk::Extent2D,
        usage: vk::ImageUsageFlags,
        backing: &impl ImageMemory,
    ) -> Result<Self, Error> {
        Self::allocate(device, format, extent, usage, backing).map(|(image, ..)| image)
    }

    pub(crate) fn of_swapchain(
        owner: &Arc<SwapchainHandle>,
        raw: vk::Image,
        format: vk::Format,
        extent: vk::Extent2D,
        usage: vk::ImageUsageFlags,
    ) -> Self {
        Self {
            raw,
            device: owner.device().clone(),
            _owner: Owner::Swapchain {
                _handle: owner.clone(),
            },
            format: ImageFormat::Known(format),
            extent,
            usage,
            render_target_claims: AtomicUsize::new(0),
        }
    }

    pub(crate) fn of_host(
        device: &Arc<Device>,
        raw: vk::Image,
        description: &ImageDescription,
        keep_alive: KeepAlive,
    ) -> Self {
        Self {
            raw,
            device: device.clone(),
            _owner: Owner::Host {
                _keep_alive: keep_alive,
            },
            format: ImageFormat::Known(description.format),
            extent: description.extent,
            usage: description.usage,
            render_target_claims: AtomicUsize::new(0),
        }
    }

    pub(crate) fn allocate(
        device: &Arc<Device>,
        format: ImageFormat,
        extent: vk::Extent2D,
        usage: vk::ImageUsageFlags,
        backing: &impl ImageMemory,
    ) -> Result<(Self, vk::DeviceMemory, Allocation), Error> {
        device.require(backing.required_extensions())?;
        let sharing = backing.sharing();
        let tiling = backing.tiling();
        let mut info = image_info(extent, usage).tiling(tiling);
        match format {
            ImageFormat::Known(format) => {
                if tiling == vk::ImageTiling::OPTIMAL {
                    check_support(device, format, extent, usage, sharing)?;
                }
                info = info.format(format);
            }
            ImageFormat::External(_) => info = info.format(vk::Format::UNDEFINED),
        }
        let mut external_memory = vk::ExternalMemoryImageCreateInfo::default();
        if let Some(handle_type) = sharing.handle_type() {
            external_memory = external_memory.handle_types(handle_type);
            info = info.push_next(&mut external_memory);
        }
        let handle = backing.image_chain(info, |info| {
            // SAFETY: ash 0.38 offers vkCreateImage only as an unsafe function. The device is live through its `Arc`.
            // For a known format with `OPTIMAL` tiling, `check_support` found the format, usage, extent and handle
            // type of `info` supported. For any other tiling, the contract of `ImageMemory` requires that the
            // implementer verified support and chained the required tiling create-info. An external format is chained
            // by imported memory, and the contract of `ImageMemory` requires one that the driver reported for that
            // memory. The chain of `info` exists through the call.
            unsafe { device.ash().create_image(info, None) }.map_err(Error::CreateImage)
        })?;
        let image = ImageHandle {
            device: device.clone(),
            raw: handle,
        };
        let memory = Memory::allocate(&image, backing)?;
        // SAFETY: ash 0.38 offers vkBindImageMemory only as an unsafe function. The image and the memory belong to the
        // live device. The image has no memory bound yet. The memory is a dedicated allocation for the image that fits
        // the memory requirements of the image.
        unsafe { device.ash().bind_image_memory(handle, memory.handle, 0) }
            .map_err(Error::BindMemory)?;
        let (memory_handle, allocation) = (memory.handle, memory.allocation);
        let image = Self {
            raw: handle,
            device: device.clone(),
            _owner: Owner::Allocation {
                _handle: image,
                _memory: memory,
            },
            format,
            extent,
            usage,
            render_target_claims: AtomicUsize::new(0),
        };
        Ok((image, memory_handle, allocation))
    }

    #[must_use]
    pub fn handle(&self) -> vk::Image {
        self.raw
    }

    pub(crate) fn claim_for_render_target(&self) {
        let _earlier_claims = self.render_target_claims.fetch_add(1, Ordering::AcqRel);
    }

    pub(crate) fn release_render_target_claim(&self) {
        let _earlier_claims = self.render_target_claims.fetch_sub(1, Ordering::AcqRel);
    }

    pub(crate) fn render_target_claims(&self) -> usize {
        self.render_target_claims.load(Ordering::Acquire)
    }

    #[must_use]
    pub fn device(&self) -> &Arc<Device> {
        &self.device
    }

    #[must_use]
    pub fn format(&self) -> ImageFormat {
        self.format
    }

    pub fn extent(&self) -> vk::Extent2D {
        self.extent
    }

    pub(crate) fn require_usage(&self, required: vk::ImageUsageFlags) -> Result<(), Error> {
        require_usage(self.usage, required)
    }

    pub(crate) fn supports_usage(&self, required: vk::ImageUsageFlags) -> bool {
        self.usage.contains(required)
    }

    pub(crate) fn subresource_layers() -> vk::ImageSubresourceLayers {
        vk::ImageSubresourceLayers::default()
            .aspect_mask(vk::ImageAspectFlags::COLOR)
            .layer_count(1)
    }

    pub(crate) fn subresources() -> vk::ImageSubresourceRange {
        vk::ImageSubresourceRange::default()
            .aspect_mask(vk::ImageAspectFlags::COLOR)
            .level_count(1)
            .layer_count(1)
    }
}

impl Drop for ImageHandle {
    fn drop(&mut self) {
        // SAFETY: ash 0.38 offers vkDestroyImage only as an unsafe function. The image belongs to the live device.
        // Commands that use the image have an `Arc` of the `Image` until their submission completes.
        unsafe { self.device.ash().destroy_image(self.raw, None) };
    }
}

impl Memory {
    fn allocate(image: &ImageHandle, backing: &impl ImageMemory) -> Result<Self, Error> {
        let device = &image.device;
        let requirements = || {
            // SAFETY: The image belongs to the live device. ash 0.38 offers vkGetImageMemoryRequirements only as an
            // unsafe function.
            unsafe { device.ash().get_image_memory_requirements(image.raw) }
        };
        let candidates = backing.allocation_candidates(device, requirements)?;
        let (allocation, handle) = allocate_image_memory(&candidates, |memory_type| {
            let mut dedicated = vk::MemoryDedicatedAllocateInfo::default().image(image.raw);
            let info = vk::MemoryAllocateInfo::default()
                .allocation_size(candidates.size)
                .memory_type_index(memory_type)
                .push_next(&mut dedicated);
            backing.memory_chain(info, |info| {
                // SAFETY: ash 0.38 offers vkAllocateMemory only as an unsafe function. The allocation is
                // dedicated to the live image and fits the memory requirements of the image. An imported file
                // descriptor contains an allocation of this size and type, as recorded in its `OpaqueFdExport`.
                // Other imported memory has the size and the memory type that its
                // `ImageMemory::allocation_candidates` returned, which the contract of that trait binds to the
                // allocation.
                unsafe { device.ash().allocate_memory(info, None) }.map_err(Error::AllocateMemory)
            })
        })?;
        device.count_allocated(allocation.size);
        Ok(Self {
            device: device.clone(),
            handle,
            allocation,
        })
    }
}

impl Drop for Memory {
    fn drop(&mut self) {
        // SAFETY: ash 0.38 offers vkFreeMemory only as an unsafe function. The memory belongs to the live device. The
        // image bound to the memory is destroyed first, because `Owner::Allocation` declares the image handle before
        // the memory and Rust drops fields in that order. Nothing else uses the memory.
        unsafe { self.device.ash().free_memory(self.handle, None) };
        self.device.count_freed(self.allocation.size);
    }
}

// SAFETY: Nothing is imported or chained. Every returned memory type is one that `requirements` allows.
unsafe impl ImageMemory for DevicePreferred {
    fn sharing(&self) -> Sharing {
        Sharing::Private
    }

    fn required_extensions(&self) -> &'static [&'static CStr] {
        &[]
    }

    fn allocation_candidates(
        &self,
        device: &Device,
        requirements: impl FnOnce() -> vk::MemoryRequirements,
    ) -> Result<AllocationCandidates, Error> {
        let requirements = requirements();
        let needs = MemoryNeeds::preferring_device_local(vk::MemoryPropertyFlags::empty());
        Ok(AllocationCandidates {
            size: requirements.size,
            memory_types: memory_types_for_device(device, requirements.memory_type_bits, needs),
        })
    }

    fn memory_chain(
        &self,
        info: vk::MemoryAllocateInfo<'_>,
        allocate: impl FnOnce(&vk::MemoryAllocateInfo<'_>) -> Result<vk::DeviceMemory, Error>,
    ) -> Result<vk::DeviceMemory, Error> {
        allocate(&info)
    }
}

// SAFETY: The memory chain only asks the driver to make the allocation exportable. Nothing is imported.
unsafe impl ImageMemory for Exported {
    fn sharing(&self) -> Sharing {
        Sharing::Export(vk::ExternalMemoryHandleTypeFlags::OPAQUE_FD)
    }

    fn required_extensions(&self) -> &'static [&'static CStr] {
        OPAQUE_FD_EXTENSIONS
    }

    fn allocation_candidates(
        &self,
        device: &Device,
        requirements: impl FnOnce() -> vk::MemoryRequirements,
    ) -> Result<AllocationCandidates, Error> {
        DevicePreferred.allocation_candidates(device, requirements)
    }

    fn memory_chain(
        &self,
        info: vk::MemoryAllocateInfo<'_>,
        allocate: impl FnOnce(&vk::MemoryAllocateInfo<'_>) -> Result<vk::DeviceMemory, Error>,
    ) -> Result<vk::DeviceMemory, Error> {
        let mut export = vk::ExportMemoryAllocateInfo::default()
            .handle_types(vk::ExternalMemoryHandleTypeFlags::OPAQUE_FD);
        allocate(&info.push_next(&mut export))
    }
}

// SAFETY: The memory chain imports a duplicate of the descriptor that the driver exported as an opaque fd. `allocation`
// returns the size and memory type recorded at that export, after checking them against the requirements of the image.
unsafe impl ImageMemory for OpaqueFdExport {
    fn sharing(&self) -> Sharing {
        Sharing::Import(vk::ExternalMemoryHandleTypeFlags::OPAQUE_FD)
    }

    fn required_extensions(&self) -> &'static [&'static CStr] {
        Exported.required_extensions()
    }

    fn allocation_candidates(
        &self,
        _device: &Device,
        requirements: impl FnOnce() -> vk::MemoryRequirements,
    ) -> Result<AllocationCandidates, Error> {
        let allocation = self.allocation();
        let requirements = requirements();
        let type_allowed = (requirements.memory_type_bits)
            .checked_shr(allocation.memory_type)
            .is_some_and(|bits| bits & 1 == 1);
        if requirements.size <= allocation.size && type_allowed {
            Ok(AllocationCandidates {
                size: allocation.size,
                memory_types: vec![allocation.memory_type],
            })
        } else {
            Err(Error::ExportedMemoryMismatch)
        }
    }

    fn memory_chain(
        &self,
        info: vk::MemoryAllocateInfo<'_>,
        allocate: impl FnOnce(&vk::MemoryAllocateInfo<'_>) -> Result<vk::DeviceMemory, Error>,
    ) -> Result<vk::DeviceMemory, Error> {
        let duplicate = self.fd().try_clone().map_err(Error::DuplicateDescriptor)?;
        let mut import = vk::ImportMemoryFdInfoKHR::default()
            .handle_type(vk::ExternalMemoryHandleTypeFlags::OPAQUE_FD)
            .fd(duplicate.as_raw_fd());
        let memory = allocate(&info.push_next(&mut import))?;
        let _owned_by_the_driver = duplicate.into_raw_fd();
        Ok(memory)
    }
}

impl ImageDescription {
    pub(crate) fn require_usage(&self, required: vk::ImageUsageFlags) -> Result<(), Error> {
        require_usage(self.usage, required)
    }
}

fn require_usage(usage: vk::ImageUsageFlags, required: vk::ImageUsageFlags) -> Result<(), Error> {
    if usage.contains(required) {
        Ok(())
    } else {
        Err(Error::ImageUsage { required, usage })
    }
}

fn image_info(extent: vk::Extent2D, usage: vk::ImageUsageFlags) -> vk::ImageCreateInfo<'static> {
    vk::ImageCreateInfo::default()
        .image_type(vk::ImageType::TYPE_2D)
        .extent(extent.into())
        .mip_levels(1)
        .array_layers(1)
        .samples(vk::SampleCountFlags::TYPE_1)
        .tiling(vk::ImageTiling::OPTIMAL)
        .usage(usage)
        .sharing_mode(vk::SharingMode::EXCLUSIVE)
        .initial_layout(vk::ImageLayout::UNDEFINED)
}

fn allocate_image_memory<M>(
    candidates: &AllocationCandidates,
    mut allocate: impl FnMut(u32) -> Result<M, Error>,
) -> Result<(Allocation, M), Error> {
    let (memory_type, handle) = allocate_from_memory_types(
        &candidates.memory_types,
        || Error::NoMemoryType,
        |memory_type| allocate(memory_type).map(|handle| (memory_type, handle)),
        |failure| {
            matches!(
                failure,
                Error::AllocateMemory(vk::Result::ERROR_OUT_OF_DEVICE_MEMORY)
            )
        },
    )?;
    Ok((
        Allocation {
            size: candidates.size,
            memory_type,
        },
        handle,
    ))
}

#[cfg(test)]
mod tests;
