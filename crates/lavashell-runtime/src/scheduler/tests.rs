// SPDX-License-Identifier: GPL-3.0-only
use super::*;
use crate::test_error::{TestResult, negative_cpu_time};
use lavashell_core::frame::PresentationFlags;
use lavashell_ids::IdsExhausted;
use lavashell_test_fixtures::issued_surface_id;

fn window() -> Result<SurfaceId, IdsExhausted> {
    issued_surface_id(1)
}

#[derive(Debug, thiserror::Error)]
#[error("the scheduler did not return the expected output")]
pub(crate) struct MissingOutput;

fn ms(millis: u64) -> Duration {
    Duration::from_millis(millis)
}

struct Script {
    window: SurfaceId,
    scheduler: FrameScheduler,
    wakes: Vec<Option<Duration>>,
    demands: Vec<FrameDemand>,
}

impl Script {
    fn opened(redraw: Redraw) -> Result<Self, IdsExhausted> {
        Self::opened_with(RedrawPolicy {
            display_timed: redraw,
            app_timed: redraw,
        })
    }

    fn opened_with(redraw: RedrawPolicy) -> Result<Self, IdsExhausted> {
        let window = window()?;
        let mut script = Self {
            window,
            scheduler: FrameScheduler::new(redraw),
            wakes: Vec::new(),
            demands: Vec::new(),
        };
        assert!(script.at(0, SchedulerInput::Opened(window)).is_empty());
        Ok(script)
    }

    fn at(&mut self, millis: u64, input: SchedulerInput) -> Vec<SchedulerOutput> {
        let mut out = Vec::new();
        self.scheduler.handle(ms(millis), input, &mut out);
        out.retain(|output| match *output {
            SchedulerOutput::WakeAt(wake) => {
                self.wakes.push(wake);
                false
            }
            SchedulerOutput::FrameDemand { surface, demand } if surface == self.window => {
                self.demands.push(demand);
                false
            }
            SchedulerOutput::Frame { .. }
            | SchedulerOutput::CommitState(_)
            | SchedulerOutput::Report(_)
            | SchedulerOutput::FrameDemand { .. } => true,
        });
        out
    }

    fn frame_at(
        &mut self,
        millis: u64,
        input: SchedulerInput,
        expected: FrameKind,
    ) -> TestResult<FrameTime> {
        match self.at(millis, input).as_slice() {
            [
                SchedulerOutput::Frame {
                    surface,
                    kind,
                    time,
                },
            ] if *surface == self.window && *kind == expected => Ok(*time),
            _ => Err(MissingOutput.into()),
        }
    }

    fn compose_at(&mut self, millis: u64, input: SchedulerInput) -> TestResult<FrameTime> {
        self.frame_at(millis, input, FrameKind::Compose)
    }

    fn render_at(&mut self, millis: u64, input: SchedulerInput) -> TestResult<FrameTime> {
        self.frame_at(millis, input, FrameKind::Render)
    }

    fn drawn_at(&mut self, millis: u64, input: SchedulerInput) -> TestResult<FrameTime> {
        let composed = self.compose_at(millis, input)?;
        let drawn = self.render_at(millis, built(composed.sequence)?)?;
        assert_eq!(drawn.sequence, composed.sequence);
        Ok(drawn)
    }

    fn report_at(&mut self, millis: u64, input: SchedulerInput) -> TestResult<FrameReport> {
        let mut outputs = self.at(millis, input).into_iter();
        match (outputs.next(), outputs.next()) {
            (Some(SchedulerOutput::Report(report)), None) => Ok(*report),
            _ => Err(MissingOutput.into()),
        }
    }

    fn present_at(&mut self, at: u64, frame: FrameTime, refresh: Option<Duration>) -> TestResult {
        let report = self.report_at(at, presented(frame, Some(ms(at)), refresh)?)?;
        assert_eq!(report.stage, FrameStage::Presented);
        Ok(())
    }

    fn next_wake_at(&self, millis: u64) -> Option<Duration> {
        self.scheduler.next_wake(ms(millis))
    }
}

