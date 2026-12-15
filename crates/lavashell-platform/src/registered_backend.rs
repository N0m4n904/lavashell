// SPDX-License-Identifier: GPL-3.0-only
use crate::{
    Attach, AttachError, Backend, CommitOutcome, Drawn, ExportedSurfaceService, FrameOutcome,
    PresentFrame, Reattach, RendererBackend, RendererSetup, RendererStart, ShutdownProgress,
    StreamTask, SurfaceContents, SurfaceControl, SurfaceRenderer,
};
use erased_renderer::ErasedRenderer;
use lavashell_core::frame::{FrameTime, ThreadCpuClockError};
use lavashell_core::geometry::ScaledViewport;
use lavashell_core::scene::tree::SceneSnapshot;
use lavashell_core::surface::{SurfaceId, SurfaceState};
use lavashell_draw::PathData;
use lavashell_error_chain::erased_failure::ErasedCause;
use lavashell_error_chain::next_step::{NamesNextStep, NextStep};
use lavashell_platform_native_window::NativeWindow;
use lavashell_renderer::RendererFailure;
use std::fmt;
use std::sync::{Arc, mpsc};
use std::time::Duration;

mod erased_attachments;
mod erased_renderer;

pub(crate) use erased_attachments::erase_controls_in;

trait BoxedSurfaceRenderer<C: SurfaceControl, S>:
    SurfaceRenderer<
        C,
        S,
        (),
        Error = RendererFailure,
        DrawError = RendererFailure,
        CommitError = RendererFailure,
        CarriedStreams = (),
    >
{
    fn into_boxed_reattachments(self: Box<Self>) -> Vec<Reattach<C, S>>;
}

impl<C: SurfaceControl, S, R> BoxedSurfaceRenderer<C, S> for R
where
    R: SurfaceRenderer<
            C,
            S,
            (),
            Error = RendererFailure,
            DrawError = RendererFailure,
            CommitError = RendererFailure,
            CarriedStreams = (),
        >,
{
    fn into_boxed_reattachments(self: Box<Self>) -> Vec<Reattach<C, S>> {
        (*self).into_reattachments()
    }
}

#[derive(Debug)]
pub struct RegisteredStartError {
    failure: RendererFailure,
    device_lost: bool,
}

impl RegisteredStartError {
    #[must_use]
    pub const fn is_device_lost(&self) -> bool {
        self.device_lost
    }
}

impl fmt::Display for RegisteredStartError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        fmt::Display::fmt(&self.failure, formatter)
    }
}

impl std::error::Error for RegisteredStartError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        std::error::Error::source(&self.failure)
    }
}

impl NamesNextStep for RegisteredStartError {
    fn next_step(&self) -> NextStep {
        self.failure.next_step()
    }
}

type StartRenderer<C, S> = Box<
    dyn Fn(
            &RendererSetup,
            RendererStart,
        ) -> Result<Box<dyn BoxedSurfaceRenderer<C, S>>, RegisteredStartError>
        + Send,
>;

pub struct RegisteredSurfaceBackend<C: SurfaceControl, S> {
    shows_scene: bool,
    start: StartRenderer<C, S>,
}

impl<C: SurfaceControl, S: Clone + 'static> RegisteredSurfaceBackend<C, S> {
    pub fn new<B, W>(backend: B, window: W) -> Self
    where
        B: RendererBackend<C, StartError: ErasedCause>,
        B::Renderer: SurfaceRenderer<
                C,
                B::Surface,
                B::Streams,
                Error: ErasedCause,
                DrawError: ErasedCause,
                CommitError: ErasedCause,
                CarriedStreams = (),
            >,
        W: Fn(S) -> B::Surface + Clone + Send + 'static,
    {
        Self {
            shows_scene: backend.shows_scene(),
            start: Box::new(move |setup, start| {
                let renderer = backend.start(setup, start).map_err(|error| {
                    let device_lost = backend.start_error_is_device_lost(&error);
                    RegisteredStartError {
                        failure: RendererFailure::of(error),
                        device_lost,
                    }
                })?;
                Ok(Box::new(ErasedRenderer::<C, S, B, W>::new(
                    renderer,
                    window.clone(),
                )))
            }),
        }
    }
}

impl<C: SurfaceControl, S: Send + 'static> Backend for RegisteredSurfaceBackend<C, S> {
    type Surface = S;
    type Streams = ();

    fn shows_scene(&self) -> bool {
        self.shows_scene
    }
}

impl<C: SurfaceControl, S: Send + 'static> RendererBackend<C> for RegisteredSurfaceBackend<C, S> {
    type Renderer = RegisteredSurfaceRenderer<C, S>;
    type StartError = RegisteredStartError;

    fn start(
        &self,
        setup: &RendererSetup,
        start: RendererStart,
    ) -> Result<RegisteredSurfaceRenderer<C, S>, RegisteredStartError> {
        Ok(RegisteredSurfaceRenderer {
            renderer: (self.start)(setup, start)?,
        })
    }

    fn start_error_is_device_lost(&self, error: &RegisteredStartError) -> bool {
        error.is_device_lost()
    }
}

pub struct RegisteredSurfaceRenderer<C: SurfaceControl, S> {
    renderer: Box<dyn BoxedSurfaceRenderer<C, S>>,
}

impl<C: SurfaceControl, S> SurfaceRenderer<C, S, ()> for RegisteredSurfaceRenderer<C, S> {
    type Error = RendererFailure;
    type DrawError = RendererFailure;
    type CommitError = RendererFailure;
    type CarriedStreams = ();

    fn attach(
        &mut self,
        attach: Attach<C, S>,
    ) -> Result<(), Box<AttachError<RendererFailure, C, S>>> {
        self.renderer.attach(attach)
    }

