// SPDX-License-Identifier: GPL-3.0-only

use crate::Error;
use crate::texture_types::{hal_uses, image_description};
use ash::vk;
use bevy::prelude::{App, Resource, World};
use bevy::render::pipelined_rendering::PipelinedRenderingPlugin;
use bevy::render::render_resource::Texture;
use bevy::render::renderer::raw_vulkan_init::RawVulkanInitSettings;
use bevy::render::renderer::{RenderAdapter, RenderDevice, RenderQueue};
use lavashell_enum_values::FlagSet;
use lavashell_vulkan::{
    Device, DeviceFeature, DeviceQueue, ExportableImage, Features, HostDevice, HostInstance,
};
use std::cell::{RefCell, RefMut};
use std::sync::Arc;
use wgpu::hal::api::Vulkan;

#[derive(Resource)]
struct SharedDevice(Arc<Device>);

pub(crate) struct SharedQueue(RefCell<DeviceQueue>);

impl SharedQueue {
    pub(crate) fn queue_mut(&mut self) -> &mut DeviceQueue {
        self.0.get_mut()
    }

    pub(crate) fn try_borrow_mut(&self) -> Result<RefMut<'_, DeviceQueue>, Error> {
        self.0.try_borrow_mut().ok().ok_or(Error::SharedQueueInUse)
    }
}

pub(crate) struct SharedDeviceRequest {
    pipelined: bool,
}

impl SharedDeviceRequest {
    pub(crate) fn of(app: &App) -> Self {
        Self {
            pipelined: app.is_plugin_added::<PipelinedRenderingPlugin>(),
        }
    }

    /// # Safety
    /// Every submission of Bevy to its queue must be serialized with the submissions made through the returned
    /// device, for the lifetime of the app.
    pub(crate) unsafe fn open(self, world: &mut World) -> Result<Arc<Device>, Error> {
        if self.pipelined {
            return Err(Error::PipelinedRendering);
        }
        // SAFETY: The contract of this function is the contract of `shared_device`.
        unsafe { shared_device(world) }
    }
}

/// # Safety
/// Every submission of Bevy to its queue must be serialized with the submissions made through the returned device,
/// for the lifetime of the app.
unsafe fn shared_device(world: &mut World) -> Result<Arc<Device>, Error> {
    if let Some(SharedDevice(device)) = world.get_resource::<SharedDevice>() {
        return Ok(device.clone());
    }
    let host = host_device(
        &world.resource::<RenderAdapter>().0,
        world.resource::<RenderDevice>(),
    )?;
    // SAFETY: lavashell-vulkan cannot check handles that it did not create. It wraps the device of a host engine only
    // through the unsafe `Device::borrow`, which has no safe form. The handles come from the wgpu device of Bevy. The
    // clone of that wgpu device in `host.keep_alive` prevents wgpu from destroying them. They are the instance,
    // device, queue and enabled extensions of that wgpu device. `host.features` claims robust buffer access only
    // when the core features that wgpu-hal builds that device from enable it, and the safety contract of every device
    // creation callback says that it must not remove features. The contract of this function serializes the
    // submissions made by Bevy with the submissions made through the borrowed device.
    let (device, queue) = unsafe { Device::borrow(host) };
    world.insert_resource(SharedDevice(device.clone()));
    world.insert_non_send_resource(SharedQueue(RefCell::new(queue)));
    Ok(device)
}

fn host_device(adapter: &wgpu::Adapter, render: &RenderDevice) -> Result<HostDevice, Error> {
    let owner = render.wgpu_device().clone();
    let features = enabled_features(adapter, &owner)?;
    // SAFETY: wgpu returns the Vulkan device of a wgpu device only through `as_hal`, which is unsafe. Bevy has no other
    // accessor for it. The condition of `as_hal` is that nothing destroys the
    // objects returned through the guard. This function never destroys the handles copied from the guard, and the
    // wgpu device exists while `owner` or its clone in `keep_alive` exists.
    let device = unsafe { owner.as_hal::<Vulkan>() }.ok_or(Error::NotVulkanDevice)?;
    let instance = device.shared_instance();
    let host = HostDevice {
        instance: HostInstance {
            entry: instance.entry().clone(),
            handle: instance.raw_instance().clone(),
            api_version: instance.instance_api_version(),
            extensions: instance.extensions().to_vec(),
        },
        device: device.raw_device().clone(),
        physical: device.raw_physical_device(),
        queue: device.raw_queue(),
        queue_family: device.queue_family_index(),
        extensions: device.enabled_device_extensions().to_vec(),
        features,
        keep_alive: Arc::new(owner.clone()),
    };
    drop(device);
    Ok(host)
}

fn enabled_features(adapter: &wgpu::Adapter, device: &wgpu::Device) -> Result<Features, Error> {
    // SAFETY: wgpu returns the Vulkan adapter of a wgpu adapter only through `as_hal`, which is unsafe. Bevy has no
    // other accessor for it. This function only reads through the guard, destroys nothing through it and drops it
    // when it returns.
    let adapter = unsafe { adapter.as_hal::<Vulkan>() }.ok_or(Error::NotVulkanAdapter)?;
    let requested = device.features();
    let extensions = adapter.required_device_extensions(requested);
    let mut enabled = adapter.physical_device_features(&extensions, requested);
    let info = enabled.add_to_device_create(vk::DeviceCreateInfo::default());
    // SAFETY: wgpu-hal 26 hands out the core features that it enables on a device only as the raw
    // `p_enabled_features` pointer that `add_to_device_create` sets. The pointer is null or points at the core features
    // inside `enabled`, which `info` borrows and which lives until this function returns.
    let core = unsafe { info.p_enabled_features.as_ref() };
    let robust = core.is_some_and(|core| core.robust_buffer_access == vk::TRUE);
    Ok(Features::new(
        robust.then_some(DeviceFeature::RobustBufferAccess),
    ))
}