fn wants(view: ViewState, deadline: Option<Duration>) -> Result<SchedulerInput, IdsExhausted> {
    Ok(SchedulerInput::Wants {
        surface: window()?,
        view,
        deadline,
    })
}

fn published(next_change: Option<Duration>) -> Result<SchedulerInput, IdsExhausted> {
    Ok(SchedulerInput::Published {
        surface: window()?,
        next_change,
    })
}

fn built(sequence: u64) -> Result<SchedulerInput, IdsExhausted> {
    Ok(SchedulerInput::Built {
        surface: window()?,
        sequence: Some(FrameSequence(sequence)),
    })
}

fn rendered(
    frame: FrameTime,
    outcome: FrameOutcome,
    cost: Duration,
) -> Result<SchedulerInput, IdsExhausted> {
    Ok(SchedulerInput::Rendered {
        surface: window()?,
        frame,
        outcome,
        cost: Ok(cost),
    })
}

fn shown(frame: FrameTime, cost: Duration) -> Result<SchedulerInput, IdsExhausted> {
    rendered(frame, FrameOutcome::Shown, cost)
}

fn unrendered(frame: FrameTime) -> Result<SchedulerInput, IdsExhausted> {
    Ok(SchedulerInput::Unrendered {
        surface: window()?,
        frame,
    })
}

fn starts_commit(outputs: &[SchedulerOutput], window: SurfaceId) -> bool {
    matches!(outputs, [SchedulerOutput::CommitState(surface)] if *surface == window)
}

fn display_ready() -> Result<SchedulerInput, IdsExhausted> {
    Ok(SchedulerInput::Timing(TimingEvent::DisplayReady(window()?)))
}

fn display_ready_at(
    frame_time: Duration,
    expected_presentation: Option<Duration>,
) -> Result<SchedulerInput, IdsExhausted> {
    Ok(SchedulerInput::Timing(TimingEvent::DisplayReadyAt {
        surface: window()?,
        timing: lavashell_platform::DisplayFrameTiming {
            frame_time,
            expected_presentation,
        },
    }))
}

fn presented(
    frame: FrameTime,
    time: Option<Duration>,
    refresh: Option<Duration>,
) -> Result<SchedulerInput, IdsExhausted> {
    Ok(SchedulerInput::Timing(TimingEvent::Presented {
        surface: window()?,
        frame,
        time,
        refresh,
        flags: PresentationFlags::default(),
    }))
}

fn output_refresh(refresh: Option<Duration>) -> Result<SchedulerInput, IdsExhausted> {
    Ok(SchedulerInput::OutputRefresh {
        surface: window()?,
        refresh,
    })
}

fn presented_after_16_ms() -> TestResult<Script> {
    let mut script = Script::opened(Redraw::OnChange)?;
    let first = script.drawn_at(0, wants(ViewState::Changed, None)?)?;
    assert!(script.at(1, shown(first, ms(1))?).is_empty());
    assert!(script.at(2, display_ready()?).is_empty());
    let second = script.drawn_at(2, wants(ViewState::Changed, None)?)?;
    assert!(script.at(3, shown(second, ms(1))?).is_empty());
    script.present_at(16, first, None)?;
    script.present_at(18, second, None)?;
    Ok(script)
}

fn presented_on_a_10_ms_refresh() -> TestResult<Script> {
    let mut script = Script::opened(Redraw::OnChange)?;
    let first = script.drawn_at(0, wants(ViewState::Changed, None)?)?;
    assert!(script.at(1, shown(first, ms(1))?).is_empty());
    script.present_at(6, first, Some(ms(10)))?;
    assert!(script.at(7, display_ready()?).is_empty());
    let second = script.drawn_at(7, wants(ViewState::Changed, None)?)?;
    assert!(script.at(8, shown(second, ms(1))?).is_empty());
    script.present_at(16, second, Some(ms(10)))?;
    Ok(script)
}

