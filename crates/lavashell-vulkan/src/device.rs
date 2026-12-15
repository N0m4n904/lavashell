// SPDX-License-Identifier: GPL-3.0-only
use crate::device_queue::retirement::{
    QueueUpdate, RetirementSender, RetirementWork, UpdateSender, retirement_channel, update_channel,
};
use crate::ownership::{KeepAlive, Ownership};
use crate::{
    BufferOffsetAlignment, DeviceFeature, DeviceQueue, Error, ExtensionSet, Features, GpuProgress,
    HostInstance, Instance, PhysicalDevice,
};
use ash::vk;
use lavashell_actor::{ConsistentCell, Outlet};
use lavashell_enum_values::FlagSet;
use std::any::Any;
use std::ffi::CStr;
use std::sync::Arc;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct MemoryInUse {
    pub allocations: u64,
    pub bytes: vk::DeviceSize,
}

pub struct DeviceRequest<'a> {
    pub queue_family: u32,
    pub extensions: &'a [&'static CStr],
    pub features: Features,
}

pub struct HostDevice {
    pub instance: HostInstance,
    pub device: ash::Device,
    pub physical: vk::PhysicalDevice,
    pub queue: vk::Queue,
    pub queue_family: u32,
    pub extensions: Vec<&'static CStr>,
    pub features: Features,
    pub keep_alive: KeepAlive,
}

pub struct Device {
    handle: Ownership<ash::Device>,
    queue_family: u32,
    physical: vk::PhysicalDevice,
    extensions: Vec<&'static CStr>,
    features: Features,
    buffer_offset_alignment: BufferOffsetAlignment,
    instance: Arc<Instance>,
    memory: ConsistentCell<MemoryInUse>,
    retirements: RetirementSender,
    updates: UpdateSender,
}

impl Device {
    pub fn create(
        physical: PhysicalDevice<'_>,
        request: &DeviceRequest,
    ) -> Result<(Arc<Self>, DeviceQueue), Error> {
        Self::open(physical, request, None)
    }

    pub fn create_with_progress(
        physical: PhysicalDevice<'_>,
        request: &DeviceRequest,
        progress: Option<Outlet<GpuProgress>>,
    ) -> Result<(Arc<Self>, DeviceQueue), Error> {
        Self::open(physical, request, progress)
    }

    pub fn create_sibling(
        &self,
        progress: Option<Outlet<GpuProgress>>,
    ) -> Result<(Arc<Self>, DeviceQueue), Error> {
        let features = Features::new(self.features.iter().filter(|feature| match feature {
            DeviceFeature::SamplerYcbcrConversion
            | DeviceFeature::DualSourceBlending
            | DeviceFeature::RobustBufferAccess => true,
            DeviceFeature::SwapchainMaintenance => false,
        }));
        Self::create_with_progress(
            self.physical_device(),
            &DeviceRequest {
                queue_family: self.queue_family,
                extensions: &[],
                features,
            },
            progress,
        )
    }

    fn open(
        physical: PhysicalDevice<'_>,
        request: &DeviceRequest,
        progress: Option<Outlet<GpuProgress>>,
    ) -> Result<(Arc<Self>, DeviceQueue), Error> {
        let families = physical.queue_families().len();
        let family = usize::try_from(request.queue_family).ok();
        if family.is_none_or(|family| family >= families) {
            return Err(Error::QueueFamily(request.queue_family));
        }
        physical.extensions()?.require(request.extensions)?;
        require_features(physical.features(), request.features)?;
        let names = request
            .extensions
            .iter()
            .map(|name| name.as_ptr())
            .collect::<Vec<_>>();
        let priorities = [1.0];
        let queues = [vk::DeviceQueueCreateInfo::default()
            .queue_family_index(request.queue_family)
            .queue_priorities(&priorities)];
        let mut ycbcr = vk::PhysicalDeviceSamplerYcbcrConversionFeatures::default()
            .sampler_ycbcr_conversion(true);
        let mut maintenance = vk::PhysicalDeviceSwapchainMaintenance1FeaturesEXT::default()
            .swapchain_maintenance1(true);
        let core = vk::PhysicalDeviceFeatures::default()
            .dual_src_blend(request.features.contains(DeviceFeature::DualSourceBlending))
            .robust_buffer_access(request.features.contains(DeviceFeature::RobustBufferAccess));
        let mut info = vk::DeviceCreateInfo::default()
            .queue_create_infos(&queues)
            .enabled_extension_names(&names)
            .enabled_features(&core);
        if request
            .features
            .contains(DeviceFeature::SamplerYcbcrConversion)
        {
            info = info.push_next(&mut ycbcr);
        }
        if request
            .features
            .contains(DeviceFeature::SwapchainMaintenance)
        {
            info = info.push_next(&mut maintenance);
        }
        let instance = physical.instance();
        // SAFETY: ash 0.38 offers vkCreateDevice only as an unsafe function. The physical device belongs to the live
        // instance, the checks above found the queue family, the extensions and the features of `info` on it, and
        // `info` with its chain exists through the call.
        let device = unsafe { instance.ash().create_device(physical.handle(), &info, None) };
        let device = device.map_err(Error::CreateDevice)?;
        // SAFETY: ash 0.38 offers vkGetDeviceQueue only as an unsafe function. The device was just created with one
        // queue of this family, which is index 0.
        let raw_queue = unsafe { device.get_device_queue(request.queue_family, 0) };
        let (retirements, retirements_rx) = retirement_channel();
        let (updates, updates_rx) = update_channel();
        let device = Arc::new(Self {
            handle: Ownership::Owned(device),
            queue_family: request.queue_family,
            physical: physical.handle(),
            extensions: request.extensions.to_vec(),
            features: request.features,
            buffer_offset_alignment: BufferOffsetAlignment::preferred_by(
                &physical.properties().limits,
            ),
            instance: instance.clone(),
            memory: ConsistentCell::default(),
            retirements,
            updates,
        });
        let queue = DeviceQueue::new(
            Arc::clone(&device),
            raw_queue,
            retirements_rx,
            updates_rx,
            progress,
        );
        Ok((device, queue))
    }

