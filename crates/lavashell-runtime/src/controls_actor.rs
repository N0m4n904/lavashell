// SPDX-License-Identifier: GPL-3.0-only
use crate::scene_pipeline::BuiltSurface;
use crate::stoppable_actor::{StoppableActor, log_ended_before_stop_request};
use lavashell_actor::{
    Actor, ActorHome, Clock, Closed, Flow, JoinAttempt, JoinError, Merge, MergeEffect, Outlet,
    Sender, SpawnError, Spawned, mailbox_on,
};
use lavashell_core::surface::{SurfaceId, SurfaceState};
use lavashell_error_chain::next_step::{NamesNextStep, NextStep};
use lavashell_platform::{CommitOutcome, Platform, SurfaceAttachment, SurfaceControl};
use std::collections::BTreeMap;
use std::sync::Arc;

pub(crate) enum ControlsInput<C: SurfaceControl> {
    Attach {
        surface: SurfaceId,
        control: C,
    },
    Control {
        surface: SurfaceId,
        message: C::Message,
    },
    Detach(SurfaceId),
    CommitState {
        surface: SurfaceId,
        built: Arc<BuiltSurface>,
    },
    Stop,
}

impl<C: SurfaceControl> Merge for ControlsInput<C> {
    type Key = ();

    fn effect(&self) -> MergeEffect<()> {
        MergeEffect::Appends
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ControlsOutput {
    Committed(SurfaceId, CommitOutcome),
    Retired(SurfaceId),
}

pub(crate) type ControlsObserver = Box<dyn FnMut(ControlsOutput) -> Result<(), Closed> + Send>;

#[derive(Debug, thiserror::Error)]
pub enum ControlsError<E> {
    #[error("the runtime could not attach a control to the surface {0:?}, which already has one")]
    AttachedTwice(SurfaceId),
    #[error(
        "the runtime could not look up the control of the surface {0:?}, which does not have one"
    )]
    UnknownSurface(SurfaceId),
    #[error("the platform could not commit the state of a surface")]
    Control(#[source] E),
}

impl<E: NamesNextStep> NamesNextStep for ControlsError<E> {
    fn next_step(&self) -> NextStep {
        match self {
            Self::AttachedTwice(_) | Self::UnknownSurface(_) => NextStep::ReportTheFailure,
            Self::Control(error) => error.next_step(),
        }
    }
}

pub type PlatformControlsError<P> =
    ControlsError<<<P as Platform>::Control as SurfaceControl>::Error>;

pub(crate) struct SurfaceControls<C: SurfaceControl> {
    inputs: Sender<ControlsInput<C>>,
    actor: Spawned<ControlsActor<C>>,
}

impl<C: SurfaceControl> SurfaceControls<C> {
    pub(crate) fn start(
        home: &ActorHome,
        clock: &dyn Clock,
        observer: ControlsObserver,
    ) -> Result<Self, SpawnError<ControlsError<C::Error>>> {
        let (inputs, inbox) = mailbox_on(clock);
        let actor = home.spawn("surface controls", inbox, move || {
            Ok(ControlsActor {
                controls: SurfaceControlTable::default(),
                observer,
            })
        })?;
        Ok(Self { inputs, actor })
    }

    pub(crate) fn attachments<W: 'static>(&self) -> Outlet<SurfaceAttachment<C, W>> {
        self.inputs.outlet(|attachment| match attachment {
            SurfaceAttachment::Attach(attach) => ControlsInput::Attach {
                surface: attach.surface,
                control: attach.control,
            },
            SurfaceAttachment::Control { surface, message } => {
                ControlsInput::Control { surface, message }
            }
            SurfaceAttachment::Detach(surface) => ControlsInput::Detach(surface),
        })
    }

    pub(crate) fn commit_state(
        &self,
        surface: SurfaceId,
        built: Arc<BuiltSurface>,
    ) -> Result<(), Closed> {
        (self.inputs).deliver(ControlsInput::CommitState { surface, built })
    }
}

impl<C: SurfaceControl> StoppableActor for SurfaceControls<C> {
    type Error = JoinError<ControlsError<C::Error>>;

    fn request_stop(&mut self) {
        if !self.actor.is_joined() && self.inputs.offer(ControlsInput::Stop).is_err() {
            log_ended_before_stop_request(self.actor.name());
        }
    }

    fn try_join(&mut self) -> JoinAttempt<Result<(), Self::Error>> {
        self.actor.try_join()
    }

    fn wake_when_joinable(&self, wake: impl Fn() + Clone + Send + 'static) {
        self.actor.wake_when_joinable(wake);
    }

    #[cfg(unix)]
    fn wait_until_joinable(&self) {
        self.actor.wait_until_joinable();
    }
}

impl<C: SurfaceControl> Drop for SurfaceControls<C> {
    fn drop(&mut self) {
        self.stop_when_dropped();
    }
}

pub(crate) struct SurfaceControlTable<C> {
    controls: BTreeMap<SurfaceId, C>,
}

impl<C> Default for SurfaceControlTable<C> {
    fn default() -> Self {
        Self {
            controls: BTreeMap::new(),
        }
    }
}

impl<C: SurfaceControl> SurfaceControlTable<C> {
    pub(crate) fn attach(
        &mut self,
        surface: SurfaceId,
        control: C,
    ) -> Result<(), (ControlsError<C::Error>, C)> {
        if self.controls.contains_key(&surface) {
            return Err((ControlsError::AttachedTwice(surface), control));
        }
        drop(self.controls.insert(surface, control));
        Ok(())
    }

    pub(crate) fn retire(&mut self, surface: SurfaceId) -> Option<C> {
        self.controls.remove(&surface)
    }

    pub(crate) fn attached_control(
        &mut self,
        surface: SurfaceId,
    ) -> Result<&mut C, ControlsError<C::Error>> {
        (self.controls.get_mut(&surface)).ok_or(ControlsError::UnknownSurface(surface))
    }

    pub(crate) fn commit_state(
        &mut self,
        surface: SurfaceId,
        state: &SurfaceState,
    ) -> Result<CommitOutcome, ControlsError<C::Error>> {
        (self.attached_control(surface)?.commit_state(state)).map_err(ControlsError::Control)
    }
}

struct ControlsActor<C> {
    controls: SurfaceControlTable<C>,
    observer: ControlsObserver,
}

impl<C: SurfaceControl> Actor for ControlsActor<C> {
    type Input = ControlsInput<C>;
    type Error = ControlsError<C::Error>;

    fn handle(&mut self, input: ControlsInput<C>) -> Result<Flow, ControlsError<C::Error>> {
        let output = match input {
            ControlsInput::Attach { surface, control } => {
                self.controls
                    .attach(surface, control)
                    .map_err(|(error, control)| {
                        drop(control);
                        error
                    })?;
                None
            }
            ControlsInput::Control { surface, message } => {
                self.controls.attached_control(surface)?.receive(message);
                None
            }
            ControlsInput::Detach(surface) => {
                drop(self.controls.retire(surface));
                Some(ControlsOutput::Retired(surface))
            }
            ControlsInput::CommitState { surface, built } => {
                let outcome = self.controls.commit_state(surface, &built.state)?;
                Some(ControlsOutput::Committed(surface, outcome))
            }
            ControlsInput::Stop => return Ok(Flow::Stop),
        };
        let sent = output.into_iter().try_for_each(&mut self.observer);
        Ok(sent.map_or(Flow::Stop, |()| Flow::Continue))
    }
}

#[cfg(test)]
mod tests;
