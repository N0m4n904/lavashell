// SPDX-License-Identifier: GPL-3.0-only
pub(crate) mod retirement;

use crate::fd::exported_fd;
use crate::sync::{Fence, SyncFdSemaphore};
use crate::{
    Commands, Device, Error, GpuTimer, Semaphore, SpanTime, Status, Submission, Submitted,
    SyncFdSignal,
};
use ash::vk;
use retirement::{
    Cleanup, CloseOutcome, RetirementReceiver, RetirementWork, Retiring, wait_fences,
};
use std::any::Any;
use std::collections::VecDeque;
use std::os::fd::OwnedFd;
use std::sync::Arc;

struct PendingSemaphore {
    semaphore: Arc<Semaphore>,
    on_complete: Option<Cleanup>,
    payload: Box<dyn Any + Send>,
}

pub struct DeviceQueue {
    device: Arc<Device>,
    raw: vk::Queue,
    lost: bool,
    retired: bool,
    retirements_rx: RetirementReceiver,
    pending: VecDeque<Retiring>,
    unsubmitted_semaphores: VecDeque<PendingSemaphore>,
    until_idle: Vec<Box<dyn Any + Send>>,
    rejected_present_fences: Vec<Fence>,
}

impl DeviceQueue {
    pub(crate) fn new(
        device: Arc<Device>,
        raw: vk::Queue,
        retirements_rx: RetirementReceiver,
    ) -> Self {
        Self {
            device,
            raw,
            lost: false,
            retired: false,
            retirements_rx,
            pending: VecDeque::new(),
            unsubmitted_semaphores: VecDeque::new(),
            until_idle: Vec::new(),
            rejected_present_fences: Vec::new(),
        }
    }

    #[must_use]
    pub fn device(&self) -> &Arc<Device> {
        &self.device
    }

    #[must_use]
    pub const fn is_lost(&self) -> bool {
        self.lost
    }

    pub(crate) fn note_status(&mut self, status: vk::Result) {
        if status == vk::Result::ERROR_DEVICE_LOST {
            self.lost = true;
        }
    }

    pub(crate) fn observe_result<T>(
        &mut self,
        result: ash::prelude::VkResult<T>,
    ) -> ash::prelude::VkResult<T> {
        if let Err(status) = result {
            self.note_status(status);
        }
        result
    }

    pub(crate) fn observe_error(&mut self, error: &Error) {
        if error.is_device_lost() {
            self.lost = true;
        }
    }

    pub(crate) fn fence_status(&mut self, fence: &Fence) -> Result<Status, Error> {
        let status = fence.status_raw();
        if let Err(error) = &status {
            self.observe_error(error);
        }
        status
    }

    pub(crate) fn wait_fence(&mut self, fence: &Fence) -> Result<(), Error> {
        if self.lost {
            return Err(Error::WaitFence(vk::Result::ERROR_DEVICE_LOST));
        }
        let waited = fence.wait_raw();
        if let Err(error) = &waited {
            self.observe_error(error);
        }
        waited
    }

    /// # Safety
    /// Every command buffer in `info` finished recording on `self.device` and lives until `fence` signals.
    /// Each semaphore in `info`'s wait list has a pending signal, and only this batch waits on it. Each
    /// semaphore in `info`'s signal list is unsignaled and has no pending operation. Every referenced
    /// resource and semaphore lives until `fence` signals. `fence` is unsignaled and unused.
    pub(crate) unsafe fn submit(
        &mut self,
        info: &vk::SubmitInfo<'_>,
        fence: &Fence,
    ) -> Result<(), Error> {
        // SAFETY: `&mut self` grants exclusive access to `self.raw`, satisfying Vulkan external
        // synchronization on the queue. The caller guarantees the validity and lifetimes of `info`
        // and `fence`. ash 0.38 offers vkQueueSubmit only as an unsafe function.
        let result = unsafe {
            self.device
                .ash()
                .queue_submit(self.raw, std::slice::from_ref(info), fence.handle())
        };
        self.observe_result(result).map_err(Error::Submit)
    }

