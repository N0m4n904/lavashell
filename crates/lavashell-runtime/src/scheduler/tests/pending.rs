// SPDX-License-Identifier: GPL-3.0-only
use super::*;

fn pending(frame: FrameTime) -> Result<SchedulerInput, IdsExhausted> {
    rendered(frame, FrameOutcome::Pending, ms(1))
}

fn drawn_on_a_10_ms_refresh(redraw: Redraw) -> TestResult<(Script, FrameTime)> {
    let mut script = Script::opened(redraw)?;
    assert!(script.at(0, output_refresh(Some(ms(10)))?).is_empty());
    let first = script.drawn_at(0, wants(ViewState::Changed, None)?)?;
    assert!(script.at(0, wants(ViewState::Unchanged, None)?).is_empty());
    Ok((script, first))
}

#[test]
fn a_pending_frame_draws_its_scene_again_one_refresh_after_it_started_without_a_display_ready()
-> TestResult {
    let (mut script, first) = drawn_on_a_10_ms_refresh(Redraw::OnChange)?;
    assert!(script.at(3, pending(first)?).is_empty());
    assert_eq!(script.next_wake_at(3), Some(ms(10)));
    assert!(script.at(6, wants(ViewState::Unchanged, None)?).is_empty());
    let again = script.render_at(10, wants(ViewState::Unchanged, None)?)?;
    assert_eq!(again.sequence, first.sequence + 1);
    assert!(script.at(11, shown(again, ms(1))?).is_empty());
    assert_eq!(script.next_wake_at(11), None);
    assert!(script.at(20, wants(ViewState::Unchanged, None)?).is_empty());
    Ok(())
}

#[test]
fn a_view_changed_while_a_frame_is_pending_composes_at_the_next_refresh() -> TestResult {
    let (mut script, first) = drawn_on_a_10_ms_refresh(Redraw::OnChange)?;
    assert!(script.at(3, pending(first)?).is_empty());
    assert!(script.at(5, wants(ViewState::Changed, None)?).is_empty());
    let again = script.compose_at(10, wants(ViewState::Changed, None)?)?;
    assert_eq!(again.sequence, first.sequence + 1);
    Ok(())
}

#[test]
fn consecutive_pending_frames_retry_once_a_refresh_and_stop_once_one_is_shown() -> TestResult {
    let (mut script, first) = drawn_on_a_10_ms_refresh(Redraw::Continuous)?;
    assert!(script.at(1, pending(first)?).is_empty());
    assert!(script.at(4, wants(ViewState::Unchanged, None)?).is_empty());
    let second = script.drawn_at(10, wants(ViewState::Unchanged, None)?)?;
    assert!(script.at(12, pending(second)?).is_empty());
    assert!(script.at(15, wants(ViewState::Unchanged, None)?).is_empty());
    let third = script.drawn_at(20, wants(ViewState::Unchanged, None)?)?;
    assert!(script.at(21, shown(third, ms(1))?).is_empty());
    assert!(script.at(25, wants(ViewState::Unchanged, None)?).is_empty());
    assert_eq!(script.wakes, [Some(ms(10)), None, Some(ms(20)), None]);
    Ok(())
}

#[test]
fn a_pending_frame_that_needed_longer_than_a_refresh_draws_again_at_once() -> TestResult {
    let (mut script, first) = drawn_on_a_10_ms_refresh(Redraw::OnChange)?;
    assert!(script.at(12, pending(first)?).is_empty());
    let again = script.render_at(12, wants(ViewState::Unchanged, None)?)?;
    assert_eq!(again.sequence, first.sequence + 1);
    Ok(())
}

#[test]
fn without_a_refresh_a_pending_frame_draws_again_after_a_bounded_wait() -> TestResult {
    let mut script = Script::opened(Redraw::OnChange)?;
    let first = script.drawn_at(0, wants(ViewState::Changed, None)?)?;
    assert!(script.at(0, wants(ViewState::Unchanged, None)?).is_empty());
    assert!(script.at(1, pending(first)?).is_empty());
    assert_eq!(script.next_wake_at(1), Some(ms(16)));
    assert!(script.at(8, wants(ViewState::Unchanged, None)?).is_empty());
    let again = script.render_at(16, wants(ViewState::Unchanged, None)?)?;
    assert_eq!(again.sequence, first.sequence + 1);
    assert!(script.at(17, shown(again, ms(1))?).is_empty());
    assert_eq!(script.next_wake_at(17), None);
    assert!(script.at(40, wants(ViewState::Unchanged, None)?).is_empty());
    Ok(())
}

