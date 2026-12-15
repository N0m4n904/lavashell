// SPDX-License-Identifier: GPL-3.0-only
mod error;
mod gpu;

use crate::backdrop_blurs::BackdropBlurs;
use crate::scene_pipeline::BuiltSurface;
use crate::stoppable_actor::{StoppableActor, log_ended_before_stop_request};
pub use error::{DeviceLossCause, PlatformRendererError, RendererError, RendererStopped};
use gpu::{DeviceLineage, Gpu};
use lavashell_actor::{
    Actor, ActorHome, Clock, Closed, Flow, JoinAttempt, JoinError, Merge, MergeEffect, Outlet,
    Sender, SpawnError, Spawned, mailbox_on,
};
use lavashell_core::frame::{FrameTime, ThreadCpuClockError, ThreadCpuStamp};
use lavashell_core::geometry::ScaledViewport;
use lavashell_core::surface::SurfaceId;
use lavashell_draw::PathData;
use lavashell_error_chain::message_chain;
use lavashell_error_chain::next_step::{NamesNextStep, NextStep};
use lavashell_platform::{
    CommitOutcome, Drawn, FrameOutcome, FrameWorkHints, FrameWorkThread, PresentFrame,
    RendererBackend, RendererSetup, RendererStart, StreamTask, SurfaceAttachment, SurfaceContents,
    SurfaceControl, SurfaceRenderer,
};
use lavashell_renderer::DrawFailure;
use std::collections::HashSet;
use std::sync::Arc;
use std::time::Duration;

pub enum RendererInput<C: SurfaceControl, B: RendererBackend<C>> {
    Surface(SurfaceAttachment<C, B::Surface>),
    Streams(StreamTask<B::Streams>),
    ServiceExportedSurfaces,
    GpuProgress,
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
    GpuProgress,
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
            Self::GpuProgress => MergeEffect::Overwrites(RendererKey::GpuProgress),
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
    ContentsLost(SurfaceId),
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

pub struct Renderer<C: SurfaceControl, B: RendererBackend<C>> {
    inbox: Option<Sender<RendererInput<C, B>>>,
    actor: Spawned<RendererActor<C, B>>,
    thread: Option<FrameWorkThread>,
}

impl<C: SurfaceControl, B: RendererBackend<C>> Renderer<C, B> {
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
        let mut setup = setup;
        setup.gpu_progress = Some(inbox.outlet(|()| RendererInput::GpuProgress));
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
                    gpu: Gpu::Ready {
                        state,
                        lineage: DeviceLineage::Initial,
                    },
                    backdrop_blurs: BackdropBlurs::default(),
                    clock,
                    observer,
                    scene_advance_rejected: false,
                    rejected_surfaces: HashSet::new(),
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

impl<C: SurfaceControl, B: RendererBackend<C>> StoppableActor for Renderer<C, B> {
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

impl<C: SurfaceControl, B: RendererBackend<C>> Drop for Renderer<C, B> {
    fn drop(&mut self) {
        self.stop_when_dropped();
    }
}

struct RendererActor<C: SurfaceControl, B: RendererBackend<C>> {
    backend: B,
    setup: RendererSetup,
    gpu: Gpu<C, B>,
    backdrop_blurs: BackdropBlurs,
    clock: Arc<dyn Clock>,
    observer: RendererObserver,
    scene_advance_rejected: bool,
    rejected_surfaces: HashSet<SurfaceId>,
}

impl<C: SurfaceControl, B: RendererBackend<C>> Drop for RendererActor<C, B> {
    fn drop(&mut self) {
        if let Some(queue) = &self.setup.exported_surfaces {
            queue.close();
        }
    }
}

impl<C: SurfaceControl, B: RendererBackend<C>> Actor for RendererActor<C, B> {
    type Input = RendererInput<C, B>;
    type Error = RendererError<C, B>;

