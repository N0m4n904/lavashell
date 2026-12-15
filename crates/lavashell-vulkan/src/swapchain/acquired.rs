// SPDX-License-Identifier: GPL-3.0-only
use super::{Fit, SwapchainHandle};
use crate::device_queue::retirement::RetirementWork;
use crate::sync::Fence;
use crate::{
    Device, DeviceQueue, Error, Image, ImageState, QueueFamily, Recorded, Semaphore, Status,
    Submission, Submitted,
};
use ash::vk;
use std::sync::Arc;

pub(crate) const PRESENTABLE: ImageState =
    ImageState::new(vk::ImageLayout::PRESENT_SRC_KHR, QueueFamily::Device);

#[derive(Clone)]
pub(super) struct FrameSemaphores {
    pub(super) ready: Arc<Semaphore>,
    pub(super) finished: Arc<Semaphore>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum AcquiredState {
    Acquired,
    Submitted,
    Presented,
}

pub struct AcquiredImage {
    pub(super) index: u32,
    pub(super) fit: Fit,
    pub(super) image: Arc<Image>,
    pub(super) semaphores: FrameSemaphores,
    pub(super) owner: Arc<SwapchainHandle>,
    pub(super) state: AcquiredState,
}

pub struct FinishedDrawing {
    pub(super) image: AcquiredImage,
    pub(super) drawing: Option<Submitted>,
}

pub(super) struct FrameInFlight {
    pub(super) completion: Option<Arc<Submission>>,
    pub(super) presented: Fence,
    pub(super) semaphores: FrameSemaphores,
    pub(super) drawing: Option<Submitted>,
}

impl FrameSemaphores {
    pub(super) fn new(device: &Arc<Device>) -> Result<Self, Error> {
        Ok(Self {
            ready: Semaphore::new(device)?,
            finished: Semaphore::new(device)?,
        })
    }
}

impl AcquiredImage {
    #[must_use]
    pub fn index(&self) -> u32 {
        self.index
    }

    #[must_use]
    pub fn fit(&self) -> Fit {
        self.fit
    }

    #[must_use]
    pub fn image(&self) -> &Arc<Image> {
        &self.image
    }

    #[must_use]
    pub fn swapchain_image_count(&self) -> usize {
        self.owner.image_count
    }

    #[must_use]
    pub fn ready_semaphore(&self) -> vk::Semaphore {
        self.semaphores.ready.handle()
    }

    #[must_use]
    pub fn finished_semaphore(&self) -> vk::Semaphore {
        self.semaphores.finished.handle()
    }
}

impl Drop for AcquiredImage {
    fn drop(&mut self) {
        let pending_semaphore = match self.state {
            AcquiredState::Presented => return,
            AcquiredState::Acquired => Arc::clone(&self.semaphores.ready),
            AcquiredState::Submitted => Arc::clone(&self.semaphores.finished),
        };
        let index = self.index;
        let owner = Arc::clone(&self.owner);
        let owner_for_release = Arc::clone(&self.owner);
        let semaphores = self.semaphores.clone();
        let device = Arc::clone(self.owner.device());
        device.retire(RetirementWork::ConsumeSemaphore {
            semaphore: pending_semaphore,
            on_complete: Some(Box::new(move |queue| {
                owner_for_release.release_image(queue, index);
            })),
            payload: Box::new((semaphores, owner)),
        });
    }
}

impl FinishedDrawing {
    /// # Safety
    /// A submission on the device queue waited on the ready semaphore from `image`. A later submission on that queue
    /// has a pending signal of the finished semaphore from `image`. Every write to the image comes before that signal.
    /// The submitted work leaves the image in `PRESENT_SRC_KHR` on the device queue family. No other wait consumes the
    /// signal.
    #[must_use]
    pub(crate) unsafe fn new(image: AcquiredImage) -> Self {
        Self {
            image,
            drawing: None,
        }
    }
}

impl Recorded {
    pub fn submit_for_presentation(
        self,
        queue: &mut DeviceQueue,
        mut image: AcquiredImage,
    ) -> Result<FinishedDrawing, Error> {
        // SAFETY: `image` is consumed by the drawing returned here, so no other batch waits on its ready semaphore or
        // signals its finished semaphore.
        let drawing = unsafe { self.submit_drawing_of(queue, &mut image) }?;
        Ok(FinishedDrawing {
            image,
            drawing: Some(drawing),
        })
    }

    /// # Safety
    /// No other batch was or will be submitted with `image`.
    pub(crate) unsafe fn submit_drawing_of(
        self,
        queue: &mut DeviceQueue,
        image: &mut AcquiredImage,
    ) -> Result<Submitted, Error> {
        match self.final_state(&image.image) {
            None => return Err(Error::ForeignObject),
            Some(state) if state != PRESENTABLE => return Err(Error::NotPresentable(state.layout)),
            Some(_) => {}
        }
        let waits = [image.ready_semaphore()];
        let signals = [image.finished_semaphore()];
        // SAFETY: The acquisition that returned `image` signals its ready semaphore. Only this batch waits on it, as the
        // caller guarantees that no other batch is submitted with `image`. The swapchain gives a finished semaphore to an acquired image only while it
        // is unsignaled and does not have a pending operation. `FinishedDrawing` holds both semaphores until the frame completes.
        let submitted = unsafe {
            self.submit_batch(
                queue,
                &waits,
                &[vk::PipelineStageFlags::COLOR_ATTACHMENT_OUTPUT],
                &signals,
            )
        }?;
        image.state = AcquiredState::Submitted;
        Ok(submitted)
    }
}

impl FrameInFlight {
    pub(super) fn release_completed_drawing(
        &mut self,
        queue: &mut DeviceQueue,
    ) -> Result<Status, Error> {
        if let Some(completion) = &self.completion {
            if completion.status(queue)? == Status::Pending {
                return Ok(Status::Pending);
            }
            self.completion = None;
            self.drawing = None;
        }
        Ok(Status::Complete)
    }

    pub(super) fn status(&mut self, queue: &mut DeviceQueue) -> Result<Status, Error> {
        if self.release_completed_drawing(queue)? == Status::Complete
            && queue.fence_status(&self.presented)? == Status::Complete
        {
            Ok(Status::Complete)
        } else {
            Ok(Status::Pending)
        }
    }
}
