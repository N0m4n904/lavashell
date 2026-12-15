// SPDX-License-Identifier: GPL-3.0-only
use crate::sync::FenceHandle;
use crate::{Device, DeviceQueue};
use lavashell_actor::{
    Actor, ActorHome, Closed, DrainReceiver, DrainSender, Flow, JoinAttempt, Merge, MergeEffect,
    Outlet, Sender, Spawned, drain_queue, mailbox,
};
use std::convert::Infallible;
use std::sync::Arc;
use std::time::Instant;

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct SubmissionId(pub(crate) u64);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GpuProgress {
    Advanced,
    Lost,
}

pub(super) enum WaiterEvent {
    Completed {
        id: SubmissionId,
        signaled_at: Instant,
    },
    WaitFailed {
        id: SubmissionId,
    },
    Lost,
}

pub(super) struct WatchedFence {
    pub(super) id: SubmissionId,
    pub(super) fence: Arc<FenceHandle>,
}

enum WaiterCommand {
    Watch(WatchedFence),
    DrainFences(Vec<WatchedFence>),
    FinishTeardown(Box<DeviceQueue>),
    DeviceLost,
}

impl Merge for WaiterCommand {
    type Key = ();

    fn effect(&self) -> MergeEffect<()> {
        MergeEffect::Appends
    }
}

pub(super) struct FenceWaiter {
    commands: Option<Sender<WaiterCommand>>,
    actor: Option<Spawned<WaiterActor>>,
}

impl FenceWaiter {
    pub(super) fn spawn(
        device: Arc<Device>,
        progress: Option<Outlet<GpuProgress>>,
    ) -> (Self, DrainReceiver<WaiterEvent, ()>) {
        let (events_tx, events_rx) = drain_queue();
        let (commands_tx, commands_rx) = mailbox();
        let started = ActorHome::Threads.spawn("lavashell-fence-waiter", commands_rx, move || {
            Ok(WaiterActor {
                device: Some(device),
                events: Some(events_tx),
                progress,
                lost: false,
            })
        });
        match started {
            Ok(actor) => (
                Self {
                    commands: Some(commands_tx),
                    actor: Some(actor),
                },
                events_rx,
            ),
            Err(error) => {
                log::error!("cannot spawn Vulkan fence waiter thread: {error}");
                (
                    Self {
                        commands: None,
                        actor: None,
                    },
                    events_rx,
                )
            }
        }
    }

    pub(super) fn watch(&self, id: SubmissionId, fence: Arc<FenceHandle>) -> bool {
        let Some(commands) = &self.commands else {
            return false;
        };
        commands
            .deliver(WaiterCommand::Watch(WatchedFence { id, fence }))
            .is_ok()
    }

    pub(super) fn drain_fences(&self, fences: Vec<WatchedFence>) -> bool {
        let Some(commands) = &self.commands else {
            return false;
        };
        commands.deliver(WaiterCommand::DrainFences(fences)).is_ok()
    }

    pub(super) fn hand_off(mut self, mut queue: DeviceQueue) {
        let Some(commands) = self.commands.take() else {
            queue.finish_teardown();
            return;
        };
        if let Err(Closed) = commands.deliver(WaiterCommand::FinishTeardown(Box::new(queue))) {
            log::error!("the Vulkan fence waiter stopped before accepting off-thread teardown");
        }
        drop(commands);
        drop(self.actor.take());
    }

    pub(super) fn begin_stop(&mut self, wake: Arc<dyn Fn() + Send + Sync>) {
        drop(self.commands.take());
        self.wake_on_joinable(wake);
    }

    pub(super) fn begin_stop_lost(&mut self, wake: Arc<dyn Fn() + Send + Sync>) {
        self.send_device_lost();
        self.wake_on_joinable(wake);
    }

    fn wake_on_joinable(&self, wake: Arc<dyn Fn() + Send + Sync>) {
        if let Some(actor) = &self.actor {
            actor.wake_when_joinable(move || wake());
        } else {
            wake();
        }
    }

    fn send_device_lost(&mut self) {
        if let Some(commands) = self.commands.take() {
            if let Err(Closed) = commands.deliver(WaiterCommand::DeviceLost) {
                log::debug!("the Vulkan fence waiter already stopped before device loss notice");
            }
            drop(commands);
        }
    }

