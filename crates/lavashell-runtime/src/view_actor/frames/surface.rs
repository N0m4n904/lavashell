// SPDX-License-Identifier: GPL-3.0-only
use crate::panels::{PanelContent, PanelFrames, PanelRequests};
use crate::scheduler::FrameSequence;
use crate::shape::SurfaceShape;
use lavashell_core::frame::{FrameTime, ThreadCpuClockError};
use lavashell_core::geometry::{ScaledViewport, Size, Viewport};
use lavashell_core::output::OutputInfo;
use lavashell_core::view::ViewStats;
use lavashell_platform::SurfaceContents;
use std::time::Duration;

#[derive(Clone, Copy)]
pub(super) enum ComposeWork {
    Pending(Duration),
    Finished(Duration),
}

impl ComposeWork {
    fn duration_at(self, at: Duration) -> Duration {
        match self {
            Self::Pending(started_at) => at.saturating_sub(started_at),
            Self::Finished(duration) => duration,
        }
    }
}

#[derive(Clone, Copy)]
pub(in crate::view_actor) struct FrameStart {
    pub(super) compose_work: ComposeWork,
    pub(super) view_cpu: Option<Result<Duration, ThreadCpuClockError>>,
    pub(super) view_stats: ViewStats,
    pub(super) timing: FrameTime,
    pub(super) scaled_viewport: ScaledViewport,
    pub(super) panel_frames: PanelFrames,
}

impl FrameStart {
    pub(super) fn composed(self) -> ComposedFrame {
        ComposedFrame {
            timing: self.timing,
            viewport: self.scaled_viewport.viewport,
        }
    }
}

#[derive(Clone, Copy)]
pub(crate) struct ComposedFrame {
    pub(crate) timing: FrameTime,
    pub(crate) viewport: Viewport,
}

pub(in crate::view_actor) struct StateCommit {
    pub(in crate::view_actor) composed: Option<ComposedFrame>,
    pub(in crate::view_actor) panel: Option<PanelRequests>,
}

#[derive(Clone, Copy)]
pub(super) struct DrawingFrame {
    pub(super) start: FrameStart,
    pub(super) compose_duration: Duration,
    pub(super) panel: Option<PanelRequests>,
    pub(super) observed: bool,
}

#[derive(Clone, Copy)]
pub(in crate::view_actor) struct FinishedDrawing {
    pub(super) start: FrameStart,
    pub(super) compose_duration: Duration,
    pub(super) observed: bool,
}

#[derive(Clone, Copy)]
struct LastFrame {
    scaled_viewport: ScaledViewport,
    contents: SurfaceContents,
}

pub(in crate::view_actor) struct ViewSurface {
    pub(in crate::view_actor) composition_order: i32,
    pub(super) composed: Option<FrameStart>,
    pub(super) drawing: Option<DrawingFrame>,
    last_frame: Option<LastFrame>,
    committing: Option<StateCommit>,
    pub(super) output: Option<OutputInfo>,
    pub(super) shape: SurfaceShape,
}

impl ViewSurface {
    pub(in crate::view_actor) fn new(shape: SurfaceShape, composition_order: i32) -> Self {
        Self {
            composition_order,
            composed: None,
            drawing: None,
            last_frame: None,
            committing: None,
            output: None,
            shape,
        }
    }

    pub(in crate::view_actor) fn forget_window(&mut self) {
        self.last_frame = None;
        self.shape.forget_key();
    }

    pub(in crate::view_actor) fn lose_contents(&mut self) {
        self.last_frame = None;
    }

    pub(in crate::view_actor) fn needs_visual_frame(&self, view_needs_frame: bool) -> bool {
        view_needs_frame || self.shape.needs_frame()
    }

    pub(in crate::view_actor) fn contents(
        &self,
        scaled_viewport: ScaledViewport,
    ) -> SurfaceContents {
        match self.last_frame {
            Some(last) if last.scaled_viewport == scaled_viewport => last.contents,
            _ => SurfaceContents::Outdated,
        }
    }

    pub(in crate::view_actor) fn panel_content(&self, size: Size) -> PanelContent {
        PanelContent {
            size,
            input: self.shape.accepts_input(),
        }
    }

    pub(in crate::view_actor) fn finish_compose(
        &mut self,
        sequence: Option<FrameSequence>,
        at: Duration,
    ) {
        if let Some(composed) = &mut self.composed
            && sequence >= Some(FrameSequence(composed.timing.sequence))
            && let ComposeWork::Pending(started_at) = composed.compose_work
        {
            composed.compose_work = ComposeWork::Finished(at.saturating_sub(started_at));
        }
    }

    pub(super) fn mark_drawing_observed(&mut self) -> Option<ComposedFrame> {
        let drawing = self.drawing.as_mut()?;
        if drawing.observed {
            return None;
        }
        drawing.observed = true;
        Some(drawing.start.composed())
    }

    pub(super) fn take_for_render(
        &mut self,
        timing: FrameTime,
        scaled_viewport: ScaledViewport,
        panel_frames: PanelFrames,
        view_stats: ViewStats,
        render_started_at: Duration,
    ) -> (FrameStart, Duration) {
        match self
            .composed
            .take()
            .filter(|composed| composed.timing.sequence == timing.sequence)
        {
            Some(composed) => {
                let compose_duration = composed.compose_work.duration_at(render_started_at);
                (composed, compose_duration)
            }
            None => (
                FrameStart {
                    compose_work: ComposeWork::Finished(Duration::ZERO),
                    view_cpu: Some(Ok(Duration::ZERO)),
                    view_stats,
                    timing,
                    scaled_viewport,
                    panel_frames,
                },
                Duration::ZERO,
            ),
        }
    }

    pub(in crate::view_actor) fn start_commit(&mut self, panel: Option<PanelRequests>) {
        let composed = self.composed.take().map(FrameStart::composed);
        self.committing = Some(StateCommit { composed, panel });
    }

    pub(in crate::view_actor) fn abandon_frame(&mut self) {
        self.composed = None;
        self.drawing = None;
    }

    pub(in crate::view_actor) fn finish_commit(&mut self) -> Option<StateCommit> {
        self.committing.take()
    }

    pub(in crate::view_actor) fn finish_drawing(
        &mut self,
        scaled_viewport: ScaledViewport,
        contents: SurfaceContents,
        time: FrameTime,
    ) -> Option<(FinishedDrawing, Option<PanelRequests>)> {
        self.last_frame = Some(LastFrame {
            scaled_viewport,
            contents,
        });
        let drawing = self.drawing?;
        if drawing.start.timing.sequence != time.sequence {
            return None;
        }
        self.drawing = None;
        Some((
            FinishedDrawing {
                start: drawing.start,
                compose_duration: drawing.compose_duration,
                observed: drawing.observed,
            },
            drawing.panel,
        ))
    }
}
