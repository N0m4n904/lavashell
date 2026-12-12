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

    let after_spike = script.compose_at(5_141, display_ready_at(ms(5_140), Some(ms(5_162)))?)?;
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

    for start in [600, 620] {
        let frame = script.drawn_at(start, wants(ViewState::Changed, None)?)?;
        assert_eq!(frame.presentation, ms(start));
        assert!(script.at(start + 2, shown(frame, ms(2))?).is_empty());
        let report = script.report_at(start + 8, presented(frame, Some(ms(start + 8)), None)?)?;
        assert_eq!(report.stage, FrameStage::Presented);
        assert!(script.at(start + 20, display_ready()?).is_empty());
    }

    let corroborated = script.compose_at(640, wants(ViewState::Changed, None)?)?;
    assert_eq!(corroborated.presentation, ms(648));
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

    for start in [100, 120] {
        let frame = script.drawn_at(start, wants(ViewState::Changed, None)?)?;
        assert_eq!(frame.presentation, ms(start));
        assert!(script.at(start + 2, shown(frame, ms(2))?).is_empty());
        let report = script.report_at(start + 6, presented(frame, Some(ms(start + 6)), None)?)?;
        assert_eq!(report.stage, FrameStage::Presented);
        assert!(script.at(start + 20, display_ready()?).is_empty());
    }

    let corroborated = script.compose_at(140, wants(ViewState::Changed, None)?)?;
    assert_eq!(corroborated.presentation, ms(146));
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

    for start in [100, 120] {
        let frame = script.drawn_at(start, wants(ViewState::Changed, None)?)?;
        assert_eq!(frame.presentation, ms(start));
        assert_eq!(frame.refresh, None);
        assert!(script.at(start + 2, shown(frame, ms(2))?).is_empty());
        let report = script.report_at(start + 6, presented(frame, Some(ms(start + 6)), None)?)?;
        assert_eq!(report.stage, FrameStage::Presented);
        assert!(script.at(start + 20, display_ready()?).is_empty());
    }

    let corroborated = script.compose_at(140, wants(ViewState::Changed, None)?)?;
    assert_eq!(corroborated.presentation, ms(146));
    Ok(())
}

#[test]
fn a_single_cold_start_compile_and_delay_spike_followed_by_steady_frames_never_overshoots()
-> TestResult {
    let mut script = Script::opened(Redraw::OnChange)?;
    let refresh = Some(ms(11));
    assert!(script.at(0, output_refresh(refresh)?).is_empty());

    let first = script.drawn_at(0, wants(ViewState::Changed, None)?)?;
    assert!(script.at(1_744, shown(first, ms(1_744))?).is_empty());
    let first_report = script.report_at(2_036, presented(first, Some(ms(2_036)), refresh)?)?;
    assert_eq!(first_report.stage, FrameStage::Presented);
    assert!(
        script
            .at(2_037, display_ready_at(ms(2_036), Some(ms(2_058)))?)
            .is_empty()
    );

    let second = script.drawn_at(2_037, wants(ViewState::Changed, None)?)?;
    assert_eq!(second.presentation, ms(2_058));
    assert!(script.at(2_045, shown(second, ms(8))?).is_empty());
    let second_report = script.report_at(2_058, presented(second, Some(ms(2_058)), refresh)?)?;
    assert_eq!(second_report.stage, FrameStage::Presented);
    assert!(
        script
            .at(2_059, display_ready_at(ms(2_058), Some(ms(2_080)))?)
            .is_empty()
    );

    let third = script.drawn_at(2_059, wants(ViewState::Changed, None)?)?;
    assert_eq!(third.presentation, ms(2_080));
    assert_eq!(third.delta, ms(22));
    assert!(script.at(2_067, shown(third, ms(8))?).is_empty());
    let third_report = script.report_at(2_080, presented(third, Some(ms(2_080)), refresh)?)?;
    assert_eq!(third_report.stage, FrameStage::Presented);
    assert!(
        script
            .at(2_081, display_ready_at(ms(2_080), Some(ms(2_102)))?)
            .is_empty()
    );

    let fourth = script.compose_at(2_081, wants(ViewState::Changed, None)?)?;
    assert_eq!(fourth.presentation, ms(2_102));
    assert_eq!(fourth.delta, ms(22));
    Ok(())
}

