// SPDX-License-Identifier: GPL-3.0-only
use super::*;

struct RecordedFrame {
    start: u64,
    cpu: u64,
    presented_at: u64,
}

fn record_frame(
    script: &mut Script,
    spec: &RecordedFrame,
    refresh: Option<Duration>,
) -> TestResult {
    let shown_at = spec.start + spec.cpu;
    assert!(spec.presented_at >= shown_at);
    let frame = script.drawn_at(spec.start, wants(ViewState::Changed, None)?)?;
    assert!(script.at(shown_at, shown(frame, ms(spec.cpu))?).is_empty());
    let report = script.report_at(
        spec.presented_at,
        presented(frame, Some(ms(spec.presented_at)), refresh)?,
    )?;
    assert_eq!(report.stage, FrameStage::Presented);
    Ok(())
}

#[test]
fn a_single_render_cost_spike_does_not_overshoot_presentation_or_freeze_deltas() -> TestResult {
    let mut script = Script::opened(Redraw::OnChange)?;
    let refresh = Some(ms(10));
    for index in 0..3 {
        let base = 100 + index * 10;
        record_frame(
            &mut script,
            &RecordedFrame {
                start: base + 1,
                cpu: 8,
                presented_at: base + 10,
            },
            refresh,
        )?;
        assert!(script.at(base + 11, display_ready()?).is_empty());
    }
    record_frame(
        &mut script,
        &RecordedFrame {
            start: 131,
            cpu: 5_000,
            presented_at: 5_140,
        },
        refresh,
    )?;
    assert!(script.at(5_141, display_ready()?).is_empty());

    let after_spike = script.drawn_at(5_141, wants(ViewState::Changed, None)?)?;
    assert_eq!(after_spike.presentation, ms(5_150));
    assert_eq!(after_spike.delta, ms(5_010));

    assert!(
        script
            .at(5_142, wants(ViewState::Changed, None)?)
            .is_empty()
    );
    let overlapped = script.compose_at(5_142, display_ready()?)?;
    assert_eq!(overlapped.presentation, ms(5_160));
    assert_eq!(overlapped.delta, ms(10));

    assert!(script.at(5_143, built(overlapped.sequence)?).is_empty());
    let rendered_overlapped = script.render_at(5_149, shown(after_spike, ms(8))?)?;
    assert_eq!(rendered_overlapped.sequence, overlapped.sequence);
    let after_spike_report =
        script.report_at(5_150, presented(after_spike, Some(ms(5_150)), refresh)?)?;
    assert_eq!(after_spike_report.stage, FrameStage::Presented);
    assert!(script.at(5_157, shown(overlapped, ms(8))?).is_empty());
    let overlapped_report =
        script.report_at(5_160, presented(overlapped, Some(ms(5_160)), refresh)?)?;
    assert_eq!(overlapped_report.stage, FrameStage::Presented);
    assert!(script.at(5_161, display_ready()?).is_empty());

    record_frame(
        &mut script,
        &RecordedFrame {
            start: 5_161,
            cpu: 200,
            presented_at: 5_370,
        },
        refresh,
    )?;
    assert!(script.at(5_371, display_ready()?).is_empty());

    let after_smaller_spike = script.drawn_at(5_371, wants(ViewState::Changed, None)?)?;
    assert_eq!(after_smaller_spike.presentation, ms(5_380));
    assert_eq!(after_smaller_spike.delta, ms(210));
    assert!(
        script
            .at(5_379, shown(after_smaller_spike, ms(8))?)
            .is_empty()
    );
    let next_report = script.report_at(
        5_380,
        presented(after_smaller_spike, Some(ms(5_380)), refresh)?,
    )?;
    assert_eq!(next_report.stage, FrameStage::Presented);
    assert!(script.at(5_381, display_ready()?).is_empty());

    let steady_again = script.compose_at(5_381, wants(ViewState::Changed, None)?)?;
    assert_eq!(steady_again.presentation, ms(5_390));
    assert_eq!(steady_again.delta, ms(10));
    Ok(())
}

