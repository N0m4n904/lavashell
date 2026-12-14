// SPDX-License-Identifier: GPL-3.0-only
use crate::error::ReadbackError;
use crate::readable_image::{ImageContents, RELEASED, ReadableImage, ReadableImageRequest};
use ash::vk;
use lavashell_vulkan::{ColorFormat, Commands, Device, DeviceQueue, ExternalRelease, HostImage};
use std::sync::Arc;

pub struct ReadableHostImage {
    image: ReadableImage,
    host: Option<HostImage>,
    _release: ExternalRelease,
}

impl ReadableHostImage {
    pub(crate) fn new(
        reader: &Arc<Device>,
        reader_queue: &mut DeviceQueue,
        consumer: &Arc<Device>,
        consumer_queue: &mut DeviceQueue,
        request: &ReadableImageRequest,
    ) -> Result<Self, ReadbackError> {
        let (image, release) = ReadableImage::new(reader, reader_queue, consumer, request)?;
        let host = match &request.contents {
            ImageContents::Discarded => {
                let ready = consumer_queue
                    .signal_semaphore()
                    .map_err(ReadbackError::Fill)?;
                HostImage::discarding(image.image(), RELEASED, ready)
            }
            ImageContents::Cleared(_) | ImageContents::Uploaded(_) => {
                let mut recording = Commands::new(consumer)
                    .and_then(Commands::record)
                    .map_err(ReadbackError::Fill)?;
                (recording.discard(image.image(), vk::ImageLayout::TRANSFER_DST_OPTIMAL))
                    .map_err(ReadbackError::Fill)?;
                image.record_contents(
                    consumer_queue,
                    &mut recording,
                    image.image(),
                    &request.contents,
                )?;
                (recording.transition(image.image(), RELEASED)).map_err(ReadbackError::Fill)?;
                recording
                    .finish()
                    .and_then(|recorded| {
                        recorded.submit_as_host_image(consumer_queue, image.image(), RELEASED)
                    })
                    .and_then(|(filled, host)| {
                        consumer_queue.wait_for(filled).map(|_idle_commands| host)
                    })
                    .map_err(ReadbackError::Fill)?
            }
        };
        Ok(Self {
            image,
            host: Some(host),
            _release: release,
        })
    }

    pub fn draw<T>(&mut self, frame: impl FnOnce(HostImage) -> T) -> Result<T, ReadbackError> {
        let host = self.host.take().ok_or(ReadbackError::HostImageHandedOut)?;
        Ok(frame(host))
    }

    #[must_use]
    pub const fn format(&self) -> ColorFormat {
        self.image.format()
    }

    pub fn extent(&self) -> vk::Extent2D {
        self.image.extent()
    }

    pub(crate) fn settled_image(&self) -> Result<&ReadableImage, ReadbackError> {
        if self.host.is_none() && self.image.is_held_elsewhere() {
            Err(ReadbackError::HostImageStillHeld)
        } else {
            Ok(&self.image)
        }
    }
}
