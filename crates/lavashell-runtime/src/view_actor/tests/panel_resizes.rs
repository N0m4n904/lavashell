// SPDX-License-Identifier: GPL-3.0-only
mod status_panel;

use super::*;
use lavashell_core::units::FiniteDp;
use lavashell_platform::CommitOutcome;
use status_panel::{
    CompositorOrder, FrameFate, StatusPanel, bar, bar_layout, grown, pill, pill_layout, requested,
};

#[test]
fn a_panel_leaving_a_filled_axis_draws_no_frame_until_the_compositor_applies_the_requested_layout()
-> TestResult {
    let mut panel = StatusPanel::open()?;
    panel.shown_in_the_bar()?;
    panel.show(pill_layout(), pill());
    assert_eq!(panel.compose_and_render()?, FrameFate::Abandoned);
    assert_eq!(panel.size()?, Size::new(2036.dp(), 36.dp()));
    assert_eq!(panel.geometry(), requested(pill_layout(), pill())?);
    assert!(panel.frames_wait());
    panel.commit_state(CommitOutcome::Committed)?;
    let configured = panel.configure_with_token(Some(174.dp()), Some(48.dp()))?;
    assert!(panel.frames_wait());
    panel.compositor_applies(pill_layout(), pill())?;
    assert!(!panel.frames_wait());
    panel.present_frame()?;
    assert_eq!(panel.size()?, pill());
    assert!(panel.acknowledges(configured));
    Ok(())
}

#[test]
fn a_panel_entering_a_filled_axis_draws_no_frame_until_the_compositor_applies_the_requested_layout()
-> TestResult {
    let mut panel = StatusPanel::open()?;
    panel.opened()?;
    panel.show(bar_layout(), bar());
    assert_eq!(panel.compose_and_render()?, FrameFate::Abandoned);
    assert_eq!(panel.size()?, pill());
    assert_eq!(panel.geometry(), requested(bar_layout(), bar())?);
    panel.commit_state(CommitOutcome::Committed)?;
    let configured = panel.configure_with_token(Some(2036.dp()), Some(36.dp()))?;
    assert!(panel.frames_wait());
    assert_eq!(panel.compose_and_render()?, FrameFate::Abandoned);
    assert!(!panel.acknowledges(configured.clone()));
    panel.compositor_applies(bar_layout(), bar())?;
    panel.present_frame()?;
    assert_eq!(panel.size()?, Size::new(2036.dp(), 36.dp()));
    assert!(panel.acknowledges(configured));
    Ok(())
}

#[test]
fn a_configure_for_an_applied_box_draws_matching_frame_and_queues_next_layout_when_content_changed()
-> TestResult {
    let mut panel = StatusPanel::open()?;
    panel.opened()?;
    panel.show(pill_layout(), grown());
    assert_eq!(panel.compose_and_render()?, FrameFate::Abandoned);
    panel.commit_state(CommitOutcome::Committed)?;
    panel.content.set(pill());
    let applied = panel.configure_with_token(Some(300.dp()), Some(48.dp()))?;
    panel.compositor_applies(pill_layout(), grown())?;
    assert_eq!(panel.size()?, grown());
    assert_eq!(panel.compose_and_render()?, FrameFate::Drawn);
    assert!(panel.acknowledges(applied));
    assert_eq!(panel.geometry(), requested(pill_layout(), pill())?);
    assert!(panel.frames_wait());
    let answered = panel.configure_with_token(Some(174.dp()), Some(48.dp()))?;
    panel.compositor_applies(pill_layout(), pill())?;
    panel.present_frame()?;
    assert_eq!(panel.size()?, pill());
    assert!(panel.acknowledges(answered));
    Ok(())
}

#[test]
fn an_animating_collapse_from_filled_bar_draws_each_applied_width_instead_of_starving() -> TestResult
{
    let mut panel = StatusPanel::open()?;
    panel.shown_in_the_bar()?;
    let widths = [1200.dp(), 800.dp(), 400.dp(), 174.dp()];
    let [first, .., last] = widths;
    let step = |width| Size::new(width, 48.dp());
    panel.show(pill_layout(), step(first));
    assert_eq!(panel.compose_and_render()?, FrameFate::Abandoned);
    panel.commit_state(CommitOutcome::Committed)?;

    for (from, to) in widths.into_iter().zip(widths.into_iter().skip(1)) {
        let current = step(from);
        let next = step(to);
        let configured = panel.configure_with_token(Some(current.width), Some(current.height))?;
        panel.compositor_applies(pill_layout(), current)?;
        assert_eq!(panel.size()?, current);
        panel.content.set(next);
        assert_eq!(panel.compose_and_render()?, FrameFate::Drawn);
        assert!(panel.acknowledges(configured));
        assert_eq!(panel.geometry(), requested(pill_layout(), next)?);
        assert!(panel.frames_wait());
    }

    let final_size = step(last);
    let settled = panel.configure_with_token(Some(final_size.width), Some(final_size.height))?;
    panel.compositor_applies(pill_layout(), final_size)?;
    assert_eq!(panel.size()?, final_size);
    panel.present_frame()?;
    assert!(panel.acknowledges(settled));
    assert!(!panel.frames_wait());
    Ok(())
}

