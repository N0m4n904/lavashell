// SPDX-License-Identifier: GPL-3.0-only
use crate::commands::FOREIGN;
use crate::error::next_step_after;
use crate::fd::exported_fd;
use crate::image_memory::{AllocationCandidates, ImageMemory, Sharing};
use crate::memory_type::{MemoryNeeds, memory_types_for_device};
use crate::{
    Device, Error, ExtensionSet, Image, ImageFormat, ImageState, PhysicalDevice, QueueFamily,
    ResidentImage,
};
use ash::vk;
use lavashell_error_chain::next_step::{NamesNextStep, NextStep};
use std::ffi::CStr;
use std::num::{NonZeroU8, NonZeroU32};
use std::os::fd::OwnedFd;
use std::sync::Arc;

// https://github.com/torvalds/linux/blob/v7.2/include/uapi/drm/drm_fourcc.h
pub const DRM_FORMAT_MOD_LINEAR: u64 = 0;

// https://github.com/torvalds/linux/blob/v7.2/include/uapi/drm/drm_mode.h
const MOST_DMA_BUF_PLANES: usize = 4;

const MEMORY_PLANES: [vk::ImageAspectFlags; MOST_DMA_BUF_PLANES] = [
    vk::ImageAspectFlags::MEMORY_PLANE_0_EXT,
    vk::ImageAspectFlags::MEMORY_PLANE_1_EXT,
    vk::ImageAspectFlags::MEMORY_PLANE_2_EXT,
    vk::ImageAspectFlags::MEMORY_PLANE_3_EXT,
];

