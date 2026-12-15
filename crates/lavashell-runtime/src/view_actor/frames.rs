// SPDX-License-Identifier: GPL-3.0-only
mod compose;
mod surface;

use super::ViewActor;
use super::pacing::{PrepareKind, StartedSurfaceFrames};
use crate::frame_report::{FrameReport, Submission};
use crate::panels::PanelFrames;
use crate::renderer_actor::{Rendered, RendererInput};
use crate::scene_pipeline::FrameStatus;
use crate::scheduler::{FrameSequence, SchedulerInput};
use crate::view_actions::ActionBatch;
use crate::view_actor::{Stopped, ViewError};
use compose::warn_whole_scene_next;
pub(super) use compose::{finish_frame, send_frame, send_surface_state};
use lavashell_actor::Closed;
use lavashell_core::frame::{FrameStage, FrameTime, ThreadCpuClockError, ThreadCpuStamp};
use lavashell_core::surface::{SurfaceChange, SurfaceId};
use lavashell_core::view::{FrameError, SlotUpdate, View, update_slots_into_at};
use lavashell_platform::{Drawn, FrameOutcome, PlatformRequest, RenderedPlatform};
use std::time::Duration;
pub(crate) use surface::ComposedFrame;
use surface::{ComposeWork, DrawingFrame, FrameStart};
pub(super) use surface::{FinishedDrawing, StateCommit, ViewSurface};

impl<P: RenderedPlatform> ViewActor<P> {
    pub(super) fn render(&mut self) -> Result<(), ViewError> {
        self.execute_surface_requests()?;
        self.commit_built_states()?;
        self.submit_transfers()?;
        self.surfaces.records_mut().deliver_to_guests();
        self.accessibility_updates()?;
        let mut actions = self.action_queue.take_batch();
        let order = self.surfaces.composition_order();
        self.advance_scene()?;
        let mut started = self.pacing.take_started_frames();
        let mut composed = false;
        for &id in &order {
            let Some(StartedSurfaceFrames { render, prepare }) = started.remove(&id) else {
                continue;
            };
            if !self.surfaces.records().is_configured(id) {
                continue;
            }
            if let Some(timing) = render {
                self.render_surface(id, timing)?;
            }
            if let Some((kind, timing)) = prepare {
                if self.actors.scene.intake_held() {
                    self.pacing.start_frame(id, kind.frame_kind(), timing);
                } else {
                    match kind {
                        PrepareKind::Compose => {
                            if !composed {
                                self.notify_frame(timing);
                                composed = true;
                            }
                            self.compose_surface(id, timing, &mut actions)?;
                        }
                        PrepareKind::Slots => {
                            self.update_surface_slots(id, timing, &mut actions, &mut composed)?;
                        }
                    }
                }
            }
        }
        self.action_queue.requeue(actions);
        self.surfaces.records().release_ungrafted_guests();
        for &id in &order {
            let queued = self.action_queue.has_pending_for(id);
            self.want_frame(id, queued);
        }
        Ok(())
    }

    fn want_frame(&self, id: SurfaceId, actions_queued: bool) {
        if let Some(wants) = self
            .surfaces
            .wanted_frame(id, actions_queued, self.clock.now())
        {
            self.schedule(wants);
        }
    }

    fn advance_scene(&self) -> Result<(), ViewError> {
        if self.pacing.scene_due(self.clock.now())
            && let Some(scaled_viewport) = self.surfaces.first_configured_scaled_viewport()
            && let Some(renderer) = self.actors.renderer()
        {
            renderer.send(RendererInput::AdvanceScene(scaled_viewport))?;
        }
        Ok(())
    }

    fn notify_frame(&mut self, timing: FrameTime) {
        let since_last_tick = self.pacing.tick(self.clock.now());
        if let Some(tick) = self.observers.tick.as_mut() {
            tick(since_last_tick);
        }
        if let Some(callback) = self.observers.frame.as_mut() {
            callback(timing);
        }
    }

    fn observe_active_drawing(&mut self, id: SurfaceId) {
        let Some((surface, view)) = self.surfaces.open_surface_and_view(id) else {
            return;
        };
        if let Some(frame) = surface.mark_drawing_observed() {
            self.observers.observe_view(id, frame, view);
        }
    }