    /// # Safety
    /// The caller guarantees all `vkQueuePresentKHR` preconditions on `info` and `functions`,
    /// including swapchain external synchronization and semaphore/fence lifetimes.
    pub(crate) unsafe fn present(
        &mut self,
        functions: &ash::khr::swapchain::Device,
        info: &vk::PresentInfoKHR<'_>,
    ) -> ash::prelude::VkResult<bool> {
        // SAFETY: `&mut self` grants exclusive access to `self.raw`, satisfying Vulkan external
        // synchronization on the queue. The caller guarantees the `PresentInfoKHR` preconditions.
        // ash 0.38 offers vkQueuePresentKHR only as an unsafe function.
        let result = unsafe { functions.queue_present(self.raw, info) };
        self.observe_result(result)
    }

    pub fn signal(&mut self) -> Result<Submission, Error> {
        let fence = Fence::new(&self.device)?;
        // SAFETY: The batch has no command buffers, waits on nothing and signals nothing.
        unsafe { self.submit(&vk::SubmitInfo::default(), &fence) }?;
        Ok(Submission::new(fence))
    }

    pub fn signal_sync_fd(&mut self) -> Result<SyncFdSignal, Error> {
        let semaphore = SyncFdSemaphore::new(&self.device)?;
        let fence = Fence::new(&self.device)?;
        let signals = [semaphore.handle()];
        // SAFETY: The batch has no command buffers and waits on nothing. The semaphore it signals
        // was created just above, so it is unsignaled and has no pending operation. The submission
        // holds the semaphore until its fence signals.
        unsafe {
            self.submit(
                &vk::SubmitInfo::default().signal_semaphores(&signals),
                &fence,
            )
        }?;
        let submission = Submission::new(fence).signaling(semaphore);
        let fence = self.export_signal(&submission)?;
        Ok(SyncFdSignal { submission, fence })
    }

    pub(crate) fn export_signal(
        &mut self,
        submission: &Submission,
    ) -> Result<Option<OwnedFd>, Error> {
        let Some(semaphore) = submission.signaled() else {
            return Ok(None);
        };
        let functions = ash::khr::external_semaphore_fd::Device::new(
            self.device.instance().ash(),
            self.device.ash(),
        );
        let info = vk::SemaphoreGetFdInfoKHR::default()
            .semaphore(semaphore.handle())
            .handle_type(vk::ExternalSemaphoreHandleTypeFlags::SYNC_FD);
        // SAFETY: ash 0.38 offers vkGetSemaphoreFdKHR only as an unsafe function. The device has the extension enabled,
        // as `SyncFdSemaphore::new` required. The semaphore was created exportable as a sync fd. A sync fd export needs
        // a pending signal operation: a submission holds its signaled semaphore only after a batch that signals it.
        let raw = self
            .observe_result(unsafe { functions.get_semaphore_fd(&info) })
            .map_err(Error::ExportSemaphore)?;
        // SAFETY: `raw` comes from the export above, and a sync fd export hands its descriptor to the caller alone.
        Ok(unsafe { exported_fd(raw) })
    }

    pub fn poll_retired(&mut self) {
        self.intake_retirements();
        if self.lost {
            self.discard_all_on_device_loss();
            return;
        }
        if let Err(error) = self.retry_unsubmitted_semaphores() {
            if self.lost {
                self.discard_all_on_device_loss();
                return;
            }
            log::error!(
                "cannot submit a wait for a retired semaphore; deferring until retry: {error}"
            );
        }
        if self.lost {
            self.discard_all_on_device_loss();
            return;
        }
        let queued = std::mem::take(&mut self.pending);
        let mut remaining = VecDeque::new();
        let mut completed = Vec::new();
        for entry in queued {
            if self.lost {
                drop(entry.cleanup);
                drop(entry.payload);
                drop(entry.fences);
                continue;
            }
            if self.all_fences_complete(&entry.fences) {
                completed.push(entry);
            } else {
                remaining.push_back(entry);
            }
        }
        self.pending = remaining;
        if self.lost {
            self.discard_all_on_device_loss();
            for entry in completed {
                drop(entry.cleanup);
                drop(entry.payload);
                drop(entry.fences);
            }
            return;
        }
        for entry in completed {
            if let Some(cleanup) = entry.cleanup {
                cleanup(self);
            }
            drop(entry.payload);
            drop(entry.fences);
        }
        self.poll_rejected_present_fences();
    }

