// SPDX-License-Identifier: GPL-3.0-only
use super::*;

fn us(micros: u64) -> Duration {
    Duration::from_micros(micros)
}

#[test]
fn a_display_ready_during_the_render_overlaps_next_compose_and_renders_once_shown() -> TestResult {
    let mut script = Script::opened(Redraw::OnChange)?;
    let first = script.drawn_at(0, wants(ViewState::Changed, None)?)?;
    assert!(script.at(1, wants(ViewState::Changed, None)?).is_empty());
    let second = script.compose_at(2, display_ready()?)?;
    assert_eq!(second.sequence, first.sequence + 1);
    assert!(script.at(2, built(second.sequence)?).is_empty());
    let rendered_second = script.render_at(3, shown(first, ms(1))?)?;
    assert_eq!(rendered_second.sequence, second.sequence);
    Ok(())
}

#[test]
fn an_overlapping_compose_finishing_after_shown_renders_when_built() -> TestResult {
    let mut script = Script::opened(Redraw::OnChange)?;
    let first = script.drawn_at(0, wants(ViewState::Changed, None)?)?;
    assert!(script.at(1, wants(ViewState::Changed, None)?).is_empty());
    let second = script.compose_at(2, display_ready()?)?;
    assert_eq!(second.sequence, first.sequence + 1);
    assert!(script.at(3, shown(first, ms(1))?).is_empty());
    let rendered_second = script.render_at(4, built(second.sequence)?)?;
    assert_eq!(rendered_second.sequence, second.sequence);
    Ok(())
}

#[test]
fn a_display_ready_during_the_render_waits_for_shown_when_only_render_is_needed() -> TestResult {
    let mut script = Script::opened(Redraw::OnChange)?;
    let first = script.drawn_at(0, wants(ViewState::Changed, None)?)?;
    assert!(script.at(1, published(Some(ms(1)))?).is_empty());
    assert!(script.at(1, wants(ViewState::Unchanged, None)?).is_empty());
    assert!(script.at(2, display_ready()?).is_empty());
    let second = script.render_at(3, shown(first, ms(1))?)?;
    assert_eq!(second.sequence, first.sequence + 1);
    Ok(())
}

#[test]
fn an_overlapped_compose_predicts_presentation_after_active_draw_finishes() -> TestResult {
    let refresh = us(11_100);
    let render_cost = us(20_000);
    let mut script = Script::opened(Redraw::OnChange)?;
    let mut handle = |at: Duration, input: SchedulerInput| {
        let mut out = Vec::new();
        script.scheduler.handle(at, input, &mut out);
        out.retain(|output| {
            !matches!(
                output,
                SchedulerOutput::WakeAt(_) | SchedulerOutput::FrameDemand { .. }
            )
        });
        out
    };
    for start in [0, 22_200] {
        let warmup = match handle(us(start), wants(ViewState::Changed, None)?).as_slice() {
            [
                SchedulerOutput::Frame {
                    kind: FrameKind::Compose,
                    time,
                    ..
                },
            ] => *time,
            _ => return Err(MissingOutput.into()),
        };
        let warmup = match handle(us(start), built(warmup.sequence)?).as_slice() {
            [
                SchedulerOutput::Frame {
                    kind: FrameKind::Render,
                    time,
                    ..
                },
            ] => *time,
            _ => return Err(MissingOutput.into()),
        };
        assert!(handle(us(start + 20_000), shown(warmup, render_cost)?).is_empty());
        assert_eq!(
            handle(
                us(start + 22_200),
                presented(warmup, Some(us(start + 22_200)), Some(refresh))?
            )
            .len(),
            1
        );
        assert!(handle(us(start + 22_200), display_ready()?).is_empty());
    }

    let active = match handle(us(44_400), wants(ViewState::Changed, None)?).as_slice() {
        [
            SchedulerOutput::Frame {
                kind: FrameKind::Compose,
                time,
                ..
            },
        ] => *time,
        _ => return Err(MissingOutput.into()),
    };
    let active = match handle(us(44_400), built(active.sequence)?).as_slice() {
        [
            SchedulerOutput::Frame {
                kind: FrameKind::Render,
                time,
                ..
            },
        ] => *time,
        _ => return Err(MissingOutput.into()),
    };
    assert_eq!(active.presentation, us(66_600));
    assert!(handle(us(44_500), wants(ViewState::Changed, None)?).is_empty());

    let overlapped = match handle(us(55_500), display_ready()?).as_slice() {
        [
            SchedulerOutput::Frame {
                kind: FrameKind::Compose,
                time,
                ..
            },
        ] => *time,
        _ => return Err(MissingOutput.into()),
    };
    assert_eq!(overlapped.now, us(55_500));
    assert_eq!(overlapped.presentation, us(88_800));
    Ok(())
}