    fn update_surface_slots(
        &mut self,
        id: SurfaceId,
        timing: FrameTime,
        actions: &mut ActionBatch,
        composed: &mut bool,
    ) -> Result<(), ViewError> {
        let started_at = self.clock.now();
        let cpu = self.observers.start_reported_cpu_time();
        self.observe_active_drawing(id);
        let fallback = |actor: &mut Self,
                        actions: &mut ActionBatch,
                        composed: &mut bool|
         -> Result<(), ViewError> {
            if !*composed {
                actor.notify_frame(timing);
                *composed = true;
            }
            actor.compose_surface_with_cpu(id, timing, actions, started_at, cpu)
        };
        if actions.has_pending_for(id) {
            return fallback(self, actions, composed);
        }
        let updated = {
            let mut sink = self.actors.scene.sink(id, None);
            let (view, viewport) = self.surfaces.open_view(id)?;
            if !sink.any_frame_ended() || view.needs_compose() {
                SlotUpdate::NeedsCompose
            } else if view.needs_slot_update() {
                match update_slots_into_at(view, viewport, timing, &mut sink) {
                    Ok(update) => update,
                    Err(FrameError::Sink(Closed)) => {
                        return Err(ViewError::Stopped(Stopped::Scene));
                    }
                    Err(error) => {
                        warn_whole_scene_next(&error);
                        SlotUpdate::NeedsCompose
                    }
                }
            } else {
                SlotUpdate::Updated
            }
        };
        if updated == SlotUpdate::NeedsCompose {
            return fallback(self, actions, composed);
        }
        if self
            .surfaces
            .records()
            .hosted_needs_frame(id, self.clock.now())
        {
            self.shaper.start_frame(id);
            self.compose_guests(id, timing)?;
        }
        let sequence = Some(FrameSequence(timing.sequence));
        let status = self
            .actors
            .scene
            .sink(id, sequence)
            .end_state_frame()
            .map_err(|Closed| ViewError::Stopped(Stopped::Scene))?;
        self.show_changed_cursors(id)?;
        let panel_frames = self.surfaces.panel_frames(id);
        self.record_composed_frame(id, timing, started_at, cpu, status, panel_frames)?;
        self.publish_accessibility(id)?;
        if status == FrameStatus::Open {
            self.schedule(SchedulerInput::Built {
                surface: id,
                sequence,
            });
        }
        Ok(())
    }

    fn compose_surface(
        &mut self,
        id: SurfaceId,
        timing: FrameTime,
        actions: &mut ActionBatch,
    ) -> Result<(), ViewError> {
        let started_at = self.clock.now();
        let cpu = self.observers.start_reported_cpu_time();
        self.observe_active_drawing(id);
        self.compose_surface_with_cpu(id, timing, actions, started_at, cpu)
    }

    fn compose_surface_with_cpu(
        &mut self,
        id: SurfaceId,
        timing: FrameTime,
        actions: &mut ActionBatch,
        started_at: Duration,
        cpu: Option<Result<ThreadCpuStamp, ThreadCpuClockError>>,
    ) -> Result<(), ViewError> {
        let (change, window) = self.compose_fitted_view(id, timing, actions)?;
        let answers_applied = (self.surfaces.records().open_viewport(id))
            .is_some_and(|viewport| self.surfaces.panel_answers_applied_box(id, viewport.size));
        let answered_before_update = answers_applied
            .then(|| self.surfaces.take_answered_configure(id))
            .flatten();
        self.update_panel_after_compose(id, change, timing, actions)?;
        self.compose_guests(id, timing)?;
        self.show_changed_cursors(id)?;
        let shape_changes = self.update_shape(id)?;
        let window_geometry = window.map(SurfaceChange::WindowGeometry);
        let configure =
            answered_before_update.or_else(|| self.surfaces.take_answered_configure(id));
        let sequence = Some(FrameSequence(timing.sequence));
        let sink = self.actors.scene.sink(id, sequence);
        let changes = (shape_changes.into_iter())
            .chain(window_geometry)
            .chain(configure);
        let status = send_surface_state(sink, &self.surfaces, id, changes)?;
        let panel_frames = if answers_applied {
            PanelFrames::Drawn
        } else {
            self.surfaces.panel_frames(id)
        };
        self.record_composed_frame(id, timing, started_at, cpu, status, panel_frames)?;
        self.publish_accessibility(id)?;
        if status == FrameStatus::Open {
            self.schedule(SchedulerInput::Built {
                surface: id,
                sequence,
            });
        }
        Ok(())
    }

    fn record_composed_frame(
        &mut self,
        id: SurfaceId,
        timing: FrameTime,
        started_at: Duration,
        cpu: Option<Result<ThreadCpuStamp, ThreadCpuClockError>>,
        status: FrameStatus,
        panel_frames: PanelFrames,
    ) -> Result<(), ViewError> {
        let view_stats = self
            .surfaces
            .records()
            .open_view(id)
            .map(View::stats)
            .ok_or(ViewError::SurfaceNotOpen(id))?;
        let compose_work = match status {
            FrameStatus::Open => ComposeWork::Finished(self.clock.now().saturating_sub(started_at)),
            FrameStatus::Ended => ComposeWork::Pending(started_at),
        };
        let (surface, scaled_viewport) = self.surfaces.open_surface(id)?;
        surface.composed = Some(FrameStart {
            compose_work,
            view_cpu: cpu.map(|stamp| stamp.and_then(ThreadCpuStamp::elapsed)),
            view_stats,
            timing,
            scaled_viewport,
            panel_frames,
        });
        Ok(())
    }

