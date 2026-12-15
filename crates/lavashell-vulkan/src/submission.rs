// SPDX-License-Identifier: GPL-3.0-only
use crate::device_queue::retirement::{RetirementWork, Retiring};
use crate::sync::{Fence, SyncFdSemaphore};
use crate::{DeviceQueue, Error, Semaphore, Status, SubmissionId};
use std::any::Any;
use std::os::fd::OwnedFd;
use std::sync::Arc;

pub struct Submission {
    pending: Option<PendingSubmission>,
}

struct PendingSubmission {
    fence: Fence,
    signaled: Option<SyncFdSemaphore>,
    held: Vec<Arc<Semaphore>>,
}

pub struct SyncFdSignal {
    pub submission: Submission,
    pub fence: Option<OwnedFd>,
}

impl Submission {
    pub(crate) fn new(fence: Fence) -> Self {
        Self {
            pending: Some(PendingSubmission {
                fence,
                signaled: None,
                held: Vec::new(),
            }),
        }
    }

    pub(crate) fn signaling(mut self, semaphore: SyncFdSemaphore) -> Self {
        if let Some(pending) = &mut self.pending {
            pending.signaled = Some(semaphore);
        }
        self
    }

    pub(crate) fn set_signaled(&mut self, semaphore: SyncFdSemaphore) {
        if let Some(pending) = &mut self.pending {
            pending.signaled = Some(semaphore);
        }
    }

    pub(crate) fn signaled(&self) -> Option<&SyncFdSemaphore> {
        self.pending
            .as_ref()
            .and_then(|pending| pending.signaled.as_ref())
    }

    #[must_use]
    pub fn holding(mut self, semaphore: Arc<Semaphore>) -> Self {
        self.push_held(semaphore);
        self
    }

    pub(crate) fn push_held(&mut self, semaphore: Arc<Semaphore>) {
        if let Some(pending) = &mut self.pending {
            pending.held.push(semaphore);
        }
    }

    pub(crate) fn retire_with(mut self, payload: Box<dyn Any + Send>) {
        let Some(PendingSubmission {
            fence,
            signaled,
            held,
        }) = self.pending.take()
        else {
            return;
        };
        let device = Arc::clone(fence.device());
        let retiring = Retiring::new(vec![fence], None, Box::new((signaled, held, payload)));
        device.retire(RetirementWork::Fenced(retiring));
    }

    pub(crate) fn take_parts(mut self) -> Option<(Fence, Box<dyn Any + Send>)> {
        let PendingSubmission {
            fence,
            signaled,
            held,
        } = self.pending.take()?;
        Some((fence, Box::new((signaled, held))))
    }

    #[must_use]
    pub fn id(&self) -> Option<SubmissionId> {
        self.pending
            .as_ref()
            .and_then(|pending| pending.fence.submission_id())
    }

    pub(crate) fn drop_completed_on(mut self, queue: &mut DeviceQueue) {
        if let Some(PendingSubmission {
            fence,
            signaled,
            held,
        }) = self.pending.take()
        {
            if let Some(id) = fence.submission_id() {
                queue.forget_submission(id);
            }
            drop(held);
            drop(signaled);
            drop(fence);
        }
    }

    pub fn status(&self, queue: &mut DeviceQueue) -> Result<Status, Error> {
        match &self.pending {
            Some(pending) => queue.fence_status(&pending.fence),
            None => Ok(Status::Complete),
        }
    }

    pub fn poll_status(&self) -> Result<Status, Error> {
        match &self.pending {
            Some(pending) => pending.fence.status_raw(),
            None => Ok(Status::Complete),
        }
    }

    pub(crate) fn wait_on(&self, queue: &mut DeviceQueue) -> Result<(), Error> {
        match &self.pending {
            Some(pending) => queue.wait_fence(&pending.fence),
            None => Ok(()),
        }
    }
}

impl Drop for Submission {
    fn drop(&mut self) {
        let Some(PendingSubmission {
            fence,
            signaled,
            held,
        }) = self.pending.take()
        else {
            return;
        };
        let device = Arc::clone(fence.device());
        let retiring = Retiring::new(vec![fence], None, Box::new((signaled, held)));
        device.retire(RetirementWork::Fenced(retiring));
    }
}
