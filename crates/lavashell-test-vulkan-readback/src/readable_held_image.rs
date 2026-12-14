// SPDX-License-Identifier: GPL-3.0-only
use crate::error::ReadbackError;
use crate::readable_image::{DroppedOnReturn, ReadableImage, ReadableImageRequest};
use ash::vk;
use lavashell_vulkan::{
    ColorFormat, Commands, Device, DeviceQueue, HeldImage, LentRelease, Recording,
};
use std::sync::Arc;

pub struct ReadableHeldImage {
    image: ReadableImage,
    handed_back: bool,
}

impl ReadableHeldImage {
    pub(crate) fn new(
        reader: &Arc<Device>,
        reader_queue: &mut DeviceQueue,
        consumer: &Arc<Device>,
        consumer_queue: &mut DeviceQueue,
        recording: &mut Recording,
        request: &ReadableImageRequest,
        resting: vk::ImageLayout,
    ) -> Result<(Self, HeldImage), ReadbackError> {
        let (image, release) = ReadableImage::new(reader, reader_queue, consumer, request)?;
        let lent = LentRelease::new(release, Arc::new(DroppedOnReturn));
        let held =
            (recording.acquire(image.imported(), lent, resting)).map_err(ReadbackError::Fill)?;
        image.record_contents(consumer_queue, recording, &held, &request.contents)?;
        let readable = Self {
            image,
            handed_back: false,
        };
        Ok((readable, held))
    }

    pub fn hand_back(
        &mut self,
        queue: &mut DeviceQueue,
        held: HeldImage,
        recording: Recording,
    ) -> Result<(), ReadbackError> {
        if !Arc::ptr_eq(held.resident().image(), self.image.image()) {
            return Err(ReadbackError::ForeignHeldImage);
        }
        let returned = (held.release(queue, recording))
            .map_err(|(_held, failure)| ReadbackError::HandBackHeldImage(failure))?;
        let _idle_commands: Commands = returned
            .finish(queue)
            .map_err(ReadbackError::HandBackHeldImage)?;
        self.handed_back = true;
        Ok(())
    }

    #[must_use]
    pub const fn format(&self) -> ColorFormat {
        self.image.format()
    }

    pub fn extent(&self) -> vk::Extent2D {
        self.image.extent()
    }

    pub(crate) const fn returned_image(&self) -> Result<&ReadableImage, ReadbackError> {
        if self.handed_back {
            Ok(&self.image)
        } else {
            Err(ReadbackError::HeldImageNotReturned)
        }
    }
}