#[test]
fn a_sustained_render_cost_increase_updates_the_estimate_within_two_frames() -> TestResult {
    let mut script = Script::opened(Redraw::OnChange)?;
    let refresh = Some(ms(10));
    for index in 0..3 {
        let base = 100 + index * 10;
        record_frame(
            &mut script,
            &RecordedFrame {
                start: base + 1,
                cpu: 3,
                presented_at: base + 10,
            },
            refresh,
        )?;
        assert!(script.at(base + 11, display_ready()?).is_empty());
    }
    record_frame(
        &mut script,
        &RecordedFrame {
            start: 131,
            cpu: 12,
            presented_at: 150,
        },
        refresh,
    )?;
    assert!(script.at(151, display_ready()?).is_empty());

    let after_one_slow = script.drawn_at(151, wants(ViewState::Changed, None)?)?;
    assert_eq!(after_one_slow.presentation, ms(160));
    assert!(script.at(163, shown(after_one_slow, ms(12))?).is_empty());
    let second_slow_report =
        script.report_at(170, presented(after_one_slow, Some(ms(170)), refresh)?)?;
    assert_eq!(second_slow_report.stage, FrameStage::Presented);
    assert!(script.at(171, display_ready()?).is_empty());

    let adapted = script.compose_at(171, wants(ViewState::Changed, None)?)?;
    assert_eq!(adapted.presentation, ms(190));
    assert_eq!(adapted.delta, ms(30));
    Ok(())
}

#[test]
fn a_cold_start_render_cost_spike_recovers_on_the_second_frame() -> TestResult {
    let mut script = Script::opened(Redraw::OnChange)?;
    let first = script.drawn_at(0, wants(ViewState::Changed, None)?)?;
    assert!(script.at(250, shown(first, ms(250))?).is_empty());
    assert!(script.at(251, display_ready()?).is_empty());

    let second = script.drawn_at(251, wants(ViewState::Changed, None)?)?;
    assert_eq!(second.presentation, ms(251));
    assert!(script.at(259, shown(second, ms(8))?).is_empty());
    let report = script.report_at(260, presented(second, Some(ms(260)), Some(ms(10)))?)?;
    assert_eq!(report.stage, FrameStage::Presented);
    assert!(script.at(261, display_ready()?).is_empty());

    let third = script.compose_at(261, wants(ViewState::Changed, None)?)?;
    assert_eq!(third.presentation, ms(270));
    assert_eq!(third.delta, ms(19));
    Ok(())
}

#[test]
fn display_frame_timing_after_a_render_cpu_spike_keeps_the_median_render_cost() -> TestResult {
    let mut script = Script::opened(Redraw::OnChange)?;
    let refresh = Some(ms(10));
    assert!(script.at(0, output_refresh(refresh)?).is_empty());
    for index in 0..3 {
        let base = 100 + index * 10;
        record_frame(
            &mut script,
            &RecordedFrame {
                start: base + 1,
                cpu: 3,
                presented_at: base + 10,
            },
            refresh,
        )?;
        assert!(script.at(base + 11, display_ready()?).is_empty());
    }
    record_frame(
        &mut script,
        &RecordedFrame {
            start: 131,
            cpu: 5_000,
            presented_at: 5_140,
        },
        refresh,
    )?;
    assert!(
        script
            .at(5_141, wants(ViewState::Changed, None)?)
            .is_empty()
    );

    let after_spike = script.compose_at(
        5_141,
        SchedulerInput::Timing(TimingEvent::DisplayReadyAt {
            surface: window()?,
            timing: lavashell_platform::DisplayFrameTiming {
                frame_time: ms(5_140),
                expected_presentation: Some(ms(5_162)),
            },
        }),
    )?;
    assert_eq!(after_spike.presentation, ms(5_160));
    assert_eq!(after_spike.delta, ms(5_020));
    Ok(())
}