    /// # Safety
    /// The handles of `host` must be valid as long as `host.keep_alive` exists, and they must describe the instance,
    /// the device and its enabled extensions and features. The host must serialize every use of `host.queue` with
    /// the submissions and presentations made through the returned queue.
    #[must_use]
    pub unsafe fn borrow(host: HostDevice) -> (Arc<Self>, DeviceQueue) {
        let instance = Arc::new(Instance::borrowed(
            host.instance,
            Arc::clone(&host.keep_alive),
        ));
        let limits = PhysicalDevice::new(&instance, host.physical)
            .properties()
            .limits;
        let (retirements, retirements_rx) = retirement_channel();
        let (updates, updates_rx) = update_channel();
        let device = Arc::new(Self {
            handle: Ownership::Borrowed {
                handle: host.device,
                _keep_alive: host.keep_alive,
            },
            queue_family: host.queue_family,
            physical: host.physical,
            extensions: host.extensions,
            features: host.features,
            buffer_offset_alignment: BufferOffsetAlignment::preferred_by(&limits),
            instance,
            memory: ConsistentCell::default(),
            retirements,
            updates,
        });
        let queue = DeviceQueue::new(
            Arc::clone(&device),
            host.queue,
            retirements_rx,
            updates_rx,
            None,
        );
        (device, queue)
    }

    #[must_use]
    pub fn ash(&self) -> &ash::Device {
        self.handle.handle()
    }

    #[must_use]
    pub fn instance(&self) -> &Arc<Instance> {
        &self.instance
    }

    #[must_use]
    pub fn physical_device(&self) -> PhysicalDevice<'_> {
        PhysicalDevice::new(&self.instance, self.physical)
    }

    #[must_use]
    pub fn queue_family(&self) -> u32 {
        self.queue_family
    }

    #[must_use]
    pub fn extensions(&self) -> &[&'static CStr] {
        &self.extensions
    }

    #[must_use]
    pub fn features(&self) -> Features {
        self.features
    }

    #[must_use]
    pub fn buffer_offset_alignment(&self) -> BufferOffsetAlignment {
        self.buffer_offset_alignment
    }

    #[must_use]
    pub fn memory_in_use(&self) -> MemoryInUse {
        self.memory.read()
    }

    pub(crate) fn count_allocated(&self, bytes: vk::DeviceSize) {
        self.memory.update(|memory| {
            debug_assert!(memory.bytes <= u64::MAX - bytes);
            debug_assert!(memory.allocations < u64::MAX);
            memory.bytes += bytes;
            memory.allocations += 1;
        });
    }

    pub(crate) fn count_freed(&self, bytes: vk::DeviceSize) {
        self.memory.update(|memory| {
            debug_assert!(memory.allocations >= 1);
            debug_assert!(memory.bytes >= bytes);
            memory.allocations -= 1;
            memory.bytes -= bytes;
        });
    }

    pub fn retire_after_submitted(&self, payload: Box<dyn Any + Send>) {
        self.retire(RetirementWork::AfterSubmitted(payload));
    }

    pub(crate) fn retire(&self, work: RetirementWork) {
        self.retirements.send(work);
    }

    pub(crate) fn send_update(&self, update: QueueUpdate) {
        self.updates.send(update);
    }

    pub(crate) fn require_same_device(&self, other: &Self) -> Result<(), Error> {
        if std::ptr::eq(self, other) {
            Ok(())
        } else {
            Err(Error::ForeignObject)
        }
    }
}

fn require_features(offered: Features, wanted: Features) -> Result<(), Error> {
    match wanted.iter().find(|feature| !offered.contains(*feature)) {
        Some(missing) => Err(missing.missing()),
        None => Ok(()),
    }
}

impl ExtensionSet for Device {
    fn contains(&self, name: &CStr) -> bool {
        self.extensions.contains(&name)
    }
}

impl Drop for Device {
    fn drop(&mut self) {
        let Ownership::Owned(handle) = &self.handle else {
            return;
        };
        // SAFETY: ash 0.38 offers vkDestroyDevice only as an unsafe function. The device was created here. Every object
        // created from the device, the `DeviceQueue`, and every pending retirement entry holds an `Arc<Device>`, so
        // this drop runs only after the queue and every retired piece of GPU work have already completed (or observed
        // device loss) and dropped all child Vulkan objects.
        unsafe { handle.destroy_device(None) };
    }
}

#[cfg(test)]
mod tests;
