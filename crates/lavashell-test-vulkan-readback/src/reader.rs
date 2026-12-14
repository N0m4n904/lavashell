// SPDX-License-Identifier: GPL-3.0-only
mod released_copy;

use crate::error::ReadbackError;
use crate::readable_held_image::ReadableHeldImage;
use crate::readable_host_image::ReadableHostImage;
use crate::readable_image::{RELEASED, ReadableImage, ReadableImageRequest};
use crate::readable_target::{ReadableTarget, TargetRest};
use crate::readback_resources::ReadbackCopy;
use ash::vk;
use lavashell_vulkan::{
    Commands, Device, DeviceQueue, DeviceRequest, Error, Features, HeldImage, Image, ImageState,
    Recording,
};
use std::sync::Arc;

pub struct Reader {
    device: Arc<Device>,
    device_queue: DeviceQueue,
    queue: vk::Queue,
    idle_copy: Option<ReadbackCopy>,
}

impl Reader {
    pub fn new(consumer: &Arc<Device>) -> Result<Self, ReadbackError> {
        let request = DeviceRequest {
            queue_family: consumer.queue_family(),
            extensions: &[ash::khr::external_memory_fd::NAME],
            features: Features::default(),
        };
        let (device, device_queue) = Device::create(consumer.physical_device(), &request)
            .map_err(ReadbackError::OpenReader)?;
        // SAFETY: ash 0.38 offers vkGetDeviceQueue only as an unsafe function, and `DeviceQueue` does not expose its
        // raw `vk::Queue` handle. The device was created just above with queue 0 of this queue family, and `Reader`
        // owns `device_queue` exclusively so every raw queue call is serialized with `self.device_queue` behind `&mut self`.
        let queue = unsafe { device.ash().get_device_queue(device.queue_family(), 0) };
        Ok(Self {
            device,
            device_queue,
            queue,
            idle_copy: None,
        })
    }

    pub fn target(
        &mut self,
        consumer: &Arc<Device>,
        consumer_queue: &mut DeviceQueue,
        request: &ReadableImageRequest,
        color_space: vk::ColorSpaceKHR,
        rest: TargetRest,
    ) -> Result<ReadableTarget, ReadbackError> {
        ReadableTarget::new(
            &self.device,
            &mut self.device_queue,
            consumer,
            consumer_queue,
            request,
            color_space,
            rest,
        )
    }

    pub fn host_image(
        &mut self,
        consumer: &Arc<Device>,
        consumer_queue: &mut DeviceQueue,
        request: &ReadableImageRequest,
    ) -> Result<ReadableHostImage, ReadbackError> {
        ReadableHostImage::new(
            &self.device,
            &mut self.device_queue,
            consumer,
            consumer_queue,
            request,
        )
    }

    pub fn held_image(
        &mut self,
        consumer: &Arc<Device>,
        consumer_queue: &mut DeviceQueue,
        recording: &mut Recording,
        request: &ReadableImageRequest,
        resting: vk::ImageLayout,
    ) -> Result<(ReadableHeldImage, HeldImage), ReadbackError> {
        ReadableHeldImage::new(
            &self.device,
            &mut self.device_queue,
            consumer,
            consumer_queue,
            recording,
            request,
            resting,
        )
    }

    pub fn read(
        &mut self,
        target: &ReadableTarget,
        consumer_queue: &mut DeviceQueue,
    ) -> Result<Vec<u8>, ReadbackError> {
        let resting = target.resting_state()?;
        self.read_resting(target.image(), consumer_queue, resting)
    }

    pub fn read_host_image(
        &mut self,
        host: &ReadableHostImage,
        consumer_queue: &mut DeviceQueue,
    ) -> Result<Vec<u8>, ReadbackError> {
        (consumer_queue.wait_until_idle()).map_err(ReadbackError::WaitForDrawing)?;
        self.read_resting(host.settled_image()?, consumer_queue, RELEASED)
    }

    pub fn read_held_image(
        &mut self,
        held: &ReadableHeldImage,
        consumer_queue: &mut DeviceQueue,
    ) -> Result<Vec<u8>, ReadbackError> {
        (consumer_queue.wait_until_idle()).map_err(ReadbackError::WaitForDrawing)?;
        self.read_resting(held.returned_image()?, consumer_queue, RELEASED)
    }

    fn read_resting(
        &mut self,
        image: &ReadableImage,
        consumer_queue: &mut DeviceQueue,
        resting: ImageState,
    ) -> Result<Vec<u8>, ReadbackError> {
        if !image.is_read_by(&self.device) {
            return Err(ReadbackError::ForeignImage);
        }
        (consumer_queue.wait_until_idle()).map_err(ReadbackError::WaitForDrawing)?;
        if resting == RELEASED {
            return self.copy_released(image);
        }
        hand_over(image.image(), consumer_queue, resting, RELEASED)
            .map_err(ReadbackError::HandToReader)?;
        let copied = self.copy_released(image);
        hand_over(image.image(), consumer_queue, RELEASED, resting)
            .map_err(ReadbackError::HandBack)?;
        copied
    }
}

fn hand_over(
    image: &Arc<Image>,
    queue: &mut DeviceQueue,
    from: ImageState,
    to: ImageState,
) -> Result<(), Error> {
    let mut recording = Commands::new(image.device())?.record()?;
    // SAFETY: lavashell-vulkan does not track the state of an image between the submissions of a read, and names it
    // only through the unsafe `assume`, which has no safe form. Only a readable image of this crate reaches this
    // function, and the crate keeps its image to itself. Every submission with it either is one of the two hand-overs
    // of a read, which leave it in the state the other one starts from, or goes through the render target the readable
    // target made, which leaves it in the resting state of that target. The read checked that the readable target still
    // holds that render target: a recording tracks images by handle, and the image of the target matched the handle of
    // the readable image. The read waited for the device to go idle, so those submissions completed and their final
    // barriers made every write available. The mutable borrow of the reader and the borrow of the readable keep every
    // other submission with the image out until the read returns, since a frame needs the readable target mutably.
    // When `from` is in the external queue family, the copy of the reader released the image in the same layouts.
    unsafe { recording.assume(image, from) }?;
    recording.transition(image, to)?;
    let submitted = recording.finish()?.submit(queue)?;
    let _idle_commands: Commands = queue.wait_for(submitted)?;
    Ok(())
}
