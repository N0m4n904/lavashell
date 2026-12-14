// SPDX-License-Identifier: GPL-3.0-only
use super::*;

fn rejected(frame: FrameTime) -> Result<SchedulerInput, IdsExhausted> {
    rendered(frame, FrameOutcome::RejectedScene, ms(1))
}

#[test]
fn a_rejected_scene_during_a_scene_animation_keeps_scheduling_the_next_animation_tick() -> TestResult
{
    let mut script = Script::opened(Redraw::OnChange)?;
    let first = script.drawn_at(0, wants(ViewState::Changed, None)?)?;
    assert!(script.at(1, published(Some(ms(16)))?).is_empty());
    assert!(script.at(1, rejected(first)?).is_empty());
    assert_eq!(script.next_wake_at(1), Some(ms(16)));
    let next = script.render_at(16, wants(ViewState::Unchanged, None)?)?;
    assert_eq!(next.sequence, first.sequence + 1);
    Ok(())
}

#[test]
fn a_rejected_static_scene_does_not_spin_and_still_commits_state_changes() -> TestResult {
    let mut script = Script::opened(Redraw::OnChange)?;
    let composed = script.compose_at(0, wants(ViewState::Changed, None)?)?;
    assert!(
        script
            .at(0, SchedulerInput::StateChanged(script.window))
            .is_empty()
    );
    let drawn = script.render_at(1, built(composed.sequence)?)?;
    assert!(starts_commit(&script.at(2, rejected(drawn)?), window()?));
    assert_eq!(script.next_wake_at(2), None);
    assert!(script.at(16, wants(ViewState::Unchanged, None)?).is_empty());
    let again = script.compose_at(20, wants(ViewState::Changed, None)?)?;
    assert_eq!(again.sequence, drawn.sequence + 1);
    Ok(())
}
