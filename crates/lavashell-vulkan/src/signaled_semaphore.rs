// SPDX-License-Identifier: GPL-3.0-only
use crate::sync::Fence;
use crate::{Device, Error, Semaphore, Submission};
use ash::vk;
use std::mem::ManuallyDrop;
use std::sync::Arc;

pub struct SignaledSemaphore {
    semaphore: ManuallyDrop<Arc<Semaphore>>,
}

impl SignaledSemaphore {
    /// # Safety
    /// `semaphore` is signaled or has a pending signal on the queue of its device, and nothing else waits on that
    /// signal.
    #[must_use]
    pub unsafe fn assume(semaphore: Arc<Semaphore>) -> Self {
        Self {
            semaphore: ManuallyDrop::new(semaphore),
        }
    }

    pub(crate) fn handle(&self) -> vk::Semaphore {
        self.semaphore.handle()
    }

    pub(crate) fn device(&self) -> &Arc<Device> {
        self.semaphore.device()
    }

    pub(crate) fn into_waited(self) -> Arc<Semaphore> {
        let mut waited = ManuallyDrop::new(self);
        // SAFETY: Handing the semaphore on by value needs a take, because `SignaledSemaphore` implements `Drop`. An
        // `Option` in its place would give every reader of a live `SignaledSemaphore` a semaphore that may be gone.
        // `ManuallyDrop::take` requires that the field is not used again: `waited` never drops, so its `drop` does not
        // read the field, and nothing else reads it after this line.
        unsafe { ManuallyDrop::take(&mut waited.semaphore) }
    }
}

impl Drop for SignaledSemaphore {
    fn drop(&mut self) {
        // SAFETY: `drop` gets the semaphore only behind `&mut self`, so handing it on by value needs a take, for the
        // reason given in `into_waited`. `ManuallyDrop::take` requires that the field is not used again: it runs once,
        // here in `drop`, and nothing reads `self.semaphore` after it.
        let semaphore = unsafe { ManuallyDrop::take(&mut self.semaphore) };
        if semaphore.device().is_lost() {
            return;
        }
        if let Err(error) = wait_unused_signal(semaphore)
            && !error.is_device_lost()
        {
            log::error!("a semaphore is released with a signal that nothing waited on: {error}");
        }
    }
}

fn wait_unused_signal(semaphore: Arc<Semaphore>) -> Result<(), Error> {
    let device = Arc::clone(semaphore.device());
    let fence = Fence::new(&device)?;
    let waits = [semaphore.handle()];
    let stages = [vk::PipelineStageFlags::ALL_COMMANDS];
    let info = vk::SubmitInfo::default()
        .wait_semaphores(&waits)
        .wait_dst_stage_mask(&stages);
    // SAFETY: The semaphore comes from a `SignaledSemaphore`, so it has a pending signal and nothing else waits on it.
    // The batch signals nothing. The submission below holds the semaphore until its fence signals.
    unsafe { device.submit(&info, &fence) }?;
    Submission::new(fence).holding(semaphore).wait()
}

impl Device {
    pub fn signal_semaphore(self: &Arc<Self>) -> Result<SignaledSemaphore, Error> {
        let semaphore = Semaphore::new(self)?;
        let fence = Fence::new(self)?;
        let signals = [semaphore.handle()];
        let info = vk::SubmitInfo::default().signal_semaphores(&signals);
        // SAFETY: The batch waits on nothing. The semaphore it signals was created just above, so it is unsignaled and
        // has no pending operation. The submission below holds the semaphore until its fence signals.
        unsafe { self.submit(&info, &fence) }?;
        Submission::new(fence)
            .holding(Arc::clone(&semaphore))
            .wait()?;
        // SAFETY: The batch above signaled the semaphore and completed. Only this function has the semaphore, so nothing
        // waits on that signal.
        Ok(unsafe { SignaledSemaphore::assume(semaphore) })
    }
}