    pub fn wait_until_idle(&mut self) -> Result<(), Error> {
        self.intake_retirements();
        if self.lost {
            self.discard_all_on_device_loss();
            return Err(Error::WaitIdle(vk::Result::ERROR_DEVICE_LOST));
        }
        let semaphore_error = self.retry_unsubmitted_semaphores().err();
        if self.lost {
            self.discard_all_on_device_loss();
            return Err(Error::WaitIdle(vk::Result::ERROR_DEVICE_LOST));
        }
        if let Err(error) = self.queue_wait_idle() {
            if self.lost {
                self.discard_all_on_device_loss();
            }
            return Err(error);
        }
        self.until_idle.clear();
        self.drain_pending_waiting()?;
        self.poll_rejected_present_fences();
        match semaphore_error {
            Some(error) => Err(error),
            None => Ok(()),
        }
    }

    pub fn drain_retired(&mut self) -> Result<(), Error> {
        self.intake_retirements();
        if self.lost {
            self.discard_all_on_device_loss();
            return Ok(());
        }
        let semaphore_error = self.retry_unsubmitted_semaphores().err();
        if self.lost {
            self.discard_all_on_device_loss();
            return Ok(());
        }
        if !self.until_idle.is_empty() {
            if let Err(error) = self.queue_wait_idle() {
                if self.lost {
                    self.discard_all_on_device_loss();
                    return Ok(());
                }
                return Err(error);
            }
            self.until_idle.clear();
        }
        self.drain_pending_waiting()?;
        self.poll_rejected_present_fences();
        match semaphore_error {
            Some(error) => Err(error),
            None => Ok(()),
        }
    }

    pub fn retire_device(mut self) {
        self.finish_teardown();
    }

    pub fn wait_for(&mut self, submitted: Submitted) -> Result<Commands, Error> {
        submitted.wait_reclaim(self)
    }

    pub fn wait_for_timed(
        &mut self,
        submitted: Submitted,
        timer: &Arc<GpuTimer>,
    ) -> Result<(Commands, Vec<SpanTime>), Error> {
        submitted.wait_reclaim_timed(self, timer)
    }

    pub fn wait_for_submission(&mut self, submission: &Submission) -> Result<(), Error> {
        submission.wait_on(self)
    }

    pub(crate) fn push_retiring(&mut self, retiring: Retiring) {
        if self.lost {
            drop(retiring.cleanup);
            drop(retiring.payload);
            drop(retiring.fences);
        } else {
            self.pending.push_back(retiring);
        }
    }

    pub(crate) fn retire_until_idle(&mut self, payload: Box<dyn Any + Send>) {
        if self.lost {
            drop(payload);
        } else {
            self.until_idle.push(payload);
        }
    }

    pub(crate) fn track_rejected_present_fence(&mut self, fence: Fence) {
        if self.lost {
            drop(fence);
        } else {
            self.rejected_present_fences.push(fence);
        }
    }

    fn intake_retirements(&mut self) {
        let mut arrived = Vec::new();
        self.retirements_rx.drain(&mut arrived);
        for work in arrived {
            self.accept_work(work);
        }
    }

    fn accept_work(&mut self, work: RetirementWork) {
        match work {
            RetirementWork::Fenced(retiring) => self.push_retiring(retiring),
            RetirementWork::ConsumeSemaphore {
                semaphore,
                on_complete,
                payload,
            } => {
                self.consume_semaphore(PendingSemaphore {
                    semaphore,
                    on_complete,
                    payload,
                });
            }
            RetirementWork::AfterSubmitted(payload) => self.retire_after_submitted(payload),
            RetirementWork::DeviceLost => {
                self.lost = true;
            }
        }
    }

    fn retire_after_submitted(&mut self, payload: Box<dyn Any + Send>) {
        if self.lost {
            drop(payload);
            return;
        }
        match self.signal() {
            Ok(signal) => {
                if let Some((fence, signal_payload)) = signal.take_parts() {
                    self.push_retiring(Retiring::new(
                        vec![fence],
                        None,
                        Box::new((signal_payload, payload)),
                    ));
                }
            }
            Err(error) => {
                if !error.is_device_lost() {
                    log::error!(
                        "cannot submit a fence for a retired Vulkan resource; keeping it until queue idle: {error}"
                    );
                }
                self.retire_until_idle(payload);
            }
        }
    }