    fn handle(&mut self, input: RendererInput<C, B>) -> Result<Flow, RendererError<C, B>> {
        if self.gpu.is_draining() {
            return Ok(self.handle_draining(input));
        }
        let deadline = self.gpu.scene_deadline();
        let mut outputs = Vec::new();
        match input {
            RendererInput::Surface(attachment) => self.attachment(attachment, &mut outputs)?,
            RendererInput::Streams(task) => self.gpu.run_on_streams(task),
            RendererInput::ServiceExportedSurfaces => {
                self.gpu.service_exported_surfaces(&self.setup);
            }
            RendererInput::GpuProgress => {
                outputs.extend(self.gpu.retire_completed());
                if self.gpu.device_lost() {
                    self.replace_lost_device(DeviceLossCause::ReportedLost, &mut outputs)?;
                }
            }
            RendererInput::Outline { surface, outline } => {
                (self.gpu.set_outline(surface, outline)).map_err(RendererError::Outline)?;
            }
            RendererInput::BackdropBlur {
                surface,
                window_outline,
            } => {
                self.backdrop_blurs.blur_within(surface, window_outline);
            }
            RendererInput::Render {
                surface,
                time,
                scaled_viewport,
                built,
            } => self.render(surface, time, scaled_viewport, &built, &mut outputs)?,
            RendererInput::CommitState { surface, built } => {
                let state = self.backdrop_blurs.committed_state(surface, &built.state);
                let outcome = match &mut self.gpu {
                    Gpu::Ready {
                        state: renderer, ..
                    } => (renderer.commit_state(surface, &state))
                        .map_err(RendererError::CommitState)?,
                    Gpu::Restoring(_) | Gpu::Draining(_) => CommitOutcome::AwaitsFrame,
                };
                outputs.push(RendererOutput::Committed(surface, outcome));
            }
            RendererInput::AdvanceScene(scaled_viewport) => {
                self.advance_scene(scaled_viewport, &mut outputs)?;
            }
            RendererInput::Stop => {
                let (drain_outputs, finished) = self.gpu.begin_shutdown();
                self.send_best_effort(drain_outputs);
                return Ok(if finished { Flow::Stop } else { Flow::Continue });
            }
        }
        if let Some(wake) = scene_wake(deadline, self.gpu.scene_deadline()) {
            outputs.push(wake);
        }
        if outputs
            .into_iter()
            .try_for_each(&mut self.observer)
            .is_err()
        {
            let (drain_outputs, finished) = self.gpu.begin_shutdown();
            drop(drain_outputs);
            return Ok(if finished { Flow::Stop } else { Flow::Continue });
        }
        Ok(Flow::Continue)
    }
}

impl<C: SurfaceControl, B: RendererBackend<C>> RendererActor<C, B> {
    fn handle_draining(&mut self, input: RendererInput<C, B>) -> Flow {
        match input {
            RendererInput::GpuProgress | RendererInput::Stop => {
                let (outputs, finished) = self.gpu.poll_shutdown();
                self.send_best_effort(outputs);
                if finished { Flow::Stop } else { Flow::Continue }
            }
            RendererInput::Surface(SurfaceAttachment::Attach(attach)) => {
                let surface = attach.surface;
                drop(attach);
                self.send_best_effort(vec![RendererOutput::Retired(surface)]);
                Flow::Continue
            }
            RendererInput::Surface(
                SurfaceAttachment::Control { .. } | SurfaceAttachment::Detach(_),
            )
            | RendererInput::Streams(_)
            | RendererInput::ServiceExportedSurfaces
            | RendererInput::Outline { .. }
            | RendererInput::BackdropBlur { .. }
            | RendererInput::Render { .. }
            | RendererInput::CommitState { .. }
            | RendererInput::AdvanceScene(_) => Flow::Continue,
        }
    }

