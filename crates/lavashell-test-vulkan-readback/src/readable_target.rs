// SPDX-License-Identifier: GPL-3.0-only
use crate::error::ReadbackError;
use crate::readable_image::{DroppedOnReturn, RELEASED, ReadableImage, ReadableImageRequest};
use ash::vk;
use lavashell_ids::SurfaceKey;
use lavashell_vulkan::{
    ColorFormat, Commands, Device, DeviceQueue, Error, ExternalRelease, ImageState, LentRelease,
    QueueFamily, Recorded, Recording, RenderTarget, RenderTargetError,
};
use std::num::NonZeroUsize;
use std::sync::Arc;

const HOSTED_ENTRY: ImageState =
    ImageState::new(vk::ImageLayout::TRANSFER_DST_OPTIMAL, QueueFamily::Device);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TargetRest {
    Kept(vk::ImageLayout),
    Held,
    Hosted(ImageState),
}

enum TargetSync {
    Kept {
        resting: ImageState,
        _release: ExternalRelease,
    },
    Held,
    Hosted {
        entry: ImageState,
        exit: ImageState,
        _release: ExternalRelease,
    },
}

pub struct ReadableTarget {
    target: RenderTarget,
    image: ReadableImage,
    sync: TargetSync,
}

impl ReadableTarget {
    pub(crate) fn new(
        reader: &Arc<Device>,
        reader_queue: &mut DeviceQueue,
        consumer: &Arc<Device>,
        consumer_queue: &mut DeviceQueue,
        request: &ReadableImageRequest,
        color_space: vk::ColorSpaceKHR,
        rest: TargetRest,
    ) -> Result<Self, ReadbackError> {
        let (image, release) = ReadableImage::new(reader, reader_queue, consumer, request)?;
        let mut recording = Commands::new(consumer)
            .and_then(Commands::record)
            .map_err(ReadbackError::Fill)?;
        let (target, sync) = match rest {
            TargetRest::Held => {
                let lent = LentRelease::new(release, Arc::new(DroppedOnReturn));
                let held = (recording.acquire(image.imported(), lent, vk::ImageLayout::GENERAL))
                    .map_err(ReadbackError::Fill)?;
                image.record_contents(consumer_queue, &mut recording, &held, &request.contents)?;
                let (created, target) =
                    (held.submit_as_render_target(consumer_queue, recording, color_space))
                        .map_err(ReadbackError::Fill)?;
                let _idle_commands: Commands = consumer_queue
                    .wait_for(created)
                    .map_err(ReadbackError::Fill)?;
                (target, TargetSync::Held)
            }
            TargetRest::Kept(layout) => {
                let resting = ImageState::new(layout, QueueFamily::Device);
                let target = filled(&image, consumer_queue, recording, request, resting)?
                    .submit_as_render_target(consumer_queue, image.image(), layout, color_space)
                    .and_then(|(created, target)| {
                        consumer_queue
                            .wait_for(created)
                            .map(|_idle_commands| target)
                    })
                    .map_err(ReadbackError::Fill)?;
                let sync = TargetSync::Kept {
                    resting,
                    _release: release,
                };
                (target, sync)
            }
            TargetRest::Hosted(exit) => {
                let target = filled(&image, consumer_queue, recording, request, HOSTED_ENTRY)?
                    .submit_as_host_image(consumer_queue, image.image(), exit)
                    .and_then(|(cleared, host)| {
                        consumer_queue.wait_for(cleared).map(|_idle_commands| host)
                    })
                    .and_then(|host| RenderTarget::hosted(SurfaceKey::unique(), host, color_space))
                    .map_err(ReadbackError::Fill)?;
                let sync = TargetSync::Hosted {
                    entry: HOSTED_ENTRY,
                    exit,
                    _release: release,
                };
                (target, sync)
            }
        };
        Ok(Self {
            target,
            image,
            sync,
        })
    }

    #[must_use]
    pub fn with_image_count(mut self, count: NonZeroUsize) -> Self {
        self.target = self.target.with_image_count(count);
        self
    }

    pub fn draw<T>(
        &mut self,
        frame: impl FnOnce(&mut RenderTarget) -> T,
    ) -> Result<T, ReadbackError> {
        let drawn = frame(&mut self.target);
        self.holds_its_image()?;
        Ok(drawn)
    }

    #[must_use]
    pub const fn key(&self) -> &SurfaceKey {
        self.target.key()
    }

    #[must_use]
    pub const fn format(&self) -> ColorFormat {
        self.image.format()
    }

    pub fn extent(&self) -> vk::Extent2D {
        self.image.extent()
    }

    pub(crate) const fn image(&self) -> &ReadableImage {
        &self.image
    }

    pub(crate) fn resting_state(&self) -> Result<ImageState, ReadbackError> {
        self.holds_its_image()?;
        match &self.sync {
            TargetSync::Kept { resting, .. } => Ok(*resting),
            TargetSync::Held => Ok(RELEASED),
            TargetSync::Hosted { entry, exit, .. } => hosted_state(&self.target, *entry, *exit),
        }
    }

    fn holds_its_image(&self) -> Result<(), ReadbackError> {
        let consumer = self.image.consumer();
        if !Arc::ptr_eq(self.target.device(), consumer) {
            return Err(ReadbackError::TargetReplaced);
        }
        let mut probe = Commands::new(consumer)
            .and_then(Commands::record)
            .map_err(ReadbackError::CheckTarget)?;
        (probe.discard(self.image.image(), vk::ImageLayout::GENERAL))
            .map_err(ReadbackError::CheckTarget)?;
        let discarded = ImageState::new(vk::ImageLayout::GENERAL, QueueFamily::Device);
        match probe.transition(&self.target, discarded) {
            Ok(()) => Ok(()),
            Err(Error::UnknownImageState) => Err(ReadbackError::TargetReplaced),
            Err(other) => Err(ReadbackError::CheckTarget(other)),
        }
    }
}

fn filled(
    image: &ReadableImage,
    consumer_queue: &mut DeviceQueue,
    mut recording: Recording,
    request: &ReadableImageRequest,
    resting: ImageState,
) -> Result<Recorded, ReadbackError> {
    (recording.discard(image.image(), vk::ImageLayout::TRANSFER_DST_OPTIMAL))
        .map_err(ReadbackError::Fill)?;
    image.record_contents(
        consumer_queue,
        &mut recording,
        image.image(),
        &request.contents,
    )?;
    (recording.transition(image.image(), resting)).map_err(ReadbackError::Fill)?;
    recording.finish().map_err(ReadbackError::Fill)
}

fn hosted_state(
    target: &RenderTarget,
    entry: ImageState,
    exit: ImageState,
) -> Result<ImageState, ReadbackError> {
    let mut probe = Commands::new(target.device())
        .and_then(Commands::record)
        .map_err(ReadbackError::HostedStage)?;
    match probe.track_render_target(target) {
        Ok(()) => Ok(entry),
        Err(Error::RenderTarget(RenderTargetError::Drawn)) => Ok(exit),
        Err(other) => Err(ReadbackError::HostedStage(other)),
    }
}
