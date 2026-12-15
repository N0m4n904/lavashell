// SPDX-License-Identifier: GPL-3.0-only
mod error;

use super::{Recorded, Recording, Submitted};
use crate::BoundExternalImage;
use crate::render_target_claim::RenderTargetClaim;
use crate::swapchain::PRESENTABLE;
use crate::{
    AcquiredImage, Device, DeviceQueue, Error, FinishedDrawing, HostImage, Image, ImageFormat,
    ImageState, LentRelease, QueueFamily, RecordableImage, RecordedImage, Semaphore,
    SignaledSemaphore,
};
use ash::vk;
pub use error::RenderTargetError;
use lavashell_ids::{ExternalImageId, SurfaceKey};
use std::collections::HashMap;
use std::num::NonZeroUsize;
use std::sync::Arc;
use std::time::Duration;

pub type ExternalBindings = HashMap<ExternalImageId, BoundExternalImage>;

pub struct QueuedTarget<'a> {
    target: &'a mut RenderTarget,
    queue: &'a mut DeviceQueue,
}

impl<'a> QueuedTarget<'a> {
    #[must_use]
    pub fn new(target: &'a mut RenderTarget, queue: &'a mut DeviceQueue) -> Self {
        Self { target, queue }
    }

    #[must_use]
    pub fn target(&self) -> &RenderTarget {
        self.target
    }

    pub fn target_mut(&mut self) -> &mut RenderTarget {
        self.target
    }

    #[must_use]
    pub fn queue(&self) -> &DeviceQueue {
        self.queue
    }

    pub fn queue_mut(&mut self) -> &mut DeviceQueue {
        self.queue
    }

    pub fn parts_mut(&mut self) -> (&mut RenderTarget, &mut DeviceQueue) {
        (self.target, self.queue)
    }
}

pub struct RenderTarget {
    key: SurfaceKey,
    image: RenderTargetClaim,
    color_space: vk::ColorSpaceKHR,
    refresh_cycle: Option<Duration>,
    sync: TargetSync,
    external: ExternalBindings,
    _lent_by: Option<LentRelease>,
}

enum TargetSync {
    Kept {
        resting: ImageState,
        ready: Arc<Semaphore>,
        image_count: NonZeroUsize,
    },
    Presenting {
        acquired: AcquiredImage,
        stage: PresentingStage,
    },
    Hosted {
        entry: ImageState,
        exit: ImageState,
        stage: HostedStage,
        image_count: NonZeroUsize,
    },
}

enum HostedStage {
    Signaled(SignaledSemaphore),
    Drawn,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum PresentingStage {
    Acquired,
    Drawn,
}

pub(super) struct TrackedRenderTarget {
    key: SurfaceKey,
    image: Arc<Image>,
    resting: ImageState,
}

impl RenderTarget {
    #[must_use]
    pub fn on<'a>(&'a mut self, queue: &'a mut DeviceQueue) -> QueuedTarget<'a> {
        QueuedTarget::new(self, queue)
    }

    #[must_use]
    pub fn presenting(
        key: SurfaceKey,
        acquired: AcquiredImage,
        color_space: vk::ColorSpaceKHR,
    ) -> Self {
        Self {
            key,
            image: RenderTargetClaim::new(acquired.image()),
            color_space,
            refresh_cycle: None,
            sync: TargetSync::Presenting {
                acquired,
                stage: PresentingStage::Acquired,
            },
            external: HashMap::new(),
            _lent_by: None,
        }
    }

    pub fn hosted(
        key: SurfaceKey,
        image: HostImage,
        color_space: vk::ColorSpaceKHR,
    ) -> Result<Self, Error> {
        let HostImage {
            image,
            entry,
            exit,
            ready,
        } = image;
        image.device().require_same_device(ready.device())?;
        Ok(Self {
            key,
            image,
            color_space,
            refresh_cycle: None,
            sync: TargetSync::Hosted {
                entry,
                exit,
                stage: HostedStage::Signaled(ready),
                image_count: NonZeroUsize::MIN,
            },
            external: HashMap::new(),
            _lent_by: None,
        })
    }

    pub fn bind_external(&mut self, id: ExternalImageId, image: BoundExternalImage) {
        let _bound_for_an_earlier_frame = self.external.insert(id, image);
    }

    pub fn take_external_bindings(&mut self) -> ExternalBindings {
        std::mem::take(&mut self.external)
    }

    #[must_use]
    pub const fn key(&self) -> &SurfaceKey {
        &self.key
    }

    pub(crate) fn image(&self) -> &Arc<Image> {
        &self.image
    }

    #[must_use]
    pub fn format(&self) -> ImageFormat {
        self.image.format()
    }

    pub fn extent(&self) -> vk::Extent2D {
        self.image.extent()
    }

    #[must_use]
    pub fn device(&self) -> &Arc<Device> {
        self.image.device()
    }

    #[must_use]
    pub const fn color_space(&self) -> vk::ColorSpaceKHR {
        self.color_space
    }