    fn send_best_effort(&mut self, outputs: Vec<RendererOutput>) {
        for output in outputs {
            if (self.observer)(output).is_err() {
                break;
            }
        }
    }
    fn attachment(
        &mut self,
        attachment: SurfaceAttachment<C, B::Surface>,
        outputs: &mut Vec<RendererOutput>,
    ) -> Result<(), RendererError<C, B>> {
        match attachment {
            SurfaceAttachment::Attach(attach) => {
                match &self.gpu {
                    Gpu::Ready { state, .. } if state.device_lost() => {
                        self.replace_lost_device(DeviceLossCause::ReportedLost, outputs)?;
                    }
                    Gpu::Ready { .. } | Gpu::Draining(_) => {}
                    Gpu::Restoring(_) => {
                        outputs.extend(self.gpu.try_restore(&self.backend, &self.setup)?);
                    }
                }
                match &mut self.gpu {
                    Gpu::Ready { state, .. } => {
                        if let Err(failed) = state.attach(*attach) {
                            if !self.gpu.device_lost() {
                                return Err(RendererError::Attach(failed.error));
                            }
                            log::warn!(
                                "the GPU device was lost while attaching a surface: {}",
                                message_chain(&failed.error)
                            );
                            self.replace_lost_device(
                                DeviceLossCause::Attach(failed.error),
                                outputs,
                            )?;
                            match &mut self.gpu {
                                Gpu::Ready { state, .. } => {
                                    if let Err(again) = state.attach(failed.attach) {
                                        if state.device_lost() {
                                            return Err(
                                                RendererError::ReplacementLostBeforeFirstFrame {
                                                    cause: DeviceLossCause::Attach(again.error),
                                                },
                                            );
                                        }
                                        return Err(RendererError::Attach(again.error));
                                    }
                                }
                                Gpu::Restoring(restoring) => {
                                    (restoring.attach(failed.attach))
                                        .map_err(RendererError::AttachedTwice)?;
                                }
                                Gpu::Draining(_) => {}
                            }
                        }
                    }
                    Gpu::Restoring(restoring) => {
                        (restoring.attach(*attach)).map_err(RendererError::AttachedTwice)?;
                    }
                    Gpu::Draining(_) => {}
                }
                Ok(())
            }
            SurfaceAttachment::Control { surface, message } => {
                let control = (self.gpu.control_mut(surface))
                    .ok_or(RendererError::UnknownSurface(surface))?;
                control.receive(message);
                Ok(())
            }
            SurfaceAttachment::Detach(surface) => {
                self.backdrop_blurs.forget(surface);
                self.rejected_surfaces
                    .retain(|rejected| *rejected != surface);
                outputs.extend(self.gpu.detach(surface));
                Ok(())
            }
        }
    }

    fn replace_lost_device(
        &mut self,
        cause: DeviceLossCause<C, B>,
        outputs: &mut Vec<RendererOutput>,
    ) -> Result<(), RendererError<C, B>> {
        if !self.gpu.can_replace_lost() {
            return Err(RendererError::ReplacementLostBeforeFirstFrame { cause });
        }
        outputs.extend(self.gpu.replace_lost(&self.backend, &self.setup)?);
        Ok(())
    }

    fn recover_lost_device<E: std::error::Error>(
        &mut self,
        error: E,
        wrap: fn(E) -> RendererError<C, B>,
        loss_cause: fn(E) -> DeviceLossCause<C, B>,
        outputs: &mut Vec<RendererOutput>,
    ) -> Result<(), RendererError<C, B>> {
        if !self.gpu.device_lost() {
            return Err(wrap(error));
        }
        log::warn!(
            "the GPU device was lost during a renderer operation: {}",
            message_chain(&error)
        );
        self.replace_lost_device(loss_cause(error), outputs)
    }

    fn advance_scene(
        &mut self,
        scaled_viewport: ScaledViewport,
        outputs: &mut Vec<RendererOutput>,
    ) -> Result<(), RendererError<C, B>> {
        if matches!(self.gpu, Gpu::Restoring(_)) {
            outputs.extend(self.gpu.try_restore(&self.backend, &self.setup)?);
        }
        let Gpu::Ready { state, .. } = &mut self.gpu else {
            return Ok(());
        };
        if state.device_lost() {
            self.replace_lost_device(DeviceLossCause::ReportedLost, outputs)?;
            return Ok(());
        }
        match state.advance_scene(scaled_viewport, self.clock.now()) {
            Ok(()) => self.scene_advance_rejected = false,
            Err(error) => {
                if !self.gpu.device_lost() && error.next_step() == NextStep::ChangeTheScene {
                    if !std::mem::replace(&mut self.scene_advance_rejected, true) {
                        log::error!("cannot advance the scene: {}", message_chain(&error));
                    }
                } else {
                    self.recover_lost_device(
                        error,
                        RendererError::AdvanceScene,
                        DeviceLossCause::AdvanceScene,
                        outputs,
                    )?;
                }
            }
        }
        Ok(())
    }