    fn show_changed_cursors(&mut self, id: SurfaceId) -> Result<(), ViewError> {
        let Some(cursor) = self.surfaces.records().cursor(id) else {
            return Ok(());
        };
        for request in self.input.changed_cursors(id, cursor) {
            self.request(PlatformRequest::Input(request))?;
        }
        Ok(())
    }

    fn render_surface(&mut self, id: SurfaceId, timing: FrameTime) -> Result<(), ViewError> {
        let Some(renderer) = self.actors.renderer() else {
            self.schedule(SchedulerInput::Unrendered {
                surface: id,
                frame: timing,
            });
            return Ok(());
        };
        let built = self.built_surface(id);
        let panel = self.surfaces.panel_requests(id, &built.state);
        let panel_frames = self.surfaces.panel_frames(id);
        let render_started_at = self.clock.now();
        let fallback_stats = self
            .surfaces
            .records()
            .open_view(id)
            .map(View::stats)
            .ok_or(ViewError::SurfaceNotOpen(id))?;
        let (surface, scaled_viewport) = self.surfaces.open_surface(id)?;
        let (start, compose_duration) = surface.take_for_render(
            timing,
            scaled_viewport,
            panel_frames,
            fallback_stats,
            render_started_at,
        );
        if start.panel_frames == PanelFrames::Held {
            self.surfaces.abandon_frame(id);
            self.schedule(SchedulerInput::Unrendered {
                surface: id,
                frame: timing,
            });
            return Ok(());
        }
        surface.drawing = Some(DrawingFrame {
            start,
            compose_duration,
            panel,
            observed: false,
        });
        renderer.send(RendererInput::Render {
            surface: id,
            time: start.timing,
            scaled_viewport: start.scaled_viewport,
            built,
        })?;
        Ok(())
    }

    pub(super) fn rendered(&mut self, rendered: Rendered) {
        let Rendered {
            surface: id,
            time,
            scaled_viewport,
            drawn,
            contents,
            next_change,
            cpu_time,
            work_duration,
        } = rendered;
        let outcome = drawn.outcome;
        let finished = (self.surfaces).rendered(id, scaled_viewport, contents, time, outcome);
        if let Some(finished) = finished {
            self.report_frame(id, drawn, &finished, cpu_time, work_duration);
        }
        self.schedule(SchedulerInput::Published {
            surface: id,
            next_change,
        });
        self.schedule(SchedulerInput::Rendered {
            surface: id,
            frame: time,
            outcome,
            cost: cpu_time,
        });
    }

    fn report_frame(
        &mut self,
        id: SurfaceId,
        drawn: Drawn,
        finished: &FinishedDrawing,
        render_cpu: Result<Duration, ThreadCpuClockError>,
        render_work: Duration,
    ) {
        let Some((surface, view)) = self.surfaces.open_surface_and_view(id) else {
            return;
        };
        let start = finished.start;
        if !finished.observed {
            self.observers.observe_view(id, start.composed(), view);
        }
        if let Some(info) = drawn.output
            && surface.output != Some(info)
        {
            surface.output = Some(info);
            if let Some(observer) = &mut self.observers.output {
                observer(id, info);
            }
        }
        match drawn.outcome {
            FrameOutcome::Shown => {
                view.record_presentation(start.timing.presentation);
            }
            FrameOutcome::RejectedScene => {}
            FrameOutcome::Stale => {
                view.invalidate();
                return;
            }
            FrameOutcome::Pending | FrameOutcome::EmptySurface => return,
        }
        let observed = self.clock.now();
        if let Some(hints) = &mut self.frame_work_hints {
            hints.report_compose_work(finished.compose_duration);
            hints.report_render_work(render_work);
        }
        if let Some(observer) = &mut self.observers.frame_report
            && let Some(view_cpu) = start.view_cpu
        {
            observer(FrameReport {
                surface: id,
                timing: start.timing,
                stage: FrameStage::Submitted,
                observed,
                presentation_time: None,
                presented_refresh: None,
                metrics: None,
                flags: None,
                submission: Some(Submission {
                    view_cpu_time: view_cpu,
                    render_cpu_time: render_cpu,
                    view: start.view_stats,
                    render: drawn.stats,
                    draw_failures: drawn.draw_failures,
                    scene: drawn.scene_generation,
                    gpu: drawn.gpu,
                }),
            });
        }
    }
}

#[cfg(test)]
mod tests;