    #[must_use]
    pub const fn with_refresh_cycle(mut self, refresh_cycle: Option<Duration>) -> Self {
        self.refresh_cycle = refresh_cycle;
        self
    }

    #[must_use]
    pub const fn refresh_cycle(&self) -> Option<Duration> {
        self.refresh_cycle
    }

    #[must_use]
    pub const fn keeps_its_pixels(&self) -> bool {
        matches!(self.sync, TargetSync::Kept { .. })
    }

    #[must_use]
    pub const fn with_image_count(mut self, count: NonZeroUsize) -> Self {
        match &mut self.sync {
            TargetSync::Kept { image_count, .. } | TargetSync::Hosted { image_count, .. } => {
                *image_count = count;
            }
            TargetSync::Presenting { .. } => {}
        }
        self
    }

    #[must_use]
    pub fn image_count(&self) -> usize {
        match &self.sync {
            TargetSync::Presenting { acquired, .. } => acquired.swapchain_image_count(),
            TargetSync::Kept { image_count, .. } | TargetSync::Hosted { image_count, .. } => {
                image_count.get()
            }
        }
    }

    #[must_use]
    pub fn supports_usage(&self, required: vk::ImageUsageFlags) -> bool {
        self.image.supports_usage(required)
    }

    #[must_use]
    pub fn starts_from_its_pixels(&self) -> bool {
        matches!(&self.sync, TargetSync::Hosted { entry, .. } if entry.layout != vk::ImageLayout::UNDEFINED)
    }

    pub fn into_presentation(self) -> Result<FinishedDrawing, Error> {
        match self.sync {
            TargetSync::Presenting {
                acquired,
                stage: PresentingStage::Drawn,
                ..
            } => {
                // SAFETY: The target reaches the drawn stage only in `submit_with_render_target`, which submitted the one
                // batch that waited on the ready semaphore of `acquired`, signals its finished semaphore after every write,
                // and left the image in `PRESENT_SRC_KHR` on the device queue family through `rest_render_target`.
                Ok(unsafe { FinishedDrawing::new(acquired) })
            }
            TargetSync::Kept { .. }
            | TargetSync::Hosted { .. }
            | TargetSync::Presenting {
                stage: PresentingStage::Acquired,
                ..
            } => Err(RenderTargetError::NotDrawn.into()),
        }
    }
}

impl RecordableImage for RenderTarget {
    fn recorded_image(&self) -> RecordedImage<'_> {
        RecordedImage::of(&self.image)
    }
}

impl Recording {
    pub fn track_render_target(&mut self, target: &RenderTarget) -> Result<(), Error> {
        if self.render_target.is_some() {
            return Err(RenderTargetError::SecondTarget.into());
        }
        let resting = match &target.sync {
            TargetSync::Kept { resting, .. } => {
                self.track(&target.image, *resting)?;
                *resting
            }
            TargetSync::Presenting {
                stage: PresentingStage::Acquired,
                ..
            } => {
                let undefined = ImageState::new(vk::ImageLayout::UNDEFINED, QueueFamily::Device);
                self.track(&target.image, undefined)?;
                PRESENTABLE
            }
            TargetSync::Hosted {
                entry,
                exit,
                stage: HostedStage::Signaled(_),
                ..
            } => {
                self.track(&target.image, *entry)?;
                *exit
            }
            TargetSync::Presenting {
                stage: PresentingStage::Drawn,
                ..
            }
            | TargetSync::Hosted {
                stage: HostedStage::Drawn,
                ..
            } => return Err(RenderTargetError::Drawn.into()),
        };
        self.render_target = Some(TrackedRenderTarget {
            key: target.key.clone(),
            image: target.image.clone(),
            resting,
        });
        Ok(())
    }

    pub(super) fn rest_render_target(&mut self) -> Result<Option<SurfaceKey>, Error> {
        let Some(tracked) = self.render_target.take() else {
            return Ok(None);
        };
        self.transition(&tracked.image, tracked.resting)?;
        Ok(Some(tracked.key))
    }
}

impl Recorded {
    pub fn submit_as_render_target(
        self,
        queue: &mut DeviceQueue,
        image: &Arc<Image>,
        resting: vk::ImageLayout,
        color_space: vk::ColorSpaceKHR,
    ) -> Result<(Submitted, RenderTarget), Error> {
        let resting = ImageState::new(resting, QueueFamily::Device);
        self.submit_as_new_render_target(queue, image, resting, color_space, None)
    }