#[test]
fn a_view_composes_again_only_once_the_display_is_ready() -> TestResult {
    let mut script = Script::opened(Redraw::OnChange)?;
    let first = script.compose_at(0, wants(ViewState::Changed, None)?)?;
    assert!(script.at(1, wants(ViewState::Changed, None)?).is_empty());
    let drawn = script.render_at(2, built(first.sequence)?)?;
    assert_eq!(drawn.sequence, first.sequence);
    assert!(script.at(3, wants(ViewState::Changed, None)?).is_empty());
    assert!(script.at(4, shown(first, ms(4))?).is_empty());
    assert!(script.at(5, wants(ViewState::Changed, None)?).is_empty());
    let second = script.compose_at(16, display_ready()?)?;
    assert_eq!(second.sequence, first.sequence + 1);
    Ok(())
}

#[test]
fn a_continuous_redraw_composes_when_the_display_is_ready() -> TestResult {
    let mut script = Script::opened(Redraw::Continuous)?;
    let first = script.compose_at(0, wants(ViewState::Unchanged, None)?)?;
    assert!(script.at(1, wants(ViewState::Unchanged, None)?).is_empty());
    let drawn = script.render_at(2, built(first.sequence)?)?;
    assert_eq!(drawn.sequence, first.sequence);
    assert!(script.at(3, shown(first, ms(1))?).is_empty());
    let second = script.compose_at(16, display_ready()?)?;
    assert_eq!(second.sequence, first.sequence + 1);
    Ok(())
}

#[test]
fn a_view_that_needs_nothing_composes_nothing_when_the_display_is_ready() -> TestResult {
    let mut script = Script::opened(Redraw::OnChange)?;
    let first = script.drawn_at(0, wants(ViewState::Changed, None)?)?;
    assert!(script.at(4, shown(first, ms(4))?).is_empty());
    assert!(script.at(16, display_ready()?).is_empty());
    assert!(script.at(16, wants(ViewState::Unchanged, None)?).is_empty());
    Ok(())
}

#[test]
fn a_continuous_redraw_composes_an_unchanged_view() -> TestResult {
    let mut script = Script::opened(Redraw::Continuous)?;
    let first = script.compose_at(0, wants(ViewState::Unchanged, None)?)?;
    assert_eq!(first.sequence, 1);
    Ok(())
}

#[test]
fn an_unconfigured_surface_starts_no_frame() -> TestResult {
    let mut script = Script::opened(Redraw::Continuous)?;
    assert!(script.at(0, published(Some(ms(0)))?).is_empty());
    assert!(
        script
            .at(0, wants(ViewState::Unconfigured, None)?)
            .is_empty()
    );
    Ok(())
}

#[test]
fn with_a_refresh_a_frame_targets_the_first_refresh_after_its_render_cost() -> TestResult {
    let mut script = Script::opened(Redraw::OnChange)?;
    let first = script.drawn_at(90, wants(ViewState::Changed, None)?)?;
    assert!(script.at(94, shown(first, ms(4))?).is_empty());
    script.present_at(100, first, Some(ms(10)))?;
    assert!(script.at(100, display_ready()?).is_empty());
    let second = script.drawn_at(100, wants(ViewState::Changed, None)?)?;
    assert!(script.at(104, shown(second, ms(4))?).is_empty());
    let report = script.report_at(111, presented(second, Some(ms(110)), Some(ms(10)))?)?;
    assert_eq!(report.stage, FrameStage::Presented);
    assert_eq!(report.observed, ms(110));
    assert!(script.at(117, display_ready()?).is_empty());
    let third = script.compose_at(117, wants(ViewState::Changed, None)?)?;
    assert_eq!(third.presentation, ms(130));
    assert_eq!(third.refresh, Some(ms(10)));
    Ok(())
}

#[test]
fn the_render_cost_is_the_reported_cost() -> TestResult {
    let mut script = Script::opened(Redraw::OnChange)?;
    for start in [40, 100] {
        let frame = script.drawn_at(start, wants(ViewState::Changed, None)?)?;
        assert!(script.at(start + 50, shown(frame, ms(4))?).is_empty());
        script.present_at(start + 60, frame, Some(ms(10)))?;
        assert!(script.at(start + 60, display_ready()?).is_empty());
    }
    let next = script.compose_at(165, wants(ViewState::Changed, None)?)?;
    assert_eq!(next.presentation, ms(170));
    Ok(())
}