pub const DMA_BUF_EXTENSIONS: [&CStr; 3] = [
    ash::khr::external_memory_fd::NAME,
    ash::ext::external_memory_dma_buf::NAME,
    ash::ext::image_drm_format_modifier::NAME,
];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DmaBufAccess {
    Cpu,
    Gpu,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DmaBufPlane {
    pub offset: u64,
    pub row_stride: NonZeroU32,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DmaBufLayout {
    pub modifier: u64,
    pub planes: Vec<DmaBufPlane>,
}

#[derive(Debug, thiserror::Error)]
pub enum DmaBufError {
    #[error("the device cannot allocate dma-buf images in {0:?}")]
    UnsupportedFormat(vk::Format),
    #[error("the image extent {0:?} is empty")]
    EmptyExtent(vk::Extent2D),
    #[error("the image extent {0:?} is larger than the device supports for dma-buf")]
    LargerThanDevice(vk::Extent2D),
    #[error("the device has no memory left to allocate the dma-buf image")]
    OutOfDeviceMemory,
    #[error("the driver reported a zero-byte allocation for the dma-buf image")]
    EmptyAllocation,
    #[error("cannot query the chosen DRM format modifier of the dma-buf image")]
    QueryModifier(#[source] vk::Result),
    #[error("the dma-buf plane count {0} is outside the 1..=4 planes supported")]
    InvalidPlaneCount(usize),
    #[error("the driver reported a dma-buf plane row stride of {0}, which does not fit NonZeroU32")]
    InvalidRowStride(u64),
    #[error("the driver chose modifier {0:#x}, which was not among the queried modifiers")]
    UnexpectedModifier(u64),
    #[error("cannot export the dma-buf file descriptor of the image")]
    ExportFd(#[source] vk::Result),
    #[error("the driver exported the dma-buf without a file descriptor")]
    MissingDescriptor,
    #[error(transparent)]
    Vulkan(#[from] Error),
}

impl NamesNextStep for DmaBufError {
    fn next_step(&self) -> NextStep {
        match self {
            Self::OutOfDeviceMemory => NextStep::FreeGpuMemory,
            Self::UnsupportedFormat(_) | Self::MissingDescriptor => NextStep::UpdateGraphicsDriver,
            Self::EmptyExtent(_)
            | Self::LargerThanDevice(_)
            | Self::EmptyAllocation
            | Self::InvalidPlaneCount(_)
            | Self::InvalidRowStride(_)
            | Self::UnexpectedModifier(_) => NextStep::ReportTheFailure,
            Self::QueryModifier(result) | Self::ExportFd(result) => next_step_after(*result),
            Self::Vulkan(error) => error.next_step(),
        }
    }
}

pub struct DmaBufPlan {
    device: Arc<Device>,
    format: vk::Format,
    extent: vk::Extent2D,
    usage: vk::ImageUsageFlags,
    access: DmaBufAccess,
    usable: Vec<UsableModifier>,
}

impl DmaBufPlan {
    pub fn resolve(
        device: &Arc<Device>,
        format: vk::Format,
        extent: vk::Extent2D,
        usage: vk::ImageUsageFlags,
        access: DmaBufAccess,
        allowed_modifiers: Option<&[u64]>,
    ) -> Result<Self, DmaBufError> {
        device.require(&DMA_BUF_EXTENSIONS)?;
        let physical = device.physical_device();
        physical.require_version(vk::API_VERSION_1_1)?;
        let usable =
            usable_export_modifiers(&physical, format, extent, usage, access, allowed_modifiers)?;
        Ok(Self {
            device: Arc::clone(device),
            format,
            extent,
            usage,
            access,
            usable,
        })
    }

    pub fn modifiers(&self) -> impl Iterator<Item = u64> + '_ {
        self.usable.iter().map(|entry| entry.modifier)
    }

    fn allocate_one(&self) -> Result<DmaBufBuffer, DmaBufError> {
        let candidates: Vec<u64> = self.modifiers().collect();
        self.allocate_with_candidates(&candidates)
    }

    pub fn allocate_set(&self, count: NonZeroU8) -> Result<(u64, Vec<DmaBufBuffer>), DmaBufError> {
        let total = usize::from(count.get());
        let mut buffers = Vec::with_capacity(total);
        let first = self.allocate_one()?;
        let modifier = first.layout().modifier;
        buffers.push(first);
        let locked = [modifier];
        for _ in 1..total {
            buffers.push(self.allocate_with_candidates(&locked)?);
        }
        Ok((modifier, buffers))
    }

    fn allocate_with_candidates(&self, candidates: &[u64]) -> Result<DmaBufBuffer, DmaBufError> {
        let backing = DmaBufExportBacking {
            modifiers: candidates,
            access: self.access,
        };
        let (image, memory, allocation) = Image::allocate(
            &self.device,
            ImageFormat::Known(self.format),
            self.extent,
            self.usage,
            &backing,
        )
        .map_err(map_allocation_error)?;
        if allocation.size == 0 {
            return Err(DmaBufError::EmptyAllocation);
        }
        let image = Arc::new(image);
        let modifier = query_image_modifier(&self.device, image.handle())?;
        let plane_count = self
            .usable
            .iter()
            .find(|entry| entry.modifier == modifier)
            .map(|entry| entry.plane_count)
            .ok_or(DmaBufError::UnexpectedModifier(modifier))?;
        let planes = query_plane_layouts(&self.device, image.handle(), plane_count)?;
        Ok(DmaBufBuffer {
            image,
            memory,
            layout: DmaBufLayout { modifier, planes },
        })
    }
}

pub struct DmaBufBuffer {
    image: Arc<Image>,
    memory: vk::DeviceMemory,
    layout: DmaBufLayout,
}

struct DmaBufExportBacking<'a> {
    modifiers: &'a [u64],
    access: DmaBufAccess,
}

impl DmaBufBuffer {
    pub fn export_fd(&self) -> Result<OwnedFd, DmaBufError> {
        let device = self.image.device();
        let functions =
            ash::khr::external_memory_fd::Device::new(device.instance().ash(), device.ash());
        let info = vk::MemoryGetFdInfoKHR::default()
            .memory(self.memory)
            .handle_type(vk::ExternalMemoryHandleTypeFlags::DMA_BUF_EXT);
        // SAFETY: ash 0.38 offers vkGetMemoryFdKHR only as an unsafe function. `DmaBufPlan::resolve` required the
        // external memory fd and dma-buf extensions, and `self.memory` is kept live by `self.image` and was allocated
        // exportable with `DMA_BUF_EXT`.
        let raw = unsafe { functions.get_memory_fd(&info) }.map_err(DmaBufError::ExportFd)?;
        // SAFETY: `raw` is a fresh file descriptor returned by Vulkan exclusively to this caller.
        unsafe { exported_fd(raw) }.ok_or(DmaBufError::MissingDescriptor)
    }

    #[must_use]
    pub fn layout(&self) -> &DmaBufLayout {
        &self.layout
    }

    #[must_use]
    pub fn resident(&self, resting: vk::ImageLayout) -> ResidentImage {
        ResidentImage::found_in(
            Arc::clone(&self.image),
            ImageState::new(resting, QueueFamily::Device),
            FOREIGN,
        )
    }
}

struct UsableModifier {
    modifier: u64,
    plane_count: usize,
}

fn usable_export_modifiers(
    physical: &PhysicalDevice<'_>,
    format: vk::Format,
    extent: vk::Extent2D,
    usage: vk::ImageUsageFlags,
    access: DmaBufAccess,
    allowed_modifiers: Option<&[u64]>,
) -> Result<Vec<UsableModifier>, DmaBufError> {
    if extent.width == 0 || extent.height == 0 {
        return Err(DmaBufError::EmptyExtent(extent));
    }
    let required_features = required_format_features(usage);
    let properties = query_format_modifiers(physical, format);
    let mut any_supported = false;
    let mut usable = Vec::new();
    for entry in properties {
        let Ok(plane_count) = usize::try_from(entry.drm_format_modifier_plane_count) else {
            continue;
        };
        if plane_count == 0 || plane_count > MOST_DMA_BUF_PLANES {
            continue;
        }
        if access == DmaBufAccess::Cpu
            && (entry.drm_format_modifier != DRM_FORMAT_MOD_LINEAR || plane_count != 1)
        {
            continue;
        }
        if let Some(allowed) = allowed_modifiers
            && !allowed.contains(&entry.drm_format_modifier)
        {
            continue;
        }
        if !entry
            .drm_format_modifier_tiling_features
            .contains(required_features)
        {
            continue;
        }
        let Some(max_extent) =
            probe_modifier_support(physical, format, usage, entry.drm_format_modifier)
        else {
            continue;
        };
        any_supported = true;
        if extent.width <= max_extent.width && extent.height <= max_extent.height {
            usable.push(UsableModifier {
                modifier: entry.drm_format_modifier,
                plane_count,
            });
        }
    }
    if !any_supported {
        return Err(DmaBufError::UnsupportedFormat(format));
    }
    if usable.is_empty() {
        return Err(DmaBufError::LargerThanDevice(extent));
    }
    Ok(usable)
}

fn required_format_features(usage: vk::ImageUsageFlags) -> vk::FormatFeatureFlags {
    let mut features = vk::FormatFeatureFlags::empty();
    if usage.contains(vk::ImageUsageFlags::SAMPLED) {
        features |= vk::FormatFeatureFlags::SAMPLED_IMAGE
            | vk::FormatFeatureFlags::SAMPLED_IMAGE_FILTER_LINEAR;
    }
    if usage.contains(vk::ImageUsageFlags::TRANSFER_SRC) {
        features |= vk::FormatFeatureFlags::TRANSFER_SRC;
    }
    if usage.contains(vk::ImageUsageFlags::TRANSFER_DST) {
        features |= vk::FormatFeatureFlags::TRANSFER_DST;
    }
    if usage.contains(vk::ImageUsageFlags::COLOR_ATTACHMENT) {
        features |= vk::FormatFeatureFlags::COLOR_ATTACHMENT;
    }
    features
}

fn query_format_modifiers(
    physical: &PhysicalDevice<'_>,
    format: vk::Format,
) -> Vec<vk::DrmFormatModifierPropertiesEXT> {
    let instance = physical.instance().ash();
    let mut list = vk::DrmFormatModifierPropertiesListEXT::default();
    let mut format_properties = vk::FormatProperties2::default().push_next(&mut list);
    // SAFETY: ash 0.38 offers vkGetPhysicalDeviceFormatProperties2 only as an unsafe function. The physical device
    // belongs to the live instance, Vulkan 1.1 and `VK_EXT_image_drm_format_modifier` were verified by the caller,
    // and the chain exists through the call.
    unsafe {
        instance.get_physical_device_format_properties2(
            physical.handle(),
            format,
            &mut format_properties,
        );
    }
    let Ok(count) = usize::try_from(list.drm_format_modifier_count) else {
        return Vec::new();
    };
    if count == 0 {
        return Vec::new();
    }
    let mut modifiers = vec![vk::DrmFormatModifierPropertiesEXT::default(); count];
    let mut list = vk::DrmFormatModifierPropertiesListEXT::default()
        .drm_format_modifier_properties(&mut modifiers);
    let mut format_properties = vk::FormatProperties2::default().push_next(&mut list);
    // SAFETY: ash 0.38 offers vkGetPhysicalDeviceFormatProperties2 only as an unsafe function. `modifiers` has room
    // for the count just queried, and the chain exists through the call.
    unsafe {
        instance.get_physical_device_format_properties2(
            physical.handle(),
            format,
            &mut format_properties,
        );
    }
    modifiers
}

fn probe_modifier_support(
    physical: &PhysicalDevice<'_>,
    format: vk::Format,
    usage: vk::ImageUsageFlags,
    modifier: u64,
) -> Option<vk::Extent3D> {
    let instance = physical.instance().ash();
    let mut external_info = vk::PhysicalDeviceExternalImageFormatInfo::default()
        .handle_type(vk::ExternalMemoryHandleTypeFlags::DMA_BUF_EXT);
    let mut modifier_info = vk::PhysicalDeviceImageDrmFormatModifierInfoEXT::default()
        .drm_format_modifier(modifier)
        .sharing_mode(vk::SharingMode::EXCLUSIVE);
    let info = vk::PhysicalDeviceImageFormatInfo2::default()
        .format(format)
        .ty(vk::ImageType::TYPE_2D)
        .tiling(vk::ImageTiling::DRM_FORMAT_MODIFIER_EXT)
        .usage(usage)
        .push_next(&mut external_info)
        .push_next(&mut modifier_info);
    let mut external_properties = vk::ExternalImageFormatProperties::default();
    let mut image_properties =
        vk::ImageFormatProperties2::default().push_next(&mut external_properties);
    // SAFETY: ash 0.38 offers vkGetPhysicalDeviceImageFormatProperties2 only as an unsafe function. The physical
    // device belongs to the live instance, Vulkan 1.1 and the dma-buf/modifier extensions were checked, and every
    // chained structure lives through the call.
    let result = unsafe {
        instance.get_physical_device_image_format_properties2(
            physical.handle(),
            &info,
            &mut image_properties,
        )
    };
    if result.is_err() {
        return None;
    }
    let max_extent = image_properties.image_format_properties.max_extent;
    let features = external_properties
        .external_memory_properties
        .external_memory_features;
    if !features.contains(vk::ExternalMemoryFeatureFlags::EXPORTABLE) {
        return None;
    }
    Some(max_extent)
}

fn query_image_modifier(device: &Device, image: vk::Image) -> Result<u64, DmaBufError> {
    let functions =
        ash::ext::image_drm_format_modifier::Device::new(device.instance().ash(), device.ash());
    let mut properties = vk::ImageDrmFormatModifierPropertiesEXT::default();
    // SAFETY: ash 0.38 offers vkGetImageDrmFormatModifierPropertiesEXT only as an unsafe function. The device has
    // `VK_EXT_image_drm_format_modifier` enabled and `image` was created on it with `DRM_FORMAT_MODIFIER_EXT`.
    unsafe { functions.get_image_drm_format_modifier_properties(image, &mut properties) }
        .map_err(DmaBufError::QueryModifier)?;
    Ok(properties.drm_format_modifier)
}

fn query_plane_layouts(
    device: &Device,
    image: vk::Image,
    plane_count: usize,
) -> Result<Vec<DmaBufPlane>, DmaBufError> {
    let aspects = MEMORY_PLANES
        .get(..plane_count)
        .ok_or(DmaBufError::InvalidPlaneCount(plane_count))?;
    let mut planes = Vec::with_capacity(plane_count);
    for &aspect in aspects {
        let subresource = vk::ImageSubresource {
            aspect_mask: aspect,
            mip_level: 0,
            array_layer: 0,
        };
        // SAFETY: ash 0.38 offers vkGetImageSubresourceLayout only as an unsafe function. `image` belongs to the live
        // device and was created with `DRM_FORMAT_MODIFIER_EXT`, and `aspect` is a valid memory plane for its chosen
        // modifier.
        let layout = unsafe {
            device
                .ash()
                .get_image_subresource_layout(image, subresource)
        };
        let stride = u32::try_from(layout.row_pitch)
            .ok()
            .and_then(NonZeroU32::new)
            .ok_or(DmaBufError::InvalidRowStride(layout.row_pitch))?;
        planes.push(DmaBufPlane {
            offset: layout.offset,
            row_stride: stride,
        });
    }
    Ok(planes)
}

fn map_allocation_error(error: Error) -> DmaBufError {
    match error {
        Error::CreateImage(
            vk::Result::ERROR_OUT_OF_DEVICE_MEMORY | vk::Result::ERROR_OUT_OF_HOST_MEMORY,
        )
        | Error::AllocateMemory(
            vk::Result::ERROR_OUT_OF_DEVICE_MEMORY | vk::Result::ERROR_OUT_OF_HOST_MEMORY,
        )
        | Error::BindMemory(
            vk::Result::ERROR_OUT_OF_DEVICE_MEMORY | vk::Result::ERROR_OUT_OF_HOST_MEMORY,
        ) => DmaBufError::OutOfDeviceMemory,
        other => DmaBufError::Vulkan(other),
    }
}

// SAFETY: `DmaBufExportBacking` only chains DRM format modifiers that were probed on the physical device and requests
// exportable `DMA_BUF_EXT` memory from a memory type allowed by the image's requirements. Nothing is imported.
unsafe impl ImageMemory for DmaBufExportBacking<'_> {
    fn sharing(&self) -> Sharing {
        Sharing::Export(vk::ExternalMemoryHandleTypeFlags::DMA_BUF_EXT)
    }

    fn tiling(&self) -> vk::ImageTiling {
        vk::ImageTiling::DRM_FORMAT_MODIFIER_EXT
    }

    fn required_extensions(&self) -> &'static [&'static CStr] {
        &DMA_BUF_EXTENSIONS
    }

    fn allocation_candidates(
        &self,
        device: &Device,
        requirements: impl FnOnce() -> vk::MemoryRequirements,
    ) -> Result<AllocationCandidates, Error> {
        let requirements = requirements();
        let needs = match self.access {
            DmaBufAccess::Cpu => MemoryNeeds {
                required: vk::MemoryPropertyFlags::HOST_VISIBLE
                    | vk::MemoryPropertyFlags::HOST_COHERENT,
                preferred: vk::MemoryPropertyFlags::empty(),
            },
            DmaBufAccess::Gpu => {
                MemoryNeeds::preferring_device_local(vk::MemoryPropertyFlags::empty())
            }
        };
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
        let mut export = vk::ExportMemoryAllocateInfo::default()
            .handle_types(vk::ExternalMemoryHandleTypeFlags::DMA_BUF_EXT);
        allocate(&info.push_next(&mut export))
    }

    fn image_chain(
        &self,
        info: vk::ImageCreateInfo<'_>,
        create: impl FnOnce(&vk::ImageCreateInfo<'_>) -> Result<vk::Image, Error>,
    ) -> Result<vk::Image, Error> {
        let mut modifier_list = vk::ImageDrmFormatModifierListCreateInfoEXT::default()
            .drm_format_modifiers(self.modifiers);
        create(&info.push_next(&mut modifier_list))
    }
}
