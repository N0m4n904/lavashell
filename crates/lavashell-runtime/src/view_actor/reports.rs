// SPDX-License-Identifier: GPL-3.0-only
use super::ViewActor;
use crate::controls_actor::ControlsOutput;
use crate::lifecycle::Lifecycle;
use crate::renderer_actor::RendererOutput;
use crate::scene_pipeline::BuilderReport;
use crate::scheduler::{SchedulerInput, SchedulerOutput};
use crate::view_actor::ViewError;
use lavashell_core::frame::FrameStage;
use lavashell_core::surface::SurfaceId;
use lavashell_platform::{CommitOutcome, PlatformRequest, RenderedPlatform, SurfaceRequest};

impl<P: RenderedPlatform> ViewActor<P> {
    pub(super) fn scene_report(&mut self, report: BuilderReport) {
        match report {
            BuilderReport::Built {
                surface,
                sequence,
                built,
            } => {
                if !self.surfaces.records().is_open(surface) {
                    return;
                }
                drop(self.built.insert(surface, built));
                self.surfaces
                    .finish_compose(surface, sequence, self.clock.now());
                self.schedule(SchedulerInput::Built { surface, sequence });
            }
            BuilderReport::StateChanged { surface, built } => {
                if !self.surfaces.records().is_open(surface) {
                    return;
                }
                drop(self.built.insert(surface, built));
                self.schedule(SchedulerInput::StateChanged(surface));
            }
            BuilderReport::Restart { surface, error } => {
                if let Some(view) = self.surfaces.records_mut().open_view_mut(surface) {
                    self.actors.scene.restart_view(surface, view, &error);
                }
            }
        }
    }

    pub(super) fn renderer_output(&mut self, output: RendererOutput) -> Result<(), ViewError> {
        match output {
            RendererOutput::Rendered(rendered) => self.rendered(*rendered),
            RendererOutput::Committed(id, outcome) => self.committed(id, outcome),
            RendererOutput::Retired(id) => self.retired(id)?,
            RendererOutput::ContentsLost(id) => {
                self.surfaces.lose_contents(id);
                self.schedule(SchedulerInput::ContentsLost(id));
            }
            RendererOutput::SceneWake(deadline) => self.pacing.set_scene_deadline(deadline),
        }
        Ok(())
    }

    pub(super) fn controls_output(&mut self, output: ControlsOutput) -> Result<(), ViewError> {
        match output {
            ControlsOutput::Committed(id, outcome) => self.committed(id, outcome),
            ControlsOutput::Retired(id) => self.retired(id)?,
        }
        Ok(())
    }

    pub(super) fn scheduler_output(&mut self, output: SchedulerOutput) -> Result<(), ViewError> {
        match output {
            SchedulerOutput::Frame {
                surface,
                kind,
                time,
            } => self.pacing.start_frame(surface, kind, time),
            SchedulerOutput::CommitState(surface) => {
                let built = self.built_surface(surface);
                self.pacing.commit_state(surface, built);
            }
            SchedulerOutput::Report(report) => {
                if report.stage == FrameStage::Presented {
                    let presented_at = report.presentation_time.unwrap_or(report.observed);
                    let refresh = report.presented_refresh.or(report.timing.refresh);
                    if let Some(refresh) = refresh {
                        self.outputs
                            .record_presented_refresh(report.surface, refresh);
                        self.sync_frame_work_target();
                    }
                    self.surfaces.records().hosted().presented_in(
                        report.surface,
                        presented_at,
                        refresh,
                    );
                }
                if let Some(observer) = &mut self.observers.frame_report {
                    observer(*report);
                }
            }
            SchedulerOutput::WakeAt(wake) => self.pacing.set_scheduler_wake(wake),
            SchedulerOutput::FrameDemand { surface, demand } => {
                if self.surfaces.records().is_open(surface) {
                    return self.request(PlatformRequest::FrameDemand(surface, demand));
                }
            }
        }
        Ok(())
    }

    pub(super) fn commit_built_states(&mut self) -> Result<(), ViewError> {
        for (id, built) in self.pacing.take_state_commits() {
            let requests = self.surfaces.panel_requests(id, &built.state);
            if let Some(surface) = self.surfaces.configured_view_surface(id) {
                surface.start_commit(requests);
                self.actors.commit_state(id, built)?;
            }
        }
        Ok(())
    }

    fn committed(&mut self, id: SurfaceId, outcome: CommitOutcome) {
        if let Some(frame) = self.surfaces.committed(id, outcome)
            && let Some(view) = self.surfaces.records().open_view(id)
        {
            self.observers.observe_view(id, frame, view);
        }
        self.schedule(SchedulerInput::Committed(id));
    }

    fn retired(&mut self, id: SurfaceId) -> Result<(), ViewError> {
        let Some(lifecycle) = self.surfaces.records().lifecycle(id) else {
            return Ok(());
        };
        self.request(PlatformRequest::Surface(SurfaceRequest::Release(id)))?;
        if lifecycle == Lifecycle::Closing {
            self.retire_surface(id)?;
        }
        Ok(())
    }
}