#[test]
fn a_frame_whose_cpu_clock_failed_keeps_the_render_cost_measured_before_it() -> TestResult {
    let mut script = Script::opened(Redraw::OnChange)?;
    for start in [70, 100] {
        let frame = script.drawn_at(start, wants(ViewState::Changed, None)?)?;
        assert!(script.at(start + 4, shown(frame, ms(23))?).is_empty());
        script.present_at(start + 10, frame, Some(ms(10)))?;
        assert!(script.at(start + 17, display_ready()?).is_empty());
    }
    let failed = script.drawn_at(117, wants(ViewState::Changed, None)?)?;
    let unread = SchedulerInput::Rendered {
        surface: script.window,
        frame: failed,
        outcome: FrameOutcome::Shown,
        cost: Err(negative_cpu_time()?),
    };
    assert!(script.at(120, unread).is_empty());
    script.present_at(140, failed, Some(ms(10)))?;
    assert!(script.at(141, display_ready()?).is_empty());
    let next = script.compose_at(141, wants(ViewState::Changed, None)?)?;
    assert_eq!(next.presentation, ms(170));
    Ok(())
}

#[test]
fn without_a_refresh_a_frame_targets_the_measured_presentation_delay() -> TestResult {
    let mut script = presented_after_16_ms()?;
    assert!(script.at(40, display_ready()?).is_empty());
    let second = script.compose_at(40, wants(ViewState::Changed, None)?)?;
    assert_eq!(second.presentation, ms(56));
    assert_eq!(second.refresh, None);
    Ok(())
}

#[test]
fn a_presentation_without_a_time_is_reported_on_arrival_and_sets_the_refresh() -> TestResult {
    let mut script = Script::opened(Redraw::OnChange)?;
    let first = script.drawn_at(0, wants(ViewState::Changed, None)?)?;
    assert!(script.at(2, shown(first, ms(2))?).is_empty());
    let report = script.report_at(30, presented(first, None, Some(ms(8)))?)?;
    assert_eq!(report.observed, ms(30));
    assert_eq!(report.presentation_time, None);
    assert!(script.at(31, display_ready()?).is_empty());
    let second = script.compose_at(31, wants(ViewState::Changed, None)?)?;
    assert_eq!(second.refresh, Some(ms(8)));
    Ok(())
}

#[test]
fn a_discarded_frame_is_reported_and_leaves_the_prediction_unchanged() -> TestResult {
    let mut script = presented_after_16_ms()?;
    assert!(script.at(20, display_ready()?).is_empty());
    let second = script.drawn_at(20, wants(ViewState::Changed, None)?)?;
    assert!(script.at(22, shown(second, ms(2))?).is_empty());
    let discarded = TimingEvent::Discarded {
        surface: script.window,
        frame: second,
    };
    let report = script.report_at(30, SchedulerInput::Timing(discarded))?;
    assert_eq!(report.stage, FrameStage::Discarded);
    assert_eq!(report.observed, ms(30));
    assert_eq!(report.timing.sequence, second.sequence);
    assert!(script.at(40, display_ready()?).is_empty());
    let third = script.compose_at(40, wants(ViewState::Changed, None)?)?;
    assert_eq!(third.presentation, ms(56));
    Ok(())
}

#[test]
fn a_stale_frame_draws_again_at_once() -> TestResult {
    let mut script = Script::opened(Redraw::OnChange)?;
    let first = script.drawn_at(0, wants(ViewState::Changed, None)?)?;
    let again = script.compose_at(1, rendered(first, FrameOutcome::Stale, ms(1))?)?;
    assert_eq!(again.sequence, first.sequence + 1);
    Ok(())
}

#[test]
fn a_stale_frame_of_the_scene_composes_again() -> TestResult {
    let mut script = Script::opened(Redraw::OnChange)?;
    assert!(script.at(0, published(Some(ms(0)))?).is_empty());
    let first = script.render_at(0, wants(ViewState::Unchanged, None)?)?;
    assert!(script.at(1, published(None)?).is_empty());
    let again = script.compose_at(2, rendered(first, FrameOutcome::Stale, ms(2))?)?;
    assert_eq!(again.sequence, first.sequence + 1);
    Ok(())
}