#[test]
fn a_stale_configure_and_owed_frame_do_not_shrink_the_view_before_the_compositor_applies_collapse()
-> TestResult {
    let mut panel = StatusPanel::open()?;
    panel.shown_in_the_bar()?;
    panel.show(pill_layout(), pill());
    assert_eq!(panel.compose_and_render()?, FrameFate::Abandoned);
    panel.commit_state(CommitOutcome::AwaitsFrame)?;
    assert!(!panel.frames_wait());

    let narrower = Size::new(160.dp(), 48.dp());
    panel.content.set(narrower);
    panel.configure(Some(174.dp()), Some(48.dp()))?;
    assert_eq!(panel.size()?, Size::new(2036.dp(), 36.dp()));
    assert_eq!(panel.compose_and_render()?, FrameFate::Drawn);
    assert_eq!(panel.size()?, Size::new(2036.dp(), 36.dp()));
    assert!(panel.frames_wait());
    panel.commit_state(CommitOutcome::Committed)?;
    panel.configure(Some(174.dp()), Some(48.dp()))?;
    assert_eq!(panel.size()?, Size::new(2036.dp(), 36.dp()));
    assert!(panel.frames_wait());
    assert_eq!(panel.compose_and_render()?, FrameFate::Abandoned);
    panel.configure(Some(160.dp()), Some(48.dp()))?;
    panel.compositor_applies(pill_layout(), narrower)?;
    assert_eq!(panel.size()?, narrower);
    panel.present_frame()?;
    assert!(!panel.frames_wait());
    Ok(())
}

#[test]
fn a_layout_the_compositor_applies_without_a_configure_lets_frames_through_at_the_size_it_answered_last()
-> TestResult {
    let mut panel = StatusPanel::open()?;
    panel.opened()?;
    let mut moved = pill_layout();
    moved.margins.right = FiniteDp::try_new(8.dp())?;
    panel.layout.set(moved);
    panel.build_state()?;
    assert!(panel.frames_wait());
    panel.commit_state(CommitOutcome::Committed)?;
    panel.compositor_applies(moved, pill())?;
    assert!(!panel.frames_wait());
    assert_eq!(panel.size()?, pill());
    Ok(())
}

#[test]
fn a_state_commit_that_awaits_a_frame_lets_one_frame_through_while_the_layout_waits() -> TestResult
{
    let mut panel = StatusPanel::open()?;
    panel.opened()?;
    panel.show(bar_layout(), bar());
    assert_eq!(panel.compose_and_render()?, FrameFate::Abandoned);
    panel.commit_state(CommitOutcome::AwaitsFrame)?;
    assert!(!panel.frames_wait());
    panel.present_frame()?;
    assert_eq!(panel.size()?, pill());
    assert!(panel.frames_wait());
    Ok(())
}

#[test]
fn a_grown_request_takes_the_length_of_the_configure_that_answers_it() -> TestResult {
    let mut panel = StatusPanel::open()?;
    panel.opened()?;
    panel.show(pill_layout(), grown());
    assert_eq!(panel.compose_and_render()?, FrameFate::Abandoned);
    assert_eq!(panel.size()?, pill());
    panel.commit_state(CommitOutcome::Committed)?;
    panel.configure(Some(300.dp()), Some(48.dp()))?;
    panel.compositor_applies(pill_layout(), grown())?;
    panel.present_frame()?;
    assert_eq!(panel.size()?, grown());
    assert_eq!(panel.geometry(), requested(pill_layout(), grown())?);
    Ok(())
}

#[test]
fn a_frame_composed_for_a_grown_request_after_a_configure_for_the_old_one_is_not_drawn()
-> TestResult {
    let mut panel = StatusPanel::open()?;
    panel.opened()?;
    panel.show(pill_layout(), grown());
    panel.views.play([])?;
    panel.configure(Some(174.dp()), Some(48.dp()))?;
    assert_eq!(panel.compose_and_render()?, FrameFate::Abandoned);
    assert_eq!(panel.size()?, pill());
    assert_eq!(panel.geometry(), requested(pill_layout(), grown())?);
    Ok(())
}

#[test]
fn a_length_the_compositor_caps_below_a_grown_request_sizes_the_frame_after_the_request_applies()
-> TestResult {
    let mut panel = StatusPanel::open()?;
    panel.opened()?;
    panel.show(pill_layout(), grown());
    assert_eq!(panel.compose_and_render()?, FrameFate::Abandoned);
    panel.commit_state(CommitOutcome::Committed)?;
    panel.configure(Some(250.dp()), Some(48.dp()))?;
    assert!(panel.frames_wait());
    panel.compositor_applies(pill_layout(), grown())?;
    panel.present_frame()?;
    assert_eq!(panel.size()?, Size::new(250.dp(), 48.dp()));
    Ok(())
}

