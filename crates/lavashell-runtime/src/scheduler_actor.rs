// SPDX-License-Identifier: GPL-3.0-only
use crate::scheduler::{FrameScheduler, RedrawPolicy, SchedulerInput, SchedulerOutput};
use crate::stoppable_actor::{StoppableActor, log_ended_before_stop_request};
use lavashell_actor::{
    Actor, ActorHome, Clock, Closed, Flow, JoinAttempt, Merge, MergeEffect, Outlet, Sender,
    Spawned, mailbox_on,
};
use lavashell_core::surface::SurfaceId;
use lavashell_platform::TimingEvent;
use std::convert::Infallible;
use std::sync::Arc;

mod error;

pub use error::Error;

pub type SchedulerObserver = Box<dyn FnMut(SchedulerOutput) -> Result<(), Closed> + Send>;

pub(crate) struct SchedulerRun {
    inputs: Sender<SchedulerItem>,
    actor: Spawned<SchedulerActor>,
}

enum SchedulerItem {
    Input(SchedulerInput),
    Stop,
}

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
enum InputKey {
    Timing(SurfaceId),
    Published(SurfaceId),
    OutputRefresh(SurfaceId),
}

struct SchedulerActor {
    scheduler: FrameScheduler,
    clock: Arc<dyn Clock>,
    observer: SchedulerObserver,
}

impl SchedulerRun {
    pub fn start(
        home: &ActorHome,
        redraw: RedrawPolicy,
        clock: Arc<dyn Clock>,
        observer: SchedulerObserver,
    ) -> Result<Self, Error> {
        let (inputs, inbox) = mailbox_on(clock.as_ref());
        let actor = home
            .spawn("frame scheduler", inbox, move || {
                Ok(SchedulerActor {
                    scheduler: FrameScheduler::new(redraw),
                    clock,
                    observer,
                })
            })
            .map_err(Error::StartScheduler)?;
        Ok(Self { inputs, actor })
    }

    pub(crate) fn timing_outlet(&self) -> Outlet<TimingEvent> {
        (self.inputs).outlet(|event| SchedulerItem::Input(SchedulerInput::Timing(event)))
    }

    pub fn send(&self, input: SchedulerInput) -> Result<(), Closed> {
        self.inputs.deliver(SchedulerItem::Input(input))
    }
}

impl StoppableActor for SchedulerRun {
    type Error = Error;

    fn request_stop(&mut self) {
        if !self.actor.is_joined() && self.inputs.offer(SchedulerItem::Stop).is_err() {
            log_ended_before_stop_request(self.actor.name());
        }
    }

    fn try_join(&mut self) -> JoinAttempt<Result<(), Error>> {
        (self.actor.try_join()).map(|ended| ended.map_err(Error::RunScheduler))
    }

    fn wake_when_joinable(&self, wake: impl Fn() + Clone + Send + 'static) {
        self.actor.wake_when_joinable(wake);
    }

    #[cfg(unix)]
    fn wait_until_joinable(&self) {
        self.actor.wait_until_joinable();
    }
}

impl Drop for SchedulerRun {
    fn drop(&mut self) {
        self.stop_when_dropped();
    }
}

impl Merge for SchedulerItem {
    type Key = InputKey;

    fn effect(&self) -> MergeEffect<InputKey> {
        let Self::Input(input) = self else {
            return MergeEffect::Appends;
        };
        match *input {
            SchedulerInput::Timing(event) => event.effect().map(InputKey::Timing),
            SchedulerInput::Published { surface, .. } => {
                MergeEffect::Overwrites(InputKey::Published(surface))
            }
            SchedulerInput::OutputRefresh { surface, .. } => {
                MergeEffect::Overwrites(InputKey::OutputRefresh(surface))
            }
            SchedulerInput::Wants { .. }
            | SchedulerInput::Opened(_)
            | SchedulerInput::Built { .. }
            | SchedulerInput::StateChanged(_)
            | SchedulerInput::Committed(_)
            | SchedulerInput::Rendered { .. }
            | SchedulerInput::Unrendered { .. }
            | SchedulerInput::ContentsLost(_)
            | SchedulerInput::WindowLost(_)
            | SchedulerInput::Closed(_) => MergeEffect::Appends,
        }
    }
}

impl Actor for SchedulerActor {
    type Input = SchedulerItem;
    type Error = Infallible;

    fn handle(&mut self, item: SchedulerItem) -> Result<Flow, Infallible> {
        let SchedulerItem::Input(input) = item else {
            return Ok(Flow::Stop);
        };
        let now = self.clock.now();
        let mut outputs = Vec::new();
        self.scheduler.handle(now, input, &mut outputs);
        let observed = outputs.into_iter().try_for_each(&mut self.observer);
        Ok(observed.map_or(Flow::Stop, |()| Flow::Continue))
    }
}

#[cfg(test)]
mod tests;
