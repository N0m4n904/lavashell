// SPDX-License-Identifier: GPL-3.0-only
mod device_replacements;
mod error;

use crate::backdrop_blurs::BackdropBlurs;
use crate::stoppable_actor::{StoppableActor, log_ended_before_stop_request};
use crate::surface_slots::BuiltSurface;
use device_replacements::{DeviceNotReplaceable, DeviceReplacements};
pub use error::{PlatformRendererError, RendererError, RendererStopped};
use lavashell_actor::{
    Actor, ActorHome, Clock, Closed, Flow, JoinAttempt, JoinError, Merge, MergeEffect, Outlet,
    Sender, SpawnError, Spawned, mailbox_on,
};
use lavashell_core::frame::{FrameTime, ThreadCpuClockError, ThreadCpuStamp};
use lavashell_core::geometry::ScaledViewport;
use lavashell_core::surface::SurfaceId;
use lavashell_draw::PathData;
use lavashell_platform::{
    CommitOutcome, Drawn, ExportedSurfaceService, FrameOutcome, FrameWorkHints, FrameWorkThread,
    PresentFrame, Reattach, RendererBackend, RendererSetup, RendererStart, StreamTask,
    SurfaceAttachment, SurfaceContents, SurfaceControl, SurfaceRenderer,
};
use std::mem;
use std::sync::Arc;
use std::time::Duration;

pub enum RendererInput<C: SurfaceControl, B: RendererBackend<C>> {
    Surface(SurfaceAttachment<C, B::Surface>),
    Streams(StreamTask<B::Streams>),
    ServiceExportedSurfaces,
    Outline {
        surface: SurfaceId,
        outline: Option<PathData>,
    },
    BackdropBlur {
        surface: SurfaceId,
        window_outline: Option<PathData>,
    },
    Render {
        surface: SurfaceId,
        time: FrameTime,
        scaled_viewport: ScaledViewport,
        built: Arc<BuiltSurface>,
    },
    CommitState {
        surface: SurfaceId,
        built: Arc<BuiltSurface>,
    },
    AdvanceScene(ScaledViewport),
    Stop,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum RendererKey {
    Outline(SurfaceId),
    BackdropBlur(SurfaceId),
    Render(SurfaceId),
    AdvanceScene,
    ServiceExportedSurfaces,
}

impl<C: SurfaceControl, B: RendererBackend<C>> Merge for RendererInput<C, B> {
    type Key = RendererKey;

    fn effect(&self) -> MergeEffect<RendererKey> {
        match self {
            Self::Outline { surface, .. } => {
                MergeEffect::Overwrites(RendererKey::Outline(*surface))
            }
            Self::BackdropBlur { surface, .. } => {
                MergeEffect::Overwrites(RendererKey::BackdropBlur(*surface))
            }
            Self::Render { surface, .. } => MergeEffect::Overwrites(RendererKey::Render(*surface)),
            Self::AdvanceScene(_) => MergeEffect::Overwrites(RendererKey::AdvanceScene),
            Self::ServiceExportedSurfaces => {
                MergeEffect::Overwrites(RendererKey::ServiceExportedSurfaces)
            }
            Self::Surface(_) | Self::Streams(_) | Self::CommitState { .. } | Self::Stop => {
                MergeEffect::Appends
            }
        }
    }
}

pub enum RendererOutput {
    Rendered(Box<Rendered>),
    Committed(SurfaceId, CommitOutcome),
    Retired(SurfaceId),
    SceneWake(Option<Duration>),
}

pub struct Rendered {
    pub surface: SurfaceId,
    pub time: FrameTime,
    pub scaled_viewport: ScaledViewport,
    pub drawn: Drawn,
    pub contents: SurfaceContents,
    pub next_change: Option<Duration>,
    pub cpu_time: Result<Duration, ThreadCpuClockError>,
    pub work_duration: Duration,
}

type StartedRenderer<C, B> = <B as RendererBackend<C>>::Renderer;

pub type RendererObserver = Box<dyn FnMut(RendererOutput) -> Result<(), Closed> + Send>;

pub struct Renderer<C, B>
where
    C: SurfaceControl,
    B: RendererBackend<C>,
{
    inbox: Option<Sender<RendererInput<C, B>>>,
    actor: Spawned<RendererActor<C, B>>,
    thread: Option<FrameWorkThread>,
}

impl<C, B> Renderer<C, B>
where
    C: SurfaceControl,
    B: RendererBackend<C>,
{
    pub fn start(
        home: &ActorHome,
        backend: B,
        setup: RendererSetup,
        clock: Arc<dyn Clock>,
        frame_work_hints: Option<Arc<dyn FrameWorkHints>>,
        observer: RendererObserver,
    ) -> Result<Self, SpawnError<RendererError<C, B>>> {
        let queue = setup.exported_surfaces.clone();
        let (inbox, receiver) = mailbox_on(clock.as_ref());
        let (actor, thread) = match home.spawn_with("renderer", receiver, move || {
            let thread = frame_work_hints
                .as_ref()
                .and_then(|hints| hints.current_thread());
            let state =
                (backend.start(&setup, RendererStart::Initial)).map_err(RendererError::Start)?;
            Ok((
                RendererActor {
                    backend,
                    setup,
                    state,
                    replacements: DeviceReplacements::default(),
                    backdrop_blurs: BackdropBlurs::default(),
                    clock,
                    observer,
                },
                thread,
            ))
        }) {
            Ok(started) => started,
            Err(error) => {
                if let Some(queue) = queue {
                    queue.close();
                }
                return Err(error);
            }
        };
        if let Some(queue) = queue {
            queue.bind_wake(inbox.outlet(|()| RendererInput::ServiceExportedSurfaces));
        }
        Ok(Self {
            inbox: Some(inbox),
            actor,
            thread,
        })
    }

    #[must_use]
    pub(crate) const fn thread(&self) -> Option<FrameWorkThread> {
        self.thread
    }

    pub(crate) fn attachments(
        &self,
    ) -> Result<Outlet<SurfaceAttachment<C, B::Surface>>, RendererStopped> {
        self.outlet(RendererInput::Surface)
    }

    pub(crate) fn stream_tasks(&self) -> Result<Outlet<StreamTask<B::Streams>>, RendererStopped> {
        self.outlet(RendererInput::Streams)
    }

    fn outlet<U: 'static>(
        &self,
        convert: fn(U) -> RendererInput<C, B>,
    ) -> Result<Outlet<U>, RendererStopped> {
        let inbox = self.inbox.as_ref().ok_or(RendererStopped)?;
        Ok(inbox.outlet(convert))
    }