pub(crate) fn signal_on_queue(queue: &RenderQueue, semaphore: vk::Semaphore) -> Result<(), Error> {
    // SAFETY: wgpu 26 returns the Vulkan queue of a wgpu queue only through `as_hal`, which is unsafe. This function
    // uses the guard only to add a signal semaphore and destroys nothing through it. The guard is dropped when this
    // function returns, before the next call into wgpu.
    let queue = unsafe { queue.as_hal::<Vulkan>() }.ok_or(Error::NotVulkanQueue)?;
    queue.add_signal_semaphore(semaphore, None);
    Ok(())
}

pub(crate) fn image_of(texture: &wgpu::Texture) -> Result<vk::Image, Error> {
    // SAFETY: wgpu 26 returns the wgpu-hal texture of a wgpu texture only through `as_hal`, which is unsafe. This
    // function only reads through the guard. The guard is dropped when this function returns.
    let texture = unsafe { texture.as_hal::<Vulkan>() }.ok_or(Error::NotVulkanTexture)?;
    // SAFETY: wgpu-hal 26 returns the Vulkan image of a texture only through `raw_handle`, which is unsafe. The
    // condition of `raw_handle` is that no code outside wgpu destroys the image. The callers of this function only
    // draw into the image.
    Ok(unsafe { texture.raw_handle() })
}

/// # Safety
/// The contents of `image` must be initialized: the commands that wrote them must be complete.
pub(crate) unsafe fn wrap_external_image(
    render: &RenderDevice,
    image: &ExportableImage,
    format: wgpu::TextureFormat,
    usage: wgpu::TextureUsages,
) -> Result<Texture, Error> {
    let described = image.description();
    if image_description(format, usage, described.extent)? != described {
        return Err(Error::TextureDescription);
    }
    let size = wgpu::Extent3d {
        width: described.extent.width,
        height: described.extent.height,
        depth_or_array_layers: 1,
    };
    let label = Some("exported scene target");
    let descriptor = wgpu::TextureDescriptor {
        label,
        size,
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format,
        usage,
        view_formats: &[],
    };
    let hal_descriptor = wgpu::hal::TextureDescriptor {
        label,
        size,
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format,
        usage: hal_uses(usage)?,
        memory_flags: wgpu::hal::MemoryFlags::empty(),
        view_formats: Vec::new(),
    };
    let keep_alive = image.keep_alive();
    // SAFETY: wgpu 26 returns the wgpu-hal device of a wgpu device only through `as_hal`, which is unsafe. This
    // function uses the guard only to wrap an image and destroys nothing through it. The guard is dropped before the
    // next call into wgpu.
    let device =
        unsafe { render.wgpu_device().as_hal::<Vulkan>() }.ok_or(Error::NotVulkanDevice)?;
    // SAFETY: wgpu-hal 26 wraps an image created outside wgpu only through `texture_from_raw`, which is unsafe. The
    // image is a single-sample 2D image with one mip level and one layer. Its format, extent and usage match
    // `hal_descriptor`, as checked at the start of this function. The image has no mutable format, and
    // `hal_descriptor` lists no view formats. The drop callback contains a keep-alive of the image until wgpu-hal
    // drops the texture.
    let hal = unsafe {
        device.texture_from_raw(
            image.handle(),
            &hal_descriptor,
            Some(Box::new(move || drop(keep_alive))),
        )
    };
    drop(device);
    // SAFETY: wgpu 26 wraps a wgpu-hal texture only through `create_texture_from_hal`, which is unsafe. The wgpu-hal
    // texture was created through the device of `render`. `descriptor` describes the same texture as
    // `hal_descriptor`. The contract of this function requires the caller to initialize the contents of the image.
    let texture = unsafe {
        render
            .wgpu_device()
            .create_texture_from_hal::<Vulkan>(hal, &descriptor)
    };
    Ok(texture.into())
}

pub fn request_external_memory_fd(app: &mut App) {
    let name = ash::khr::external_memory_fd::NAME;
    let mut settings = app
        .world_mut()
        .get_resource_or_init::<RawVulkanInitSettings>();
    // SAFETY: bevy_render 0.17 registers a device callback only through `add_create_device_callback`, which is
    // unsafe. Its conditions are that the callback removes no feature and requests nothing that the device does not
    // support. The callback only adds one extension, and only when the adapter reports support for it.
    unsafe {
        settings.add_create_device_callback(move |arguments, adapter, _| {
            if !adapter
                .physical_device_capabilities()
                .supports_extension(name)
            {
                log::error!(
                    "the Vulkan device has no VK_KHR_external_memory_fd, so scenes cannot be exported"
                );
            } else if !arguments.extensions.contains(&name) {
                arguments.extensions.push(name);
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_error::TestError;
    use bevy::tasks::block_on;

    #[test]
    fn a_borrowed_wgpu_device_claims_the_robust_buffer_access_that_wgpu_enabled_on_it()
    -> Result<(), TestError> {
        let instance = wgpu::Instance::new(&wgpu::InstanceDescriptor {
            backends: wgpu::Backends::VULKAN,
            ..wgpu::InstanceDescriptor::default()
        });
        let adapter = block_on(instance.request_adapter(&wgpu::RequestAdapterOptions::default()))?;
        let opened = block_on(adapter.request_device(&wgpu::DeviceDescriptor::default()))?;
        let claimed = enabled_features(&adapter, &opened.0)?;
        assert_eq!(claimed, Features::new([DeviceFeature::RobustBufferAccess]));
        Ok(())
    }
}