    pub fn submit_as_host_image(
        self,
        queue: &mut DeviceQueue,
        image: &Arc<Image>,
        exit: ImageState,
    ) -> Result<(Submitted, HostImage), Error> {
        if self.render_target.is_some() {
            return Err(RenderTargetError::NotSubmitted.into());
        }
        let entry = self.final_state(image).ok_or(Error::ForeignObject)?;
        let claim = RenderTargetClaim::new(image);
        let ready = Semaphore::new(self.commands.device())?;
        let signals = [ready.handle()];
        // SAFETY: The batch does not wait for a semaphore. The semaphore it signals was created just above, so it is
        // unsignaled and does not have a pending operation. The submission has an `Arc` of the semaphore until it
        // completes.
        let mut submitted =
            unsafe { self.submit_claiming_batch(queue, &[], &[], &signals, Some(&claim)) }?;
        submitted.hold_semaphore(ready.clone());
        // SAFETY: The batch submitted above signals the semaphore on the queue of its device, and only the returned
        // host image has the semaphore apart from that submission, which only holds it.
        let ready = unsafe { SignaledSemaphore::assume(ready) };
        let host = HostImage {
            image: claim,
            entry,
            exit,
            ready,
        };
        Ok((submitted, host))
    }

    pub(crate) fn submit_as_new_render_target(
        self,
        queue: &mut DeviceQueue,
        image: &Arc<Image>,
        resting: ImageState,
        color_space: vk::ColorSpaceKHR,
        lent_by: Option<LentRelease>,
    ) -> Result<(Submitted, RenderTarget), Error> {
        if self.render_target.is_some() {
            return Err(RenderTargetError::NotSubmitted.into());
        }
        match self.final_state(image) {
            None => return Err(Error::ForeignObject),
            Some(state) if state != resting => {
                return Err(RenderTargetError::NotResting { state, resting }.into());
            }
            Some(_) => {}
        }
        let claim = RenderTargetClaim::new(image);
        let ready = Semaphore::new(self.commands.device())?;
        let signals = [ready.handle()];
        // SAFETY: The batch does not wait for a semaphore. The semaphore it signals was created just above, so it is
        // unsignaled and does not have a pending operation. The submission has an `Arc` of the semaphore until it
        // completes.
        let mut submitted =
            unsafe { self.submit_claiming_batch(queue, &[], &[], &signals, Some(&claim)) }?;
        submitted.hold_semaphore(ready.clone());
        let target = RenderTarget {
            key: SurfaceKey::unique(),
            image: claim,
            color_space,
            refresh_cycle: None,
            sync: TargetSync::Kept {
                resting,
                ready,
                image_count: NonZeroUsize::MIN,
            },
            external: HashMap::new(),
            _lent_by: lent_by,
        };
        Ok((submitted, target))
    }

    pub fn submit_with_render_target(
        mut self,
        queue: &mut DeviceQueue,
        target: &mut RenderTarget,
    ) -> Result<Submitted, Error> {
        if self.render_target.take().as_ref() != Some(&target.key) {
            return Err(RenderTargetError::NotTracked.into());
        }
        match &mut target.sync {
            TargetSync::Kept { ready, .. } => {
                let next = Semaphore::new(self.commands.device())?;
                let waits = [ready.handle()];
                let signals = [next.handle()];
                // SAFETY: The ready semaphore of a kept render target always has a pending signal: the submission that
                // created the target signals the first one, and each submission with the target signals the next one,
                // which replaces the one it waited on. The target is borrowed mutably here, so only this batch waits
                // on it. The semaphore that the batch signals was created just above. The submission has an `Arc` of
                // both semaphores until it completes.
                let mut submitted = unsafe {
                    self.submit_batch(
                        queue,
                        &waits,
                        &[vk::PipelineStageFlags::ALL_COMMANDS],
                        &signals,
                    )
                }?;
                let waited = std::mem::replace(ready, next.clone());
                submitted.hold_semaphore(waited);
                submitted.hold_semaphore(next);
                Ok(submitted)
            }
            TargetSync::Presenting {
                acquired,
                stage: stage @ PresentingStage::Acquired,
                ..
            } => {
                // SAFETY: The target is borrowed mutably and moves to the drawn stage here, after which it refuses
                // every further submission, so this is the only batch submitted with `acquired`.
                let submitted = unsafe { self.submit_drawing_of(queue, acquired) }?;
                *stage = PresentingStage::Drawn;
                Ok(submitted)
            }
            TargetSync::Presenting {
                stage: PresentingStage::Drawn,
                ..
            } => Err(RenderTargetError::Drawn.into()),
            TargetSync::Hosted { stage, .. } => {
                match std::mem::replace(stage, HostedStage::Drawn) {
                    HostedStage::Signaled(ready) => {
                        let waits = [ready.handle()];
                        // SAFETY: The ready semaphore of a hosted target has a pending signal that nothing else waits
                        // on, as `SignaledSemaphore` guarantees, and the target moves to the drawn stage above, after
                        // which it refuses every further submission, so only this batch waits on it. The batch signals
                        // nothing. The submission holds the semaphore until it completes.
                        let mut submitted = unsafe {
                            self.submit_batch(
                                queue,
                                &waits,
                                &[vk::PipelineStageFlags::ALL_COMMANDS],
                                &[],
                            )
                        }?;
                        submitted.hold_semaphore(ready.into_waited());
                        Ok(submitted)
                    }
                    HostedStage::Drawn => Err(RenderTargetError::Drawn.into()),
                }
            }
        }
    }
}
