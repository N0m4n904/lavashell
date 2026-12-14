// SPDX-License-Identifier: GPL-3.0-only
use crate::{Commands, DeviceQueue, Error, ExternalRelease, Status, Submitted};
use std::mem::ManuallyDrop;
use std::sync::Arc;

pub trait ReleaseLender: Send + Sync {
    fn take_back(&self, release: ExternalRelease);
}

pub struct LentRelease {
    release: ManuallyDrop<ExternalRelease>,
    lender: Arc<dyn ReleaseLender>,
}

pub struct PendingReturn {
    submitted: Submitted,
    lent: LentRelease,
}

impl LentRelease {
    #[must_use]
    pub fn new(release: ExternalRelease, lender: Arc<dyn ReleaseLender>) -> Self {
        Self {
            release: ManuallyDrop::new(release),
            lender,
        }
    }

    #[must_use]
    pub fn release(&self) -> &ExternalRelease {
        &self.release
    }
}

impl Drop for LentRelease {
    fn drop(&mut self) {
        // SAFETY: `drop` gets the release only behind `&mut self`, so handing it back by value needs a take. The safe
        // form, an `Option` taken here, was tried and gave every reader of a live `LentRelease` a release that may be
        // gone, a state no live value is in. `ManuallyDrop::take` requires that the field is not used again: it runs
        // once, here in `drop`, and nothing reads `self.release` after it.
        let release = unsafe { ManuallyDrop::take(&mut self.release) };
        self.lender.take_back(release);
    }
}

impl PendingReturn {
    pub(crate) fn new(submitted: Submitted, lent: LentRelease) -> Self {
        Self { submitted, lent }
    }

    pub fn status(&self, queue: &mut DeviceQueue) -> Result<Status, Error> {
        self.submitted.status(queue)
    }

    pub fn finish(self, queue: &mut DeviceQueue) -> Result<Commands, Error> {
        let commands = queue.wait_for(self.submitted)?;
        drop(self.lent);
        Ok(commands)
    }
}
