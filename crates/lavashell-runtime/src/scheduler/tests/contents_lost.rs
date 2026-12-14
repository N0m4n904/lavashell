// SPDX-License-Identifier: GPL-3.0-only
use super::*;
use lavashell_core::frame::FrameDueTimes;

#[test]
fn losing_surface_contents_redraws_an_idle_surface_at_once() -> TestResult {
    let mut script = Script::opened(Redraw::OnChange)?;
    let first = script.drawn_at(0, wants(ViewState::Changed, None)?)?;
    assert!(script.at(2, shown(first, ms(2))?).is_empty());
    assert!(script.at(16, display_ready()?).is_empty());
    assert!(script.at(16, wants(ViewState::Unchanged, None)?).is_empty());
    let redrawn = script.render_at(20, SchedulerInput::ContentsLost(script.window))?;
    assert_eq!(redrawn.sequence, first.sequence + 1);
    Ok(())
}

#[test]
fn losing_surface_contents_wakes_an_idle_app_timed_surface() -> TestResult {
    let mut script = Script::opened(Redraw::OnChange)?;
    let due_times = FrameDueTimes::new(ms(16), ms(16))?;
    let timer = TimingEvent::TimedBy {
        surface: script.window,
        timer: FrameTimer::App(due_times),
    };
    assert!(script.at(0, SchedulerInput::Timing(timer)).is_empty());
    assert!(script.at(16, wants(ViewState::Changed, None)?).is_empty());
    let first = script.drawn_at(16, display_ready()?)?;
    assert!(script.at(18, shown(first, ms(2))?).is_empty());
    assert!(script.at(32, display_ready()?).is_empty());
    assert!(script.at(32, wants(ViewState::Unchanged, None)?).is_empty());
    assert_eq!(script.demands.last().copied(), Some(FrameDemand::Idle));
    assert!(
        script
            .at(36, SchedulerInput::ContentsLost(script.window))
            .is_empty()
    );
    assert_eq!(script.demands.last().copied(), Some(FrameDemand::Wanted));
    let redrawn = script.render_at(48, display_ready()?)?;
    assert_eq!(redrawn.sequence, first.sequence + 1);
    Ok(())
}