    fn retry_unsubmitted_semaphores(&mut self) -> Result<(), Error> {
        let queued = std::mem::take(&mut self.unsubmitted_semaphores);
        let mut first_error = None;
        for pending in queued {
            if let Err((pending, error)) = self.submit_semaphore_wait(pending) {
                self.unsubmitted_semaphores.push_back(pending);
                if first_error.is_none() {
                    first_error = Some(error);
                }
            }
        }
        match first_error {
            Some(error) => Err(error),
            None => Ok(()),
        }
    }

    fn consume_semaphore(&mut self, pending: PendingSemaphore) {
        if let Err((pending, error)) = self.submit_semaphore_wait(pending) {
            log::error!(
                "cannot submit a wait for a retired semaphore; deferring until retry: {error}"
            );
            self.unsubmitted_semaphores.push_back(pending);
        }
    }

    fn submit_semaphore_wait(
        &mut self,
        pending: PendingSemaphore,
    ) -> Result<(), (PendingSemaphore, Error)> {
        if self.lost {
            drop(pending.on_complete);
            drop(pending.payload);
            drop(pending.semaphore);
            return Ok(());
        }
        let fence = match Fence::new(&self.device) {
            Ok(fence) => fence,
            Err(error) => {
                self.observe_error(&error);
                if self.lost {
                    drop(pending.on_complete);
                    drop(pending.payload);
                    drop(pending.semaphore);
                    return Ok(());
                }
                return Err((pending, error));
            }
        };
        let waits = [pending.semaphore.handle()];
        let stages = [vk::PipelineStageFlags::ALL_COMMANDS];
        let info = vk::SubmitInfo::default()
            .wait_semaphores(&waits)
            .wait_dst_stage_mask(&stages);
        // SAFETY: The semaphore has a pending signal that nothing else waits on, as the sender
        // guarantees. The batch has no command buffers and signals nothing. The retiring entry
        // holds `semaphore` until `fence` signals.
        if let Err(error) = unsafe { self.submit(&info, &fence) } {
            drop(fence);
            if self.lost {
                drop(pending.on_complete);
                drop(pending.payload);
                drop(pending.semaphore);
                return Ok(());
            }
            return Err((pending, error));
        }
        self.push_retiring(Retiring::new(
            vec![fence],
            pending.on_complete,
            Box::new((pending.semaphore, pending.payload)),
        ));
        Ok(())
    }

    fn all_fences_complete(&mut self, fences: &[Fence]) -> bool {
        for fence in fences {
            match self.fence_status(fence) {
                Ok(Status::Complete) => {}
                Ok(Status::Pending) => return false,
                Err(error) => {
                    if !error.is_device_lost() {
                        log::error!("cannot read the status of a retiring fence: {error}");
                    }
                    return false;
                }
            }
        }
        true
    }

    fn poll_rejected_present_fences(&mut self) {
        if self.lost {
            self.rejected_present_fences.clear();
            return;
        }
        let tracked = std::mem::take(&mut self.rejected_present_fences);
        let mut remaining = Vec::new();
        for fence in tracked {
            if self.lost {
                drop(fence);
                continue;
            }
            match self.fence_status(&fence) {
                Ok(Status::Complete) => drop(fence),
                Ok(Status::Pending) => remaining.push(fence),
                Err(error) => {
                    if self.lost {
                        drop(fence);
                    } else {
                        log::error!("cannot read the status of a rejected present fence: {error}");
                        remaining.push(fence);
                    }
                }
            }
        }
        if self.lost {
            drop(remaining);
        } else {
            self.rejected_present_fences = remaining;
        }
    }

    fn queue_wait_idle(&mut self) -> Result<(), Error> {
        if self.lost {
            return Err(Error::WaitIdle(vk::Result::ERROR_DEVICE_LOST));
        }
        // SAFETY: ash 0.38 offers vkQueueWaitIdle only as an unsafe function. `&mut self` grants
        // exclusive access to `self.raw`, satisfying Vulkan external synchronization on the queue.
        let result = unsafe { self.device.ash().queue_wait_idle(self.raw) };
        self.observe_result(result).map_err(Error::WaitIdle)
    }