#[test]
fn an_overlapped_compose_does_not_double_count_display_lead() -> TestResult {
    let mut script = Script::opened(Redraw::OnChange)?;
    let refresh = Some(ms(10));
    assert!(script.at(0, output_refresh(refresh)?).is_empty());
    for base in [90, 100] {
        let warmup = script.drawn_at(base + 1, wants(ViewState::Changed, None)?)?;
        assert!(script.at(base + 5, shown(warmup, ms(4))?).is_empty());
        let report =
            script.report_at(base + 10, presented(warmup, Some(ms(base + 10)), refresh)?)?;
        assert_eq!(report.stage, FrameStage::Presented);
        assert!(script.at(base + 10, display_ready()?).is_empty());
    }
    assert!(
        script
            .at(110, display_ready_at(ms(110), Some(ms(140)))?)
            .is_empty()
    );
    let active = script.drawn_at(118, wants(ViewState::Changed, None)?)?;
    assert_eq!(active.presentation, ms(140));
    assert!(script.at(119, wants(ViewState::Changed, None)?).is_empty());
    let overlapped = script.compose_at(120, display_ready_at(ms(120), Some(ms(150)))?)?;
    assert_eq!(overlapped.now, ms(120));
    assert_eq!(overlapped.presentation, ms(150));
    Ok(())
}

#[test]
fn stale_outcome_while_overlapped_frame_is_ready_discards_it_and_recomposes() -> TestResult {
    let mut script = Script::opened(Redraw::OnChange)?;
    let first = script.drawn_at(0, wants(ViewState::Changed, None)?)?;
    assert!(script.at(1, wants(ViewState::Changed, None)?).is_empty());
    let second = script.compose_at(2, display_ready()?)?;
    assert!(script.at(2, built(second.sequence)?).is_empty());
    let retried = script.compose_at(3, rendered(first, FrameOutcome::Stale, ms(1))?)?;
    assert_eq!(retried.sequence, second.sequence + 1);
    let rendered_retry = script.render_at(4, built(retried.sequence)?)?;
    assert_eq!(rendered_retry.sequence, retried.sequence);
    Ok(())
}

#[test]
fn pending_outcome_while_overlapped_frame_is_ready_retries_on_next_refresh() -> TestResult {
    let mut script = Script::opened(Redraw::OnChange)?;
    assert!(script.at(0, output_refresh(Some(ms(10)))?).is_empty());
    let first = script.drawn_at(0, wants(ViewState::Changed, None)?)?;
    assert!(script.at(1, wants(ViewState::Changed, None)?).is_empty());
    let second = script.compose_at(2, display_ready()?)?;
    assert!(script.at(2, built(second.sequence)?).is_empty());
    assert!(
        script
            .at(3, rendered(first, FrameOutcome::Pending, ms(1))?)
            .is_empty()
    );
    assert!(script.at(9, wants(ViewState::Unchanged, None)?).is_empty());
    let retry = script.render_at(10, wants(ViewState::Unchanged, None)?)?;
    assert_eq!(retry.sequence, second.sequence + 1);
    Ok(())
}

#[test]
fn empty_surface_and_window_loss_while_overlapped_frame_is_ready_recover_cleanly() -> TestResult {
    let mut script = Script::opened(Redraw::OnChange)?;
    let first = script.drawn_at(0, wants(ViewState::Changed, None)?)?;
    assert!(script.at(1, wants(ViewState::Changed, None)?).is_empty());
    let second = script.compose_at(2, display_ready()?)?;
    assert!(script.at(2, built(second.sequence)?).is_empty());
    assert!(
        script
            .at(3, rendered(first, FrameOutcome::EmptySurface, ms(1))?)
            .is_empty()
    );
    assert!(script.at(4, wants(ViewState::Unchanged, None)?).is_empty());
    let third = script.compose_at(5, wants(ViewState::Changed, None)?)?;
    assert_eq!(third.sequence, second.sequence + 1);

    let drawn_third = script.render_at(6, built(third.sequence)?)?;
    assert!(script.at(7, wants(ViewState::Changed, None)?).is_empty());
    let fourth = script.compose_at(8, display_ready()?)?;
    assert!(script.at(8, built(fourth.sequence)?).is_empty());
    assert!(
        script
            .at(9, SchedulerInput::WindowLost(script.window))
            .is_empty()
    );
    assert!(script.at(10, shown(drawn_third, ms(1))?).is_empty());
    let fifth = script.render_at(11, wants(ViewState::Unchanged, None)?)?;
    assert_eq!(fifth.sequence, fourth.sequence + 1);
    Ok(())
}

#[test]
fn dirty_change_while_overlapped_frame_is_ready_renders_ready_and_keeps_dirty() -> TestResult {
    let mut script = Script::opened(Redraw::OnChange)?;
    let first = script.drawn_at(0, wants(ViewState::Changed, None)?)?;
    assert!(script.at(1, wants(ViewState::Changed, None)?).is_empty());
    let second = script.compose_at(2, display_ready()?)?;
    assert!(script.at(2, built(second.sequence)?).is_empty());
    assert!(script.at(3, wants(ViewState::Changed, None)?).is_empty());
    let rendered_second = script.render_at(4, shown(first, ms(1))?)?;
    assert_eq!(rendered_second.sequence, second.sequence);
    let third = script.compose_at(5, display_ready()?)?;
    assert_eq!(third.sequence, second.sequence + 1);
    Ok(())
}