    pub fn send(&self, input: RendererInput<C, B>) -> Result<(), RendererStopped> {
        let inbox = self.inbox.as_ref().ok_or(RendererStopped)?;
        inbox.deliver(input).map_err(|Closed| RendererStopped)
    }
}

impl<C, B> StoppableActor for Renderer<C, B>
where
    C: SurfaceControl,
    B: RendererBackend<C>,
{
    type Error = JoinError<RendererError<C, B>>;

    fn request_stop(&mut self) {
        if let Some(inbox) = self.inbox.take()
            && inbox.offer(RendererInput::Stop).is_err()
        {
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

impl<C, B> Drop for Renderer<C, B>
where
    C: SurfaceControl,
    B: RendererBackend<C>,
{
    fn drop(&mut self) {
        self.stop_when_dropped();
    }
}

struct RendererActor<C: SurfaceControl, B: RendererBackend<C>> {
    backend: B,
    setup: RendererSetup,
    state: StartedRenderer<C, B>,
    replacements: DeviceReplacements,
    backdrop_blurs: BackdropBlurs,
    clock: Arc<dyn Clock>,
    observer: RendererObserver,
}

impl<C: SurfaceControl, B: RendererBackend<C>> Drop for RendererActor<C, B> {
    fn drop(&mut self) {
        if let Some(queue) = &self.setup.exported_surfaces {
            queue.close();
        }
    }
}

impl<C, B> Actor for RendererActor<C, B>
where
    C: SurfaceControl,
    B: RendererBackend<C>,
{
    type Input = RendererInput<C, B>;
    type Error = RendererError<C, B>;

    fn handle(&mut self, input: RendererInput<C, B>) -> Result<Flow, RendererError<C, B>> {
        let deadline = self.state.scene_deadline();
        let output = match input {
            RendererInput::Surface(attachment) => self.attachment(attachment)?,
            RendererInput::Streams(task) => {
                self.state.run_on_streams(task);
                None
            }
            RendererInput::ServiceExportedSurfaces => {
                if self.state.service_exported_surfaces() == ExportedSurfaceService::Unsupported
                    && let Some(queue) = &self.setup.exported_surfaces
                {
                    queue.close();
                }
                None
            }
            RendererInput::Outline { surface, outline } => {
                (self.state.set_outline(surface, outline)).map_err(RendererError::Outline)?;
                None
            }
            RendererInput::BackdropBlur {
                surface,
                window_outline,
            } => {
                self.backdrop_blurs.blur_within(surface, window_outline);
                None
            }
            RendererInput::Render {
                surface,
                time,
                scaled_viewport,
                built,
            } => Some(self.render(surface, time, scaled_viewport, &built)?),
            RendererInput::CommitState { surface, built } => {
                let state = self.backdrop_blurs.committed_state(surface, &built.state);
                let outcome = (self.state.commit_state(surface, &state))
                    .map_err(RendererError::CommitState)?;
                Some(RendererOutput::Committed(surface, outcome))
            }
            RendererInput::AdvanceScene(scaled_viewport) => {
                let advanced = self.state.advance_scene(scaled_viewport, self.clock.now());
                let _skipped_on_a_replaced_device =
                    self.recover_lost_device(advanced, RendererError::AdvanceScene)?;
                None
            }
            RendererInput::Stop => return Ok(Flow::Stop),
        };
        let wake = scene_wake(deadline, self.state.scene_deadline());
        let sent = (output.into_iter().chain(wake)).try_for_each(&mut self.observer);
        Ok(sent.map_or(Flow::Stop, |()| Flow::Continue))
    }
}

impl<C, B> RendererActor<C, B>
where
    C: SurfaceControl,
    B: RendererBackend<C>,
{
    fn attachment(
        &mut self,
        attachment: SurfaceAttachment<C, B::Surface>,
    ) -> Result<Option<RendererOutput>, RendererError<C, B>> {
        match attachment {
            SurfaceAttachment::Attach(attach) => {
                if self.lost_device_is_replaceable() {
                    self.replace_device()?;
                }
                (self.state.attach(*attach)).map_err(RendererError::Attach)?;
                Ok(None)
            }
            SurfaceAttachment::Control { surface, message } => {
                let control = (self.state.control_mut(surface))
                    .ok_or(RendererError::UnknownSurface(surface))?;
                control.receive(message);
                Ok(None)
            }
            SurfaceAttachment::Detach(surface) => {
                self.backdrop_blurs.forget(surface);
                drop(self.state.retire(surface));
                Ok(Some(RendererOutput::Retired(surface)))
            }
        }
    }

    fn render(
        &mut self,
        surface: SurfaceId,
        time: FrameTime,
        scaled_viewport: ScaledViewport,
        built: &BuiltSurface,
    ) -> Result<RendererOutput, RendererError<C, B>> {
        let (started_at, cpu_start) = (self.clock.now(), ThreadCpuStamp::now());
        let blur = self.backdrop_blurs.blur_frame(
            surface,
            &built.state,
            built.scene.at(time.presentation),
            scaled_viewport.viewport.size,
        );
        let frame = PresentFrame {
            time,
            scaled_viewport,
            present_at: (self.state.control_mut(surface))
                .and_then(|control| control.presentation_time(&time)),
            state: &blur.state,
        };
        let drawn = self.state.draw(surface, frame, &built.scene);
        let drawn = (self.recover_lost_device(drawn, RendererError::Draw)?)
            .unwrap_or(Drawn::unmeasured(FrameOutcome::Stale));
        if drawn.outcome == FrameOutcome::Shown {
            self.backdrop_blurs.mark_shown(blur);
            self.replacements.count_shown_frame();
        }
        let cpu_time = cpu_start.and_then(ThreadCpuStamp::elapsed);
        if let Some(control) = self.state.control_mut(surface) {
            control.measured(cpu_time);
        }
        let contents =
            (self.state.contents(surface, scaled_viewport)).map_err(RendererError::ReadContents)?;
        Ok(RendererOutput::Rendered(Box::new(Rendered {
            surface,
            time,
            scaled_viewport,
            drawn,
            contents,
            next_change: built.scene.next_change(time.presentation),
            cpu_time,
            work_duration: self.clock.now().saturating_sub(started_at),
        })))
    }

    fn recover_lost_device<T, E>(
        &mut self,
        result: Result<T, E>,
        fail: fn(E) -> RendererError<C, B>,
    ) -> Result<Option<T>, RendererError<C, B>> {
        match result {
            Ok(value) => Ok(Some(value)),
            Err(_failed_on_the_lost_device) if self.lost_device_is_replaceable() => {
                self.replace_device()?;
                Ok(None)
            }
            Err(error) => Err(fail(error)),
        }
    }

    fn lost_device_is_replaceable(&mut self) -> bool {
        if !self.state.device_lost_after_a_finished_frame() {
            return false;
        }
        (self.replacements.may_replace())
            .inspect_err(|refusal| {
                let DeviceNotReplaceable {
                    shown_on_the_lost_device,
                    shown_frames_it_had_to_exceed,
                } = refusal;
                log::warn!(
                    "the GPU device that replaced a lost one was lost after \
                     {shown_on_the_lost_device} shown frames, before it showed more than \
                     {shown_frames_it_had_to_exceed}, so the renderer does not replace it again"
                );
            })
            .is_ok()
    }

    fn replace_device(&mut self) -> Result<(), RendererError<C, B>> {
        log::warn!("the GPU device was lost after it finished a frame, and a new one replaces it");
        self.replacements.record_replacement();
        let start = RendererStart::ReplacingALostDevice;
        let started = (self.backend.start(&self.setup, start)).map_err(RendererError::Start)?;
        let mut lost = mem::replace(&mut self.state, started);
        self.state.adopt_streams(lost.take_streams());
        (lost.into_reattachments().into_iter()).try_for_each(|Reattach { attach, outline }| {
            let surface = attach.surface;
            (self.state.attach(attach)).map_err(RendererError::Attach)?;
            (self.state.set_outline(surface, outline)).map_err(RendererError::Outline)
        })
    }
}

fn scene_wake(before: Option<Duration>, after: Option<Duration>) -> Option<RendererOutput> {
    (after != before).then_some(RendererOutput::SceneWake(after))
}

#[cfg(test)]
mod tests;