#[test]
fn a_report_about_another_frame_changes_nothing() -> TestResult {
    let mut script = Script::opened(Redraw::OnChange)?;
    let first = script.drawn_at(0, wants(ViewState::Changed, None)?)?;
    let other = FrameTime {
        sequence: first.sequence + 1,
        ..first
    };
    assert!(
        script
            .at(1, rendered(other, FrameOutcome::Stale, ms(1))?)
            .is_empty()
    );
    assert!(script.at(2, wants(ViewState::Changed, None)?).is_empty());
    Ok(())
}

#[test]
fn a_composed_frame_renders_once_its_scene_is_built() -> TestResult {
    let mut script = Script::opened(Redraw::OnChange)?;
    let first = script.compose_at(0, wants(ViewState::Changed, None)?)?;
    assert!(script.at(1, shown(first, ms(1))?).is_empty());
    assert!(script.at(1, built(first.sequence - 1)?).is_empty());
    let outside_compose = SchedulerInput::Built {
        surface: script.window,
        sequence: None,
    };
    assert!(script.at(1, outside_compose).is_empty());
    let drawn = script.render_at(2, built(first.sequence)?)?;
    assert_eq!(drawn.sequence, first.sequence);
    assert!(script.at(3, built(first.sequence)?).is_empty());
    Ok(())
}

#[test]
fn a_scene_built_after_its_frame_rendered_renders_with_the_next_frame() -> TestResult {
    let mut script = Script::opened(Redraw::OnChange)?;
    let first = script.drawn_at(0, wants(ViewState::Changed, None)?)?;
    assert!(script.at(1, built(first.sequence)?).is_empty());
    assert!(script.at(2, shown(first, ms(2))?).is_empty());
    assert!(script.at(16, display_ready()?).is_empty());
    let again = script.render_at(16, wants(ViewState::Unchanged, None)?)?;
    assert!(script.at(17, shown(again, ms(1))?).is_empty());
    assert!(script.at(32, display_ready()?).is_empty());
    assert!(script.at(32, wants(ViewState::Unchanged, None)?).is_empty());
    Ok(())
}

#[test]
fn a_moving_scene_renders_without_composing_the_view() -> TestResult {
    let mut script = Script::opened(Redraw::OnChange)?;
    assert!(script.at(0, published(Some(ms(50)))?).is_empty());
    assert!(script.at(0, wants(ViewState::Unchanged, None)?).is_empty());
    let frame = script.render_at(50, wants(ViewState::Unchanged, None)?)?;
    assert_eq!(frame.presentation, ms(50));
    Ok(())
}

#[test]
fn a_slot_only_view_update_schedules_slots_and_renders_once_built() -> TestResult {
    let mut script = Script::opened(Redraw::OnChange)?;
    let first = script.drawn_at(0, wants(ViewState::Changed, None)?)?;
    assert!(script.at(2, shown(first, ms(2))?).is_empty());
    assert!(script.at(16, display_ready()?).is_empty());
    let slots = script.frame_at(16, wants(ViewState::Slots, None)?, FrameKind::Slots)?;
    let drawn = script.render_at(17, built(slots.sequence)?)?;
    assert_eq!(drawn.sequence, slots.sequence);
    Ok(())
}

#[test]
fn the_outputs_set_the_refresh_of_a_frame() -> TestResult {
    let mut script = Script::opened(Redraw::OnChange)?;
    assert!(script.at(0, output_refresh(Some(ms(16)))?).is_empty());
    let first = script.compose_at(0, wants(ViewState::Changed, None)?)?;
    assert_eq!(first.refresh, Some(ms(16)));
    Ok(())
}

mod app_timed;
mod closed;
mod commits;
mod contents_lost;
mod display_timing;
mod empty_surface;
mod overlap;
mod pending;
mod rejected_scene;
mod spike_immunity;
mod unrendered;
mod wakes;