    const fn outcome_after_loss_recovery(&self) -> FrameOutcome {
        match self.gpu {
            Gpu::Ready { .. } => FrameOutcome::Stale,
            Gpu::Restoring(_) | Gpu::Draining(_) => FrameOutcome::Pending,
        }
    }

    fn render(
        &mut self,
        surface: SurfaceId,
        time: FrameTime,
        scaled_viewport: ScaledViewport,
        built: &BuiltSurface,
        outputs: &mut Vec<RendererOutput>,
    ) -> Result<(), RendererError<C, B>> {
        let (started_at, cpu_start) = (self.clock.now(), ThreadCpuStamp::now());
        if matches!(self.gpu, Gpu::Restoring(_)) {
            outputs.extend(self.gpu.try_restore(&self.backend, &self.setup)?);
        }
        let blur = self.backdrop_blurs.blur_frame(
            surface,
            &built.state,
            built.scene.at(time.presentation),
            scaled_viewport.viewport.size,
        );
        let drawn = match &mut self.gpu {
            Gpu::Ready { state, .. } => {
                let frame = PresentFrame {
                    time,
                    scaled_viewport,
                    present_at: (state.control_mut(surface))
                        .and_then(|control| control.presentation_time(&time)),
                    state: &blur.state,
                };
                state.draw(surface, frame, &built.scene)
            }
            Gpu::Restoring(_) | Gpu::Draining(_) => Ok(Drawn::unmeasured(FrameOutcome::Pending)),
        };
        let drawn = match drawn {
            Ok(drawn) if drawn.outcome == FrameOutcome::Pending && self.gpu.device_lost() => {
                self.replace_lost_device(DeviceLossCause::ReportedLost, outputs)?;
                Drawn::unmeasured(self.outcome_after_loss_recovery())
            }
            Ok(drawn) => {
                if drawn.outcome != FrameOutcome::RejectedScene {
                    self.rejected_surfaces
                        .retain(|rejected| *rejected != surface);
                }
                drawn
            }
            Err(error)
                if !self.gpu.device_lost() && error.next_step() == NextStep::ChangeTheScene =>
            {
                if self.rejected_surfaces.insert(surface) {
                    log::error!(
                        "cannot draw a frame for surface {surface:?}: {}",
                        message_chain(&error)
                    );
                }
                Drawn {
                    draw_failures: std::iter::once(DrawFailure::of_error(&error)).collect(),
                    ..Drawn::unmeasured(FrameOutcome::RejectedScene)
                }
            }
            Err(error) => {
                self.recover_lost_device(
                    error,
                    RendererError::Draw,
                    DeviceLossCause::Draw,
                    outputs,
                )?;
                Drawn::unmeasured(self.outcome_after_loss_recovery())
            }
        };
        if drawn.outcome == FrameOutcome::Shown {
            self.backdrop_blurs.mark_shown(blur);
        }
        let cpu_time = cpu_start.and_then(ThreadCpuStamp::elapsed);
        if let Some(control) = self.gpu.control_mut(surface) {
            control.measured(cpu_time);
        }
        let contents = match &self.gpu {
            Gpu::Ready { state, .. } => state.contents(surface, scaled_viewport),
            Gpu::Restoring(_) | Gpu::Draining(_) => Ok(SurfaceContents::Outdated),
        };
        let contents = match contents {
            Ok(contents) => contents,
            Err(error) => {
                self.recover_lost_device(
                    error,
                    RendererError::ReadContents,
                    DeviceLossCause::ReadContents,
                    outputs,
                )?;
                SurfaceContents::Outdated
            }
        };
        outputs.extend(self.gpu.retire_completed());
        outputs.push(RendererOutput::Rendered(Box::new(Rendered {
            surface,
            time,
            scaled_viewport,
            drawn,
            contents,
            next_change: built.scene.next_change(time.presentation),
            cpu_time,
            work_duration: self.clock.now().saturating_sub(started_at),
        })));
        Ok(())
    }
}

fn scene_wake(before: Option<Duration>, after: Option<Duration>) -> Option<RendererOutput> {
    (after != before).then_some(RendererOutput::SceneWake(after))
}

#[cfg(test)]
mod tests;