#[test]
fn without_a_refresh_a_pending_continuous_frame_draws_again_at_its_presentation() -> TestResult {
    let mut script = Script::opened(Redraw::Continuous)?;
    let first = script.drawn_at(0, wants(ViewState::Unchanged, None)?)?;
    assert!(script.at(1, shown(first, ms(1))?).is_empty());
    let first_report = script.report_at(4, presented(first, Some(ms(4)), None)?)?;
    assert_eq!(first_report.stage, FrameStage::Presented);
    assert!(script.at(5, wants(ViewState::Unchanged, None)?).is_empty());
    let second = script.drawn_at(5, display_ready()?)?;
    assert!(script.at(6, shown(second, ms(1))?).is_empty());
    let second_report = script.report_at(9, presented(second, Some(ms(9)), None)?)?;
    assert_eq!(second_report.stage, FrameStage::Presented);
    assert!(script.at(10, wants(ViewState::Unchanged, None)?).is_empty());
    let third = script.drawn_at(10, display_ready()?)?;
    assert_eq!(third.presentation, ms(14));
    assert!(script.at(11, pending(third)?).is_empty());
    assert_eq!(script.next_wake_at(11), Some(ms(14)));
    assert!(script.at(12, wants(ViewState::Unchanged, None)?).is_empty());
    let fourth = script.drawn_at(14, wants(ViewState::Unchanged, None)?)?;
    assert_eq!(fourth.sequence, third.sequence + 1);
    Ok(())
}

#[test]
fn a_pending_frame_draws_again_only_once_its_state_starts_committing() -> TestResult {
    let (mut script, first) = drawn_on_a_10_ms_refresh(Redraw::OnChange)?;
    assert!(
        script
            .at(1, SchedulerInput::StateChanged(script.window))
            .is_empty()
    );
    assert!(starts_commit(&script.at(1, pending(first)?), window()?));
    let second = script.render_at(10, wants(ViewState::Unchanged, None)?)?;
    assert!(
        script
            .at(10, SchedulerInput::StateChanged(script.window))
            .is_empty()
    );
    assert!(script.at(11, pending(second)?).is_empty());
    assert!(script.at(20, wants(ViewState::Unchanged, None)?).is_empty());
    assert!(starts_commit(
        &script.at(21, SchedulerInput::Committed(script.window)),
        window()?
    ));
    let third = script.render_at(22, wants(ViewState::Unchanged, None)?)?;
    assert_eq!(third.sequence, second.sequence + 1);
    Ok(())
}

#[test]
fn a_pending_frame_without_a_state_change_starts_no_commit() -> TestResult {
    let (mut script, first) = drawn_on_a_10_ms_refresh(Redraw::OnChange)?;
    assert!(script.at(3, pending(first)?).is_empty());
    assert!(
        script
            .at(4, SchedulerInput::Committed(script.window))
            .is_empty()
    );
    let again = script.render_at(10, wants(ViewState::Unchanged, None)?)?;
    assert_eq!(again.sequence, first.sequence + 1);
    Ok(())
}

#[test]
fn a_pending_frame_keeps_the_state_change_it_carried_for_a_commit() -> TestResult {
    let mut script = Script::opened(Redraw::OnChange)?;
    assert!(script.at(0, output_refresh(Some(ms(10)))?).is_empty());
    let composed = script.compose_at(0, wants(ViewState::Changed, None)?)?;
    assert!(
        script
            .at(0, SchedulerInput::StateChanged(script.window))
            .is_empty()
    );
    let drawn = script.render_at(1, built(composed.sequence)?)?;
    assert!(starts_commit(&script.at(3, pending(drawn)?), window()?));
    let again = script.render_at(10, wants(ViewState::Unchanged, None)?)?;
    assert_eq!(again.sequence, drawn.sequence + 1);
    Ok(())
}