#[test]
fn a_layout_change_alone_commits_without_a_frame_and_the_frame_at_the_configured_size_follows()
-> TestResult {
    let mut panel = StatusPanel::open()?;
    panel.opened()?;
    panel.show(bar_layout(), pill());
    assert_eq!(panel.compose_and_render()?, FrameFate::Abandoned);
    panel.commit_state(CommitOutcome::Committed)?;
    panel.configure(Some(2036.dp()), Some(48.dp()))?;
    panel.compositor_applies(bar_layout(), pill())?;
    panel.present_frame()?;
    panel.layout.set(pill_layout());
    panel.build_state()?;
    assert!(!panel.view()?.needs_visual_frame());
    assert!(panel.frames_wait());
    assert_eq!(panel.size()?, Size::new(2036.dp(), 48.dp()));
    assert_eq!(panel.geometry(), requested(pill_layout(), pill())?);
    panel.commit_state(CommitOutcome::Committed)?;
    panel.configure(Some(174.dp()), Some(48.dp()))?;
    panel.compositor_applies(pill_layout(), pill())?;
    assert!(panel.view()?.needs_visual_frame());
    panel.present_frame()?;
    assert_eq!(panel.size()?, pill());
    Ok(())
}

#[test]
fn a_smaller_length_configured_along_an_axis_the_panel_sizes_itself_stays_until_the_compositor_configures_a_changed_request()
-> TestResult {
    let mut panel = StatusPanel::open()?;
    panel.configure(Some(160.dp()), Some(48.dp()))?;
    panel.present_frame()?;
    assert_eq!(panel.size()?, Size::new(160.dp(), 48.dp()));
    panel.show(pill_layout(), Size::new(180.dp(), 48.dp()));
    assert_eq!(panel.compose_and_render()?, FrameFate::Abandoned);
    assert_eq!(panel.size()?, Size::new(160.dp(), 48.dp()));
    panel.commit_state(CommitOutcome::Committed)?;
    panel.configure(Some(180.dp()), Some(48.dp()))?;
    panel.compositor_applies(pill_layout(), Size::new(180.dp(), 48.dp()))?;
    assert_eq!(panel.size()?, Size::new(180.dp(), 48.dp()));
    Ok(())
}

#[test]
fn a_configure_for_an_older_layout_arriving_after_the_newer_one_applied_caps_the_panel_until_the_next_configure()
-> TestResult {
    let mut panel = StatusPanel::open()?;
    panel.opened()?;
    panel.show(pill_layout(), grown());
    assert_eq!(panel.compose_and_render()?, FrameFate::Abandoned);
    panel.commit_state(CommitOutcome::Committed)?;
    panel.compositor_applies(pill_layout(), grown())?;
    panel.configure(Some(174.dp()), Some(48.dp()))?;
    assert_eq!(panel.size()?, pill());
    panel.configure(Some(300.dp()), Some(48.dp()))?;
    assert_eq!(panel.size()?, grown());
    Ok(())
}

#[test]
fn a_panel_leaving_a_filled_bar_for_a_taller_pill_takes_the_requested_height_in_either_compositor_order()
-> TestResult {
    for order in CompositorOrder::ALL {
        let mut panel = StatusPanel::open()?;
        panel.shown_in_the_bar()?;
        panel.show(pill_layout(), pill());
        assert_eq!(panel.compose_and_render()?, FrameFate::Abandoned);
        panel.commit_state(CommitOutcome::Committed)?;
        let configured = match order {
            CompositorOrder::AppliesThenConfigures => {
                panel.compositor_applies(pill_layout(), pill())?;
                assert_eq!(panel.size()?, pill(), "{order:?}");
                panel.configure_with_token(Some(174.dp()), Some(48.dp()))?
            }
            CompositorOrder::ConfiguresThenApplies => {
                let configured = panel.configure_with_token(Some(174.dp()), Some(48.dp()))?;
                panel.compositor_applies(pill_layout(), pill())?;
                configured
            }
        };
        panel.present_frame()?;
        assert_eq!(panel.size()?, pill(), "{order:?}");
        assert!(panel.acknowledges(configured), "{order:?}");
    }
    Ok(())
}

#[test]
fn a_configure_answered_without_a_size_change_draws_the_frame_that_acknowledges_it() -> TestResult {
    let mut panel = StatusPanel::open()?;
    panel.opened()?;
    let mut moved = pill_layout();
    moved.margins.right = FiniteDp::try_new(8.dp())?;
    panel.layout.set(moved);
    panel.build_state()?;
    panel.commit_state(CommitOutcome::AwaitsFrame)?;
    let configured = panel.configure_with_token(Some(174.dp()), Some(48.dp()))?;
    panel.present_frame()?;
    assert!(!panel.acknowledges(configured.clone()));
    panel.compositor_applies(moved, pill())?;
    assert_eq!(panel.size()?, pill());
    assert!(panel.wants_frame());
    panel.present_frame()?;
    assert!(panel.acknowledges(configured));
    assert!(!panel.wants_frame());
    Ok(())
}