    fn discard_all_on_device_loss(&mut self) {
        self.until_idle.clear();
        for pending in self.unsubmitted_semaphores.drain(..) {
            drop(pending.on_complete);
            drop(pending.payload);
            drop(pending.semaphore);
        }
        for entry in self.pending.drain(..) {
            drop(entry.cleanup);
            drop(entry.payload);
            drop(entry.fences);
        }
        self.rejected_present_fences.clear();
    }

    fn finish_teardown_rejected_present_fences(&mut self) {
        self.poll_rejected_present_fences();
        if self.lost {
            self.rejected_present_fences.clear();
            return;
        }
        if !self.rejected_present_fences.is_empty() {
            std::mem::forget(std::mem::take(&mut self.rejected_present_fences));
        }
    }

    fn leak_uncompleted(&mut self) {
        std::mem::forget(std::mem::take(&mut self.pending));
        std::mem::forget(std::mem::take(&mut self.unsubmitted_semaphores));
        std::mem::forget(std::mem::take(&mut self.until_idle));
        std::mem::forget(std::mem::take(&mut self.rejected_present_fences));
    }

    fn drain_pending_waiting(&mut self) -> Result<(), Error> {
        loop {
            self.intake_retirements();
            if self.pending.is_empty() {
                return Ok(());
            }
            if self.lost {
                self.discard_all_on_device_loss();
                return Ok(());
            }
            let Some(entry) = self.pending.pop_front() else {
                return Ok(());
            };
            match wait_fences(&entry.fences) {
                Ok(()) => {
                    if let Some(cleanup) = entry.cleanup {
                        cleanup(self);
                    }
                    drop(entry.payload);
                    drop(entry.fences);
                }
                Err(error) => {
                    self.observe_error(&error);
                    if self.lost {
                        drop(entry.cleanup);
                        drop(entry.payload);
                        drop(entry.fences);
                        self.discard_all_on_device_loss();
                    } else {
                        self.pending.push_front(entry);
                    }
                    return Err(error);
                }
            }
        }
    }

    fn drain_for_teardown(&mut self) -> Result<(), Error> {
        loop {
            self.intake_retirements();
            if self.lost {
                self.discard_all_on_device_loss();
                return Ok(());
            }
            if let Err(error) = self.retry_unsubmitted_semaphores() {
                if self.lost {
                    self.discard_all_on_device_loss();
                    return Ok(());
                }
                log::error!(
                    "cannot submit a wait for a retired Vulkan semaphore during teardown; keeping live handles alive: {error}"
                );
                return Err(error);
            }
            let needs_idle = !self.until_idle.is_empty()
                || !self.rejected_present_fences.is_empty()
                || Arc::strong_count(&self.device) > 1;
            if needs_idle {
                if let Err(error) = self.queue_wait_idle() {
                    if self.lost {
                        self.discard_all_on_device_loss();
                        return Ok(());
                    }
                    log::error!(
                        "the Vulkan queue cannot finish its work during teardown; keeping live handles alive: {error}"
                    );
                    return Err(error);
                }
                self.until_idle.clear();
            }
            if let Err(error) = self.drain_pending_waiting() {
                if self.lost {
                    self.discard_all_on_device_loss();
                    return Ok(());
                }
                log::error!(
                    "cannot wait for retired Vulkan work during teardown; keeping live handles alive: {error}"
                );
                return Err(error);
            }
            self.intake_retirements();
            if self.pending.is_empty()
                && self.until_idle.is_empty()
                && self.unsubmitted_semaphores.is_empty()
            {
                return Ok(());
            }
        }
    }

    fn finish_teardown(&mut self) {
        if self.retired {
            return;
        }
        self.retired = true;
        let first = self.drain_for_teardown();
        let close = if self.lost {
            CloseOutcome::Lost
        } else if first.is_ok() {
            CloseOutcome::Idle
        } else {
            CloseOutcome::WaitFailed
        };
        let mut remaining = Vec::new();
        self.retirements_rx.close(close, &mut remaining);
        for work in remaining {
            self.accept_work(work);
        }
        let second = self.drain_for_teardown();
        if self.lost {
            self.discard_all_on_device_loss();
        } else if first.is_ok() && second.is_ok() {
            self.finish_teardown_rejected_present_fences();
        } else {
            self.leak_uncompleted();
        }
    }
}

impl Drop for DeviceQueue {
    fn drop(&mut self) {
        self.finish_teardown();
    }
}

#[cfg(test)]
mod tests;
