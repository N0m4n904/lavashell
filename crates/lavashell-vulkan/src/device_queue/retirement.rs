// SPDX-License-Identifier: GPL-3.0-only
use crate::DeviceQueue;
use crate::sync::Fence;
use crate::{Error, Semaphore};
use lavashell_actor::{DrainReceiver, DrainSender, drain_queue};
use lavashell_ids::UniqueId;
use std::any::Any;
use std::sync::Arc;

pub(crate) type Cleanup = Box<dyn FnOnce(&mut DeviceQueue) + Send>;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum CloseOutcome {
    Lost,
    Idle,
    WaitFailed,
}

pub(crate) struct Retiring {
    pub(crate) fences: Vec<Fence>,
    pub(crate) cleanup: Option<Cleanup>,
    pub(crate) payload: Box<dyn Any + Send>,
}

pub(crate) enum RetirementWork {
    Fenced(Retiring),
    ConsumeSemaphore {
        semaphore: Arc<Semaphore>,
        on_complete: Option<Cleanup>,
        payload: Box<dyn Any + Send>,
    },
    AfterSubmitted(Box<dyn Any + Send>),
    DeviceLost,
}

#[derive(Clone)]
pub(crate) struct RetirementSender {
    sender: DrainSender<RetirementWork, CloseOutcome>,
}

pub(crate) struct RetirementReceiver {
    receiver: DrainReceiver<RetirementWork, CloseOutcome>,
}

pub(crate) enum QueueUpdate {
    ReleaseBuffers(Vec<UniqueId>),
    ClaimRenderTarget(UniqueId),
    ReleaseRenderTargetClaim(UniqueId),
    DropResident(UniqueId),
    RetireSwapchain(UniqueId),
    ForgetSwapchain(UniqueId),
}

#[derive(Clone)]
pub(crate) struct UpdateSender {
    sender: DrainSender<QueueUpdate, ()>,
}

pub(crate) struct UpdateReceiver {
    receiver: DrainReceiver<QueueUpdate, ()>,
}

pub(crate) fn update_channel() -> (UpdateSender, UpdateReceiver) {
    let (sender, receiver) = drain_queue();
    (UpdateSender { sender }, UpdateReceiver { receiver })
}

impl UpdateSender {
    pub(crate) fn send(&self, update: QueueUpdate) {
        if let Err((dropped, ())) = self.sender.send(update) {
            drop(dropped);
        }
    }
}

impl UpdateReceiver {
    pub(crate) fn drain(&self, into: &mut Vec<QueueUpdate>) {
        self.receiver.drain(into);
    }

    pub(crate) fn close(&self) {
        self.receiver.close_and_clear(());
    }
}

pub(crate) fn retirement_channel() -> (RetirementSender, RetirementReceiver) {
    let (sender, receiver) = drain_queue();
    (RetirementSender { sender }, RetirementReceiver { receiver })
}

impl Retiring {
    pub(crate) fn new(
        fences: Vec<Fence>,
        cleanup: Option<Cleanup>,
        payload: Box<dyn Any + Send>,
    ) -> Self {
        Self {
            fences,
            cleanup,
            payload,
        }
    }

    pub(crate) fn finish_orphaned(self, close: CloseOutcome) {
        if close != CloseOutcome::Lost {
            for fence in &self.fences {
                if let Err(error) = fence.wait_raw() {
                    if error.is_device_lost() {
                        break;
                    }
                    log::error!(
                        "cannot wait for orphaned Vulkan work to complete; keeping handles alive: {error}"
                    );
                    std::mem::forget(self);
                    return;
                }
            }
        }
        drop(self.cleanup);
        drop(self.payload);
        drop(self.fences);
    }
}

impl RetirementSender {
    pub(crate) fn send(&self, work: RetirementWork) {
        if let Err((work, close)) = self.sender.send(work) {
            finish_orphaned_work(work, close);
        }
    }
}

impl RetirementReceiver {
    pub(crate) fn drain(&self, into: &mut Vec<RetirementWork>) {
        self.receiver.drain(into);
    }

    pub(crate) fn close(&self, close: CloseOutcome, remaining: &mut Vec<RetirementWork>) {
        self.receiver.close(close, remaining);
    }
}

fn finish_orphaned_work(work: RetirementWork, close: CloseOutcome) {
    match work {
        RetirementWork::Fenced(retiring) => retiring.finish_orphaned(close),
        RetirementWork::ConsumeSemaphore {
            semaphore,
            on_complete,
            payload,
        } => {
            if close != CloseOutcome::Lost {
                log::error!(
                    "cannot consume an orphaned Vulkan semaphore after queue teardown; keeping handles alive"
                );
                std::mem::forget((on_complete, payload, semaphore));
                return;
            }
            drop(on_complete);
            drop(payload);
            drop(semaphore);
        }
        RetirementWork::AfterSubmitted(payload) => {
            if close == CloseOutcome::WaitFailed {
                log::error!(
                    "cannot verify orphaned Vulkan resource completion after failed queue teardown; keeping handles alive"
                );
                std::mem::forget(payload);
                return;
            }
            drop(payload);
        }
        RetirementWork::DeviceLost => {}
    }
}

pub(crate) fn wait_fences(fences: &[Fence]) -> Result<(), Error> {
    for fence in fences {
        fence.wait_raw()?;
    }
    Ok(())
}