#[test]
fn presentation_delay_ignores_outliers_and_resets_on_untimed_presentation() -> TestResult {
    let mut script = Script::opened(Redraw::OnChange)?;
    for index in 0..3 {
        let start = index * 20;
        record_frame(
            &mut script,
            &RecordedFrame {
                start,
                cpu: 2,
                presented_at: start + 16,
            },
            None,
        )?;
        assert!(script.at(start + 20, display_ready()?).is_empty());
    }
    record_frame(
        &mut script,
        &RecordedFrame {
            start: 60,
            cpu: 2,
            presented_at: 560,
        },
        None,
    )?;
    assert!(script.at(570, display_ready()?).is_empty());

    let after_spike = script.drawn_at(570, wants(ViewState::Changed, None)?)?;
    assert_eq!(after_spike.presentation, ms(586));
    assert!(script.at(572, shown(after_spike, ms(2))?).is_empty());
    let untimed = script.report_at(590, presented(after_spike, None, None)?)?;
    assert_eq!(untimed.presentation_time, None);
    assert!(script.at(600, display_ready()?).is_empty());

    let first_after_untimed = script.drawn_at(600, wants(ViewState::Changed, None)?)?;
    assert_eq!(first_after_untimed.presentation, ms(600));
    assert!(
        script
            .at(602, shown(first_after_untimed, ms(2))?)
            .is_empty()
    );
    let refreshed_report =
        script.report_at(608, presented(first_after_untimed, Some(ms(608)), None)?)?;
    assert_eq!(refreshed_report.stage, FrameStage::Presented);
    assert!(script.at(620, display_ready()?).is_empty());

    let second_after_untimed = script.compose_at(620, wants(ViewState::Changed, None)?)?;
    assert_eq!(second_after_untimed.presentation, ms(628));
    Ok(())
}

#[test]
fn presentation_delay_resets_when_a_window_is_lost() -> TestResult {
    let mut script = Script::opened(Redraw::OnChange)?;
    for index in 0..3 {
        let start = index * 20;
        record_frame(
            &mut script,
            &RecordedFrame {
                start,
                cpu: 2,
                presented_at: start + 16,
            },
            None,
        )?;
        assert!(script.at(start + 20, display_ready()?).is_empty());
    }
    assert!(
        script
            .at(60, SchedulerInput::WindowLost(script.window))
            .is_empty()
    );

    let first_after_loss = script.drawn_at(100, wants(ViewState::Changed, None)?)?;
    assert_eq!(first_after_loss.presentation, ms(100));
    assert!(script.at(102, shown(first_after_loss, ms(2))?).is_empty());
    let report = script.report_at(106, presented(first_after_loss, Some(ms(106)), None)?)?;
    assert_eq!(report.stage, FrameStage::Presented);
    assert!(script.at(120, display_ready()?).is_empty());

    let second_after_loss = script.compose_at(120, wants(ViewState::Changed, None)?)?;
    assert_eq!(second_after_loss.presentation, ms(126));
    Ok(())
}

#[test]
fn presentation_delay_resets_when_output_refresh_changes() -> TestResult {
    let mut script = Script::opened(Redraw::OnChange)?;
    let refresh = Some(ms(10));
    for index in 0..3 {
        let start = index * 20;
        record_frame(
            &mut script,
            &RecordedFrame {
                start,
                cpu: 2,
                presented_at: start + 16,
            },
            refresh,
        )?;
        assert!(script.at(start + 20, display_ready()?).is_empty());
    }
    assert!(script.at(60, output_refresh(None)?).is_empty());

    let first_after_change = script.drawn_at(100, wants(ViewState::Changed, None)?)?;
    assert_eq!(first_after_change.presentation, ms(100));
    assert_eq!(first_after_change.refresh, None);
    assert!(script.at(102, shown(first_after_change, ms(2))?).is_empty());
    let report = script.report_at(106, presented(first_after_change, Some(ms(106)), None)?)?;
    assert_eq!(report.stage, FrameStage::Presented);
    assert!(script.at(120, display_ready()?).is_empty());

    let second_after_change = script.compose_at(120, wants(ViewState::Changed, None)?)?;
    assert_eq!(second_after_change.presentation, ms(126));
    Ok(())
}