    fn into_reattachments(self) -> Vec<Reattach<C, S>> {
        self.renderer.into_boxed_reattachments()
    }

    fn take_streams(&mut self) {
        self.renderer.take_streams();
    }

    fn adopt_streams(&mut self, streams: ()) {
        self.renderer.adopt_streams(streams);
    }

    fn retire(&mut self, surface: SurfaceId) -> Option<C> {
        self.renderer.retire(surface)
    }

    fn retire_completed(&mut self) -> Vec<SurfaceId> {
        self.renderer.retire_completed()
    }

    fn retiring_surfaces(&self) -> Vec<SurfaceId> {
        self.renderer.retiring_surfaces()
    }

    fn begin_shutdown(&mut self) -> ShutdownProgress {
        self.renderer.begin_shutdown()
    }

    fn poll_shutdown(&mut self) -> ShutdownProgress {
        self.renderer.poll_shutdown()
    }

    fn control_mut(&mut self, surface: SurfaceId) -> Option<&mut C> {
        self.renderer.control_mut(surface)
    }

    fn set_outline(
        &mut self,
        surface: SurfaceId,
        outline: Option<PathData>,
    ) -> Result<(), RendererFailure> {
        self.renderer.set_outline(surface, outline)
    }

    fn run_on_streams(&mut self, task: StreamTask<()>) {
        self.renderer.run_on_streams(task);
    }

    fn service_exported_surfaces(&mut self) -> ExportedSurfaceService {
        self.renderer.service_exported_surfaces()
    }

    fn scene_deadline(&self) -> Option<Duration> {
        self.renderer.scene_deadline()
    }

    fn advance_scene(
        &mut self,
        scaled_viewport: ScaledViewport,
        now: Duration,
    ) -> Result<(), RendererFailure> {
        self.renderer.advance_scene(scaled_viewport, now)
    }

    fn draw(
        &mut self,
        surface: SurfaceId,
        frame: PresentFrame<'_>,
        snapshot: &SceneSnapshot,
    ) -> Result<Drawn, RendererFailure> {
        self.renderer.draw(surface, frame, snapshot)
    }

    fn contents(
        &self,
        surface: SurfaceId,
        scaled_viewport: ScaledViewport,
    ) -> Result<SurfaceContents, RendererFailure> {
        self.renderer.contents(surface, scaled_viewport)
    }

    fn commit_state(
        &mut self,
        surface: SurfaceId,
        state: &SurfaceState,
    ) -> Result<CommitOutcome, RendererFailure> {
        self.renderer.commit_state(surface, state)
    }

    fn device_lost(&self) -> bool {
        self.renderer.device_lost()
    }

    fn has_finished_a_frame(&self) -> bool {
        self.renderer.has_finished_a_frame()
    }
}

pub type RegisteredBackend = RegisteredSurfaceBackend<AnyControl, Arc<dyn NativeWindow>>;

pub type RegisteredRenderer = RegisteredSurfaceRenderer<AnyControl, Arc<dyn NativeWindow>>;

pub struct AnyControl(Box<dyn SurfaceControl<Error = RendererFailure, Message = QueuedMessage>>);

pub struct QueuedMessage;

impl AnyControl {
    fn with_messages<C: SurfaceControl>(control: C) -> (Self, mpsc::Sender<C::Message>) {
        let (sender, messages) = mpsc::channel();
        (Self(Box::new(Erased { control, messages })), sender)
    }
}

impl SurfaceControl for AnyControl {
    type Error = RendererFailure;
    type Message = QueuedMessage;

    fn receive(&mut self, queued: QueuedMessage) {
        self.0.receive(queued);
    }

    fn presentation_time(&self, frame: &FrameTime) -> Option<Duration> {
        self.0.presentation_time(frame)
    }

    fn prepare(&mut self, frame: &PresentFrame) -> Result<(), RendererFailure> {
        self.0.prepare(frame)
    }

    fn before_present(&mut self, frame: &PresentFrame) {
        self.0.before_present(frame);
    }

    fn after_present(&mut self, outcome: FrameOutcome) {
        self.0.after_present(outcome);
    }

    fn measured(&mut self, render_cpu: Result<Duration, ThreadCpuClockError>) {
        self.0.measured(render_cpu);
    }

    fn commit_state(&mut self, state: &SurfaceState) -> Result<CommitOutcome, RendererFailure> {
        self.0.commit_state(state)
    }
}

struct Erased<C: SurfaceControl> {
    control: C,
    messages: mpsc::Receiver<C::Message>,
}

impl<C: SurfaceControl> SurfaceControl for Erased<C> {
    type Error = RendererFailure;
    type Message = QueuedMessage;

    fn receive(&mut self, QueuedMessage: QueuedMessage) {
        for message in self.messages.try_iter() {
            self.control.receive(message);
        }
    }

    fn presentation_time(&self, frame: &FrameTime) -> Option<Duration> {
        self.control.presentation_time(frame)
    }

    fn prepare(&mut self, frame: &PresentFrame) -> Result<(), RendererFailure> {
        self.control.prepare(frame).map_err(RendererFailure::of)
    }

    fn before_present(&mut self, frame: &PresentFrame) {
        self.control.before_present(frame);
    }

    fn after_present(&mut self, outcome: FrameOutcome) {
        self.control.after_present(outcome);
    }

    fn measured(&mut self, render_cpu: Result<Duration, ThreadCpuClockError>) {
        self.control.measured(render_cpu);
    }

    fn commit_state(&mut self, state: &SurfaceState) -> Result<CommitOutcome, RendererFailure> {
        self.control
            .commit_state(state)
            .map_err(RendererFailure::of)
    }
}

#[cfg(test)]
mod tests;