    pub(super) fn poll_reaped(&mut self) -> bool {
        let Some(actor) = &mut self.actor else {
            return true;
        };
        match actor.try_join() {
            JoinAttempt::Running => false,
            JoinAttempt::Ended(Ok(())) | JoinAttempt::AlreadyJoined => {
                drop(self.actor.take());
                true
            }
            JoinAttempt::Ended(Err(failure)) => {
                drop(self.actor.take());
                log::error!("the Vulkan fence waiter thread failed during teardown: {failure}");
                true
            }
        }
    }

    pub(super) fn stop_lost_non_blocking(mut self) {
        self.send_device_lost();
        if !self.poll_reaped() {
            drop(self.actor.take());
        }
    }

    pub(super) fn detach(mut self) {
        drop(self.commands.take());
        drop(self.actor.take());
    }

    pub(super) fn stop_and_join(mut self) {
        drop(self.commands.take());
        self.join_actor();
    }

    fn join_actor(&mut self) {
        if let Some(mut actor) = self.actor.take() {
            actor.wait_until_joinable();
            match actor.try_join() {
                JoinAttempt::Ended(Err(failure)) => {
                    log::error!("the Vulkan fence waiter thread failed during teardown: {failure}");
                }
                JoinAttempt::Ended(Ok(())) | JoinAttempt::Running | JoinAttempt::AlreadyJoined => {}
            }
        }
    }
}

struct WaiterActor {
    device: Option<Arc<Device>>,
    events: Option<DrainSender<WaiterEvent, ()>>,
    progress: Option<Outlet<GpuProgress>>,
    lost: bool,
}

impl WaiterActor {
    fn send_event(&mut self, event: WaiterEvent) {
        if let Some(events) = &self.events
            && let Err((
                WaiterEvent::Completed { .. } | WaiterEvent::WaitFailed { .. } | WaiterEvent::Lost,
                (),
            )) = events.send(event)
        {
            self.events = None;
        }
    }

    fn notify_progress(&mut self, update: GpuProgress) {
        if let Some(outlet) = &self.progress
            && let Err(Closed) = outlet.push(update)
        {
            self.progress = None;
        }
    }

    fn mark_lost(&mut self) {
        self.lost = true;
        self.send_event(WaiterEvent::Lost);
        self.notify_progress(GpuProgress::Lost);
    }

    fn wait_watched(&mut self, entry: WatchedFence) {
        if self.lost {
            drop(entry);
            return;
        }
        match entry.fence.wait_raw() {
            Ok(()) => {
                let signaled_at = Instant::now();
                drop(entry.fence);
                self.send_event(WaiterEvent::Completed {
                    id: entry.id,
                    signaled_at,
                });
                self.notify_progress(GpuProgress::Advanced);
            }
            Err(error) if error.is_device_lost() => {
                drop(entry);
                self.mark_lost();
            }
            Err(error) => {
                let id = entry.id;
                log::error!(
                    "cannot wait for a watched Vulkan fence on the waiter thread; keeping fence alive: {error}"
                );
                std::mem::forget(entry);
                self.send_event(WaiterEvent::WaitFailed { id });
                self.notify_progress(GpuProgress::Advanced);
            }
        }
    }
}

impl Actor for WaiterActor {
    type Input = WaiterCommand;
    type Error = Infallible;

    fn handle(&mut self, command: WaiterCommand) -> Result<Flow, Infallible> {
        match command {
            WaiterCommand::Watch(entry) => {
                self.wait_watched(entry);
                Ok(Flow::Continue)
            }
            WaiterCommand::DrainFences(entries) => {
                for entry in entries {
                    self.wait_watched(entry);
                }
                Ok(Flow::Continue)
            }
            WaiterCommand::FinishTeardown(mut queue) => {
                drop(self.device.take());
                if self.lost || queue.is_lost() {
                    queue.mark_lost();
                }
                queue.finish_teardown();
                drop(queue);
                Ok(Flow::Stop)
            }
            WaiterCommand::DeviceLost => {
                self.lost = true;
                Ok(Flow::Stop)
            }
        }
    }
}