#[test]
fn a_single_cold_start_compile_spike_is_ignored_before_corroboration_and_recovers_on_steady_frames()
-> TestResult {
    let mut script = Script::opened(Redraw::OnChange)?;
    let refresh = Some(ms(11));
    assert!(script.at(0, output_refresh(refresh)?).is_empty());

    let first = script.drawn_at(0, wants(ViewState::Changed, None)?)?;
    assert!(script.at(1_744, shown(first, ms(1_744))?).is_empty());
    let first_report = script.report_at(2_036, presented(first, Some(ms(2_036)), refresh)?)?;
    assert_eq!(first_report.stage, FrameStage::Presented);
    assert!(
        script
            .at(2_037, display_ready_at(ms(2_036), Some(ms(2_058)))?)
            .is_empty()
    );

    let second = script.drawn_at(2_037, wants(ViewState::Changed, None)?)?;
    assert_eq!(second.presentation, ms(2_058));
    assert!(
        script
            .at(2_038, wants(ViewState::Changed, None)?)
            .is_empty()
    );

    let third = script.compose_at(2_048, display_ready_at(ms(2_047), Some(ms(2_069)))?)?;
    assert_eq!(third.presentation, ms(2_069));
    assert_eq!(third.delta, ms(11));

    assert!(script.at(2_049, built(third.sequence)?).is_empty());
    let rendered_third = script.render_at(2_237, shown(second, ms(200))?)?;
    assert_eq!(rendered_third.sequence, third.sequence);
    let second_report = script.report_at(2_245, presented(second, Some(ms(2_245)), refresh)?)?;
    assert_eq!(second_report.stage, FrameStage::Presented);
    assert!(script.at(2_245, shown(third, ms(8))?).is_empty());
    let third_report = script.report_at(2_256, presented(third, Some(ms(2_256)), refresh)?)?;
    assert_eq!(third_report.stage, FrameStage::Presented);
    assert!(script.at(2_257, display_ready()?).is_empty());

    let fourth = script.drawn_at(2_257, wants(ViewState::Changed, None)?)?;
    assert_eq!(fourth.presentation, ms(2_465));
    assert!(script.at(2_265, shown(fourth, ms(8))?).is_empty());
    let fourth_report = script.report_at(2_267, presented(fourth, Some(ms(2_267)), refresh)?)?;
    assert_eq!(fourth_report.stage, FrameStage::Presented);
    assert!(script.at(2_466, display_ready()?).is_empty());

    let fifth = script.compose_at(2_466, wants(ViewState::Changed, None)?)?;
    assert_eq!(fifth.presentation, ms(2_487));
    assert_eq!(fifth.delta, ms(22));
    Ok(())
}

#[test]
fn a_cold_start_delay_spike_without_refresh_is_ignored_before_corroboration_and_recovers_on_steady_frames()
-> TestResult {
    let mut script = Script::opened(Redraw::OnChange)?;

    let first = script.drawn_at(0, wants(ViewState::Changed, None)?)?;
    assert!(script.at(1_744, shown(first, ms(1_744))?).is_empty());
    let first_report = script.report_at(2_036, presented(first, Some(ms(2_036)), None)?)?;
    assert_eq!(first_report.stage, FrameStage::Presented);
    assert!(script.at(2_037, display_ready()?).is_empty());

    let second = script.drawn_at(2_037, wants(ViewState::Changed, None)?)?;
    assert_eq!(second.presentation, ms(2_037));
    assert!(
        script
            .at(2_038, wants(ViewState::Changed, None)?)
            .is_empty()
    );

    let third = script.compose_at(2_048, display_ready()?)?;
    assert_eq!(third.presentation, ms(2_048));
    assert_eq!(third.delta, ms(11));

    assert!(script.at(2_049, built(third.sequence)?).is_empty());
    let rendered_third = script.render_at(2_237, shown(second, ms(200))?)?;
    assert_eq!(rendered_third.sequence, third.sequence);
    let second_report = script.report_at(2_245, presented(second, Some(ms(2_245)), None)?)?;
    assert_eq!(second_report.stage, FrameStage::Presented);
    assert!(script.at(2_245, shown(third, ms(8))?).is_empty());
    let third_report = script.report_at(2_256, presented(third, Some(ms(2_256)), None)?)?;
    assert_eq!(third_report.stage, FrameStage::Presented);
    assert!(script.at(2_257, display_ready()?).is_empty());

    let fourth = script.drawn_at(2_257, wants(ViewState::Changed, None)?)?;
    assert_eq!(fourth.presentation, ms(2_465));
    assert!(script.at(2_265, shown(fourth, ms(8))?).is_empty());
    let fourth_report = script.report_at(2_271, presented(fourth, Some(ms(2_271)), None)?)?;
    assert_eq!(fourth_report.stage, FrameStage::Presented);
    assert!(script.at(2_466, display_ready()?).is_empty());

    let fifth = script.drawn_at(2_466, wants(ViewState::Changed, None)?)?;
    assert_eq!(fifth.presentation, ms(2_674));
    assert!(script.at(2_474, shown(fifth, ms(8))?).is_empty());
    let fifth_report = script.report_at(2_480, presented(fifth, Some(ms(2_480)), None)?)?;
    assert_eq!(fifth_report.stage, FrameStage::Presented);
    assert!(script.at(2_680, display_ready()?).is_empty());

    let sixth = script.compose_at(2_680, wants(ViewState::Changed, None)?)?;
    assert_eq!(sixth.presentation, ms(2_694));
    Ok(())
}
