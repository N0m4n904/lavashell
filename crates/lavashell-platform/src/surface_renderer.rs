// SPDX-License-Identifier: GPL-3.0-only
use crate::{
    Attach, CommitOutcome, ExportedSurfaceService, FrameOutcome, PresentFrame, StreamTask,
    SurfaceControl,
};
use lavashell_core::frame::{GpuFrameTime, RenderStats};
use lavashell_core::geometry::ScaledViewport;
use lavashell_core::output::OutputInfo;
use lavashell_core::scene::tree::SceneSnapshot;
use lavashell_core::surface::{SurfaceId, SurfaceState};
use lavashell_draw::PathData;
use lavashell_error_chain::next_step::NamesNextStep;
use lavashell_renderer::{DrawFailures, SurfaceContents};
use std::time::Duration;

pub trait SurfaceRenderer<C: SurfaceControl, Surface, Streams> {
    type Error: std::error::Error + NamesNextStep + Send + 'static;
    type DrawError: std::error::Error + NamesNextStep + Send + 'static;
    type CommitError: std::error::Error + Send + 'static;
    type CarriedStreams;

    fn attach(
        &mut self,
        attach: Attach<C, Surface>,
    ) -> Result<(), Box<AttachError<Self::Error, C, Surface>>>;

    fn into_reattachments(self) -> Vec<Reattach<C, Surface>>
    where
        Self: Sized;

    fn take_streams(&mut self) -> Self::CarriedStreams;

    fn adopt_streams(&mut self, streams: Self::CarriedStreams);

    fn retire(&mut self, surface: SurfaceId) -> Option<C>;

    fn retire_completed(&mut self) -> Vec<SurfaceId> {
        Vec::new()
    }

    fn retiring_surfaces(&self) -> Vec<SurfaceId> {
        Vec::new()
    }

    fn begin_shutdown(&mut self) -> ShutdownProgress {
        ShutdownProgress::finished()
    }

    fn poll_shutdown(&mut self) -> ShutdownProgress {
        ShutdownProgress::finished()
    }

    fn control_mut(&mut self, surface: SurfaceId) -> Option<&mut C>;

    fn set_outline(
        &mut self,
        surface: SurfaceId,
        outline: Option<PathData>,
    ) -> Result<(), Self::Error>;

    fn run_on_streams(&mut self, task: StreamTask<Streams>);

    fn service_exported_surfaces(&mut self) -> ExportedSurfaceService {
        ExportedSurfaceService::Unsupported
    }

    fn scene_deadline(&self) -> Option<Duration>;

    fn advance_scene(
        &mut self,
        scaled_viewport: ScaledViewport,
        now: Duration,
    ) -> Result<(), Self::Error>;

    fn draw(
        &mut self,
        surface: SurfaceId,
        frame: PresentFrame<'_>,
        snapshot: &SceneSnapshot,
    ) -> Result<Drawn, Self::DrawError>;

    fn contents(
        &self,
        surface: SurfaceId,
        scaled_viewport: ScaledViewport,
    ) -> Result<SurfaceContents, Self::Error>;

    fn commit_state(
        &mut self,
        surface: SurfaceId,
        state: &SurfaceState,
    ) -> Result<CommitOutcome, Self::CommitError>;

    fn device_lost(&self) -> bool;

    fn has_finished_a_frame(&self) -> bool;
}

pub struct ShutdownProgress {
    pub retired: Vec<SurfaceId>,
    pub finished: bool,
}

impl ShutdownProgress {
    #[must_use]
    pub const fn finished() -> Self {
        Self {
            retired: Vec::new(),
            finished: true,
        }
    }
}

pub struct AttachError<E, C, S> {
    pub error: E,
    pub attach: Attach<C, S>,
}

impl<E, C, S> AttachError<E, C, S> {
    #[must_use]
    pub fn boxed(error: E, attach: Attach<C, S>) -> Box<Self> {
        Box::new(Self { error, attach })
    }
}

pub struct Reattach<C, W> {
    pub attach: Attach<C, W>,
    pub outline: Option<PathData>,
}

#[derive(Clone, Debug)]
pub struct Drawn {
    pub outcome: FrameOutcome,
    pub stats: RenderStats,
    pub draw_failures: DrawFailures,
    pub gpu: Option<GpuFrameTime>,
    pub output: Option<OutputInfo>,
    pub scene_generation: Option<u64>,
}

impl Drawn {
    #[must_use]
    pub fn unmeasured(outcome: FrameOutcome) -> Self {
        Self {
            outcome,
            stats: RenderStats::default(),
            draw_failures: DrawFailures::default(),
            gpu: None,
            output: None,
            scene_generation: None,
        }
    }
}
