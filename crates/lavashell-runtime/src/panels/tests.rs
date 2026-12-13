// SPDX-License-Identifier: GPL-3.0-only
use super::test_error::PanelsTestError;
use super::*;
use crate::test_error::{TestError, TestResult};
use lavashell_core::geometry::Viewport;
use lavashell_core::prelude::Modifier;
use lavashell_core::units::{Density, Dp, DpExt, FiniteDp, NonNegativeDp};
use lavashell_core::view::frame_into;
use lavashell_ids::IdsExhausted;
use lavashell_test_fixtures::{NoText, RecordedScene, WithoutFailures, issued_surface_id};

fn panel_surface() -> Result<SurfaceId, IdsExhausted> {
    issued_surface_id(5)
}

fn view(height: &State<Dp>) -> View {
    let height = height.clone();
    View::new(lavashell_test_fixtures::facts(), move |ui| {
        ui.spacer(500.dp(), height.get(), Modifier::new());
    })
}

fn frame(view: &mut View) -> TestResult {
    let viewport = Viewport::new(Size::new(500.dp(), 40.dp()), Density::ONE);
    (frame_into(view, viewport, &mut NoText, &mut RecordedScene::default())).without_failures()?;
    assert!(!view.needs_visual_frame());
    Ok(())
}

fn open(records: &mut PanelRecords, options: PanelOptions, view: &mut View) -> TestResult {
    records.open(panel_surface()?, Panel::new(options, view, &mut NoText)?);
    Ok(())
}

fn panel(records: &PanelRecords) -> Result<&Panel, PanelsTestError> {
    records
        .get(panel_surface()?)
        .ok_or(PanelsTestError::NoPanel)
}

fn requests(records: &PanelRecords) -> Result<PanelRequests, PanelsTestError> {
    let mut state = SurfaceState::default();
    if let Some(change) = records.geometry_change(panel_surface()?) {
        state.apply(change);
    }
    (records.requests(panel_surface()?, &state)).ok_or(PanelsTestError::NoPanel)
}

fn update_transaction(
    records: &mut PanelRecords,
    content: ContentState,
) -> Result<PanelUpdate, PanelsTestError> {
    let surface = panel_surface()?;
    Ok(PanelUpdate {
        keyboard: records.update(surface),
        transaction: records.transaction(surface, content),
    })
}

fn show(records: &mut PanelRecords, size: Size) -> TestResult {
    let applied = requests(records)?;
    records.shown(
        panel_surface()?,
        PanelContent { size, input: true },
        applied,
    );
    Ok(())
}

#[test]
fn the_keyboard_policy_asks_for_on_demand_focus_only_while_its_condition_holds() {
    assert_eq!(KeyboardPolicy::Off.mode(), KeyboardMode::Off);
    assert_eq!(KeyboardPolicy::OnDemand.mode(), KeyboardMode::OnDemand);
    assert_eq!(
        KeyboardPolicy::OnDemandWhen(Rc::new(|| false)).mode(),
        KeyboardMode::Off
    );
    assert_eq!(
        KeyboardPolicy::OnDemandWhen(Rc::new(|| true)).mode(),
        KeyboardMode::OnDemand
    );
}

#[test]
fn the_layout_state_replaces_the_fixed_layout() -> TestResult {
    let tall = AxisPlacement::Start(Extent::dp(345.dp())?);
    let layout = State::new(LayerLayout {
        vertical: tall,
        ..PanelOptions::default().layout
    });
    let options = PanelOptions {
        layout_state: Some(layout.clone()),
        ..PanelOptions::default()
    };
    assert_eq!(options.current_layout().vertical, tall);
    let short = AxisPlacement::Start(Extent::dp(1.dp())?);
    layout.update(|layout| layout.vertical = short);
    assert_eq!(options.current_layout().vertical, short);
    Ok(())
}

#[test]
fn a_new_panel_lays_out_its_content_and_receives_the_keyboard_after_a_shown_frame() -> TestResult {
    let mut view = view(&State::new(40.dp()));
    let options = PanelOptions {
        keyboard: KeyboardPolicy::OnDemand,
        ..PanelOptions::default()
    };
    let mut records = PanelRecords::default();
    open(&mut records, options, &mut view)?;
    let geometry = panel(&records)?.geometry();
    assert_eq!(
        geometry.vertical(),
        AxisPlacement::Start(NonNegativeDp::try_new(40.dp())?)
    );
    assert_eq!(panel(&records)?.keyboard_mode(), KeyboardMode::OnDemand);
    assert!(records.update(panel_surface()?).is_none());
    assert!(!panel(&records)?.keyboard_granted());
    assert!(!panel(&records)?.input_enabled());
    let size = Size::new(500.dp(), 40.dp());
    show(&mut records, size)?;
    let shown = panel(&records)?;
    assert!(shown.keyboard_granted() && shown.input_enabled());
    assert!(shown.content_current(size));
    assert!(!shown.content_current(Size::new(500.dp(), 41.dp())));
    Ok(())
}

#[test]
fn a_panel_lays_out_again_when_its_content_measures_differently() -> TestResult {
    let surface = panel_surface()?;
    let height = State::new(40.dp());
    let mut view = view(&height);
    let mut records = PanelRecords::default();
    open(&mut records, PanelOptions::default(), &mut view)?;
    records.measure(surface, &mut view, &mut NoText)?;
    assert!(records.update(surface).is_none());
    height.set(60.dp());
    frame(&mut view)?;
    records.measure(surface, &mut view, &mut NoText)?;
    let content = ContentSize::try_from(Size::new(500.dp(), 60.dp()))?;
    let geometry = PanelGeometry::of(PanelOptions::default().layout, content);
    assert!(records.update(surface).is_none());
    assert_eq!(panel(&records)?.geometry(), geometry);
    Ok(())
}

#[test]
fn a_change_commits_at_once_only_while_the_host_shows_the_current_content() -> TestResult {
    let mut view = view(&State::new(40.dp()));
    let active = State::new(false);
    let condition = active.clone();
    let options = PanelOptions {
        keyboard: KeyboardPolicy::OnDemandWhen(Rc::new(move || condition.get())),
        ..PanelOptions::default()
    };
    let mut records = PanelRecords::default();
    open(&mut records, options, &mut view)?;
    show(&mut records, Size::new(500.dp(), 40.dp()))?;
    active.set(true);
    let waiting = update_transaction(&mut records, ContentState::Stale)?;
    let enable = PanelUpdate {
        keyboard: Some(KeyboardMode::OnDemand),
        transaction: Transaction::NeedsFrame,
    };
    assert_eq!(waiting, enable);
    assert!(!panel(&records)?.keyboard_granted());
    let committed = update_transaction(&mut records, ContentState::Current)?;
    assert_eq!(committed.transaction, Transaction::Committed);
    assert_eq!(committed.keyboard, None);
    assert!(!panel(&records)?.keyboard_granted());
    let running = update_transaction(&mut records, ContentState::Current)?;
    assert_eq!(running.transaction, Transaction::Committing);
    records.committed(panel_surface()?, requests(&records)?);
    assert!(panel(&records)?.keyboard_granted());
    let settled = update_transaction(&mut records, ContentState::Current)?;
    assert_eq!(settled.transaction, Transaction::Settled);
    assert_eq!(settled.keyboard, None);
    Ok(())
}

#[test]
fn a_forgotten_panel_makes_no_requests() -> TestResult {
    let surface = panel_surface()?;
    let mut view = view(&State::new(40.dp()));
    let options = PanelOptions {
        keyboard: KeyboardPolicy::OnDemand,
        ..PanelOptions::default()
    };
    let mut records = PanelRecords::default();
    open(&mut records, options, &mut view)?;
    records.forget(surface);
    assert!(records.get(surface).is_none());
    let settled = update_transaction(&mut records, ContentState::Current)?;
    assert_eq!(settled.transaction, Transaction::Settled);
    assert_eq!(settled.keyboard, None);
    Ok(())
}

#[test]
fn a_layout_change_below_half_a_dp_reaches_the_host_as_no_change() -> TestResult {
    let mut view = view(&State::new(40.dp()));
    let layout = State::new(PanelOptions::default().layout);
    let options = PanelOptions {
        layout_state: Some(layout.clone()),
        keyboard: KeyboardPolicy::OnDemand,
        ..PanelOptions::default()
    };
    let mut records = PanelRecords::default();
    open(&mut records, options, &mut view)?;
    show(&mut records, Size::new(500.dp(), 40.dp()))?;
    let nudged = FiniteDp::try_new(0.2.dp())?;
    layout.update(|layout| layout.margins.top = nudged);
    let settled = update_transaction(&mut records, ContentState::Stale)?;
    assert_eq!(settled.transaction, Transaction::Settled);
    assert_eq!(settled.keyboard, None);
    assert!(panel(&records)?.keyboard_granted());
    Ok(())
}

#[test]
fn a_commit_that_applies_an_older_geometry_leaves_the_panel_waiting() -> TestResult {
    let surface = panel_surface()?;
    let mut view = view(&State::new(40.dp()));
    let layout = State::new(PanelOptions::default().layout);
    let options = PanelOptions {
        layout_state: Some(layout.clone()),
        keyboard: KeyboardPolicy::OnDemand,
        ..PanelOptions::default()
    };
    let mut records = PanelRecords::default();
    open(&mut records, options, &mut view)?;
    show(&mut records, Size::new(500.dp(), 40.dp()))?;
    let before_move = requests(&records)?;
    let top = FiniteDp::try_new(3.dp())?;
    layout.update(|layout| layout.margins.top = top);
    let moved = update_transaction(&mut records, ContentState::Current)?;
    assert_eq!(moved.transaction, Transaction::Committed);
    records.committed(surface, before_move);
    assert!(!panel(&records)?.keyboard_granted());
    let again = update_transaction(&mut records, ContentState::Current)?;
    assert_eq!(again.transaction, Transaction::Committing);
    records.committed(surface, requests(&records)?);
    assert!(panel(&records)?.keyboard_granted());
    Ok(())
}

#[test]
fn a_frame_does_not_apply_a_keyboard_mode_sent_after_its_requests() -> TestResult {
    let mut view = view(&State::new(40.dp()));
    let active = State::new(false);
    let condition = active.clone();
    let options = PanelOptions {
        keyboard: KeyboardPolicy::OnDemandWhen(Rc::new(move || condition.get())),
        ..PanelOptions::default()
    };
    let mut records = PanelRecords::default();
    open(&mut records, options, &mut view)?;
    let before_enable = requests(&records)?;
    active.set(true);
    let enable = update_transaction(&mut records, ContentState::Stale)?;
    assert_eq!(enable.keyboard, Some(KeyboardMode::OnDemand));
    let size = Size::new(500.dp(), 40.dp());
    records.shown(
        panel_surface()?,
        PanelContent { size, input: true },
        before_enable,
    );
    assert!(!panel(&records)?.keyboard_granted());
    show(&mut records, size)?;
    assert!(panel(&records)?.keyboard_granted());
    Ok(())
}

#[test]
fn a_geometry_commits_again_after_another_one_was_committed_in_between() -> TestResult {
    let mut view = view(&State::new(40.dp()));
    let layout = State::new(PanelOptions::default().layout);
    let options = PanelOptions {
        layout_state: Some(layout.clone()),
        ..PanelOptions::default()
    };
    let mut records = PanelRecords::default();
    open(&mut records, options, &mut view)?;
    let size = Size::new(500.dp(), 40.dp());
    show(&mut records, size)?;
    let committed_top = FiniteDp::try_new(3.dp())?;
    layout.update(|layout| layout.margins.top = committed_top);
    let moved = update_transaction(&mut records, ContentState::Current)?;
    assert_eq!(moved.transaction, Transaction::Committed);
    records.committed(panel_surface()?, requests(&records)?);
    let between_top = FiniteDp::try_new(6.dp())?;
    layout.update(|layout| layout.margins.top = between_top);
    let between = update_transaction(&mut records, ContentState::Stale)?;
    assert_eq!(between.transaction, Transaction::Committed);
    records.committed(panel_surface()?, requests(&records)?);
    layout.update(|layout| layout.margins.top = committed_top);
    let back = update_transaction(&mut records, ContentState::Current)?;
    assert_eq!(back.transaction, Transaction::Committed);
    Ok(())
}

#[test]
fn a_surface_takes_a_changed_request_once_the_compositor_applies_it_and_keeps_a_length_configured_below_an_unchanged_one()
-> TestResult {
    let surface = panel_surface()?;
    let height = State::new(40.dp());
    let mut view = view(&height);
    let layout = State::new(PanelOptions::default().layout);
    let options = PanelOptions {
        layout_state: Some(layout.clone()),
        ..PanelOptions::default()
    };
    let mut records = PanelRecords::default();
    open(&mut records, options, &mut view)?;
    let configured = records.configured(surface, Some(1920.dp()), Some(30.dp()), None);
    assert_eq!(configured, Some((Some(1920.dp()), Some(30.dp()))));
    let configured_size = Size::new(1920.dp(), 30.dp());
    assert_eq!(records.resized(surface, configured_size), None);
    layout.update(|layout| layout.horizontal = AxisPlacement::End(Extent::Content));
    assert!(records.update(surface).is_none());
    assert_eq!(records.resized(surface, configured_size), None);
    records.applied_by_compositor(surface, panel(&records)?.geometry());
    let pill = Size::new(500.dp(), 30.dp());
    assert_eq!(records.resized(surface, configured_size), Some(pill));
    assert_eq!(records.resized(surface, pill), None);
    height.set(48.dp());
    frame(&mut view)?;
    records.measure(surface, &mut view, &mut NoText)?;
    assert!(records.update(surface).is_none());
    assert_eq!(records.resized(surface, pill), None);
    records.applied_by_compositor(surface, panel(&records)?.geometry());
    let grown = Size::new(500.dp(), 48.dp());
    assert_eq!(records.resized(surface, pill), Some(grown));
    let configured = records.configured(surface, Some(500.dp()), Some(48.dp()), None);
    assert_eq!(configured, Some((Some(500.dp()), Some(48.dp()))));
    Ok(())
}

fn moved_panel(view: &mut View) -> Result<PanelRecords, TestError> {
    let layout = State::new(PanelOptions::default().layout);
    let options = PanelOptions {
        layout_state: Some(layout.clone()),
        ..PanelOptions::default()
    };
    let mut records = PanelRecords::default();
    open(&mut records, options, view)?;
    show(&mut records, Size::new(500.dp(), 40.dp()))?;
    let top = FiniteDp::try_new(3.dp())?;
    layout.update(|layout| layout.margins.top = top);
    Ok(records)
}

#[test]
fn a_geometry_change_commits_without_a_frame_of_the_stale_content() -> TestResult {
    let mut view = view(&State::new(40.dp()));
    let mut records = moved_panel(&mut view)?;
    let moved = update_transaction(&mut records, ContentState::Stale)?;
    assert_eq!(moved.transaction, Transaction::Committed);
    Ok(())
}

#[test]
fn a_geometry_change_waits_for_a_frame_until_the_compositor_configures_the_surface() -> TestResult {
    let mut view = view(&State::new(40.dp()));
    let mut records = moved_panel(&mut view)?;
    let moved = update_transaction(&mut records, ContentState::Unconfigured)?;
    assert_eq!(moved.transaction, Transaction::NeedsFrame);
    Ok(())
}

#[test]
fn a_panel_holds_its_frames_from_a_geometry_change_until_the_compositor_applies_it() -> TestResult {
    let mut view = view(&State::new(40.dp()));
    let mut records = moved_panel(&mut view)?;
    assert_eq!(records.frames(panel_surface()?), PanelFrames::Drawn);
    assert!(records.update(panel_surface()?).is_none());
    assert_eq!(records.frames(panel_surface()?), PanelFrames::Held);
    let moved = requests(&records)?;
    records.committed(panel_surface()?, moved);
    assert_eq!(records.frames(panel_surface()?), PanelFrames::Held);
    records.applied_by_compositor(panel_surface()?, panel(&records)?.geometry());
    assert_eq!(records.frames(panel_surface()?), PanelFrames::Drawn);
    Ok(())
}

#[test]
fn a_panel_whose_state_commit_awaits_a_frame_lets_that_frame_through() -> TestResult {
    let mut view = view(&State::new(40.dp()));
    let mut records = moved_panel(&mut view)?;
    assert!(records.update(panel_surface()?).is_none());
    records.awaits_frame(panel_surface()?);
    assert_eq!(records.frames(panel_surface()?), PanelFrames::Drawn);
    show(&mut records, Size::new(500.dp(), 40.dp()))?;
    assert_eq!(records.frames(panel_surface()?), PanelFrames::Held);
    Ok(())
}

#[test]
fn a_panel_keeps_the_latest_configure_until_the_compositor_applies_its_geometry() -> TestResult {
    let mut view = view(&State::new(40.dp()));
    let mut records = moved_panel(&mut view)?;
    assert!(records.update(panel_surface()?).is_none());
    records.committed(panel_surface()?, requests(&records)?);
    let (older, latest) = (ConfigureToken::default(), ConfigureToken::default());
    for token in [older, latest.clone()] {
        let lengths = records.configured(panel_surface()?, None, Some(40.dp()), Some(&token));
        assert_eq!(lengths, Some((None, Some(40.dp()))));
    }
    assert_eq!(records.take_answered_configure(panel_surface()?), None);
    records.applied_by_compositor(panel_surface()?, panel(&records)?.geometry());
    assert_eq!(
        records.take_answered_configure(panel_surface()?),
        Some(latest)
    );
    assert_eq!(records.take_answered_configure(panel_surface()?), None);
    Ok(())
}

#[test]
fn a_configure_for_unapplied_axes_never_falls_back_to_raw_configure_dimensions() -> TestResult {
    let surface = panel_surface()?;
    let mut view = view(&State::new(40.dp()));
    let layout = State::new(PanelOptions::default().layout);
    let options = PanelOptions {
        layout_state: Some(layout.clone()),
        ..PanelOptions::default()
    };
    let mut records = PanelRecords::default();
    open(&mut records, options, &mut view)?;
    let initial = records.configured(surface, Some(1920.dp()), Some(40.dp()), None);
    assert_eq!(initial, Some((Some(1920.dp()), Some(40.dp()))));
    layout.update(|layout| layout.horizontal = AxisPlacement::End(Extent::Content));
    assert!(records.update(surface).is_none());
    records.committed(surface, requests(&records)?);
    let while_in_flight = records.configured(surface, Some(500.dp()), Some(40.dp()), None);
    assert_eq!(while_in_flight, Some((None, Some(40.dp()))));
    records.applied_by_compositor(surface, panel(&records)?.geometry());
    assert_eq!(
        records.resized(surface, Size::new(1920.dp(), 40.dp())),
        Some(Size::new(500.dp(), 40.dp()))
    );
    Ok(())
}

#[test]
fn a_geometry_change_while_a_frame_is_owed_still_draws_at_the_applied_size_and_ignores_stale_unapplied_configures()
-> TestResult {
    let surface = panel_surface()?;
    let mut view = view(&State::new(40.dp()));
    let layout = State::new(PanelOptions::default().layout);
    let options = PanelOptions {
        layout_state: Some(layout.clone()),
        ..PanelOptions::default()
    };
    let mut records = PanelRecords::default();
    open(&mut records, options, &mut view)?;
    let applied_size = Size::new(1920.dp(), 40.dp());
    let initial = records.configured(surface, Some(1920.dp()), Some(40.dp()), None);
    assert_eq!(initial, Some((Some(1920.dp()), Some(40.dp()))));
    let applied_requests = requests(&records)?;
    show(&mut records, applied_size)?;

    layout.update(|layout| layout.horizontal = AxisPlacement::End(Extent::Content));
    assert!(records.update(surface).is_none());
    records.awaits_frame(surface);
    assert_eq!(records.frames(surface), PanelFrames::Drawn);

    let next_top = FiniteDp::try_new(6.dp())?;
    layout.update(|layout| layout.margins.top = next_top);
    assert!(records.update(surface).is_none());
    assert_eq!(records.frames(surface), PanelFrames::Drawn);
    let stale = records.configured(surface, Some(500.dp()), Some(40.dp()), None);
    assert_eq!(stale, Some((None, Some(40.dp()))));
    assert_eq!(records.resized(surface, applied_size), None);

    records.shown(
        surface,
        PanelContent {
            size: applied_size,
            input: true,
        },
        applied_requests,
    );
    assert_eq!(records.frames(surface), PanelFrames::Held);
    Ok(())
}

#[test]
fn a_committed_layout_clears_a_stale_owed_frame_bypass() -> TestResult {
    let surface = panel_surface()?;
    let mut view = view(&State::new(40.dp()));
    let mut records = moved_panel(&mut view)?;
    assert!(records.update(surface).is_none());
    records.awaits_frame(surface);
    assert_eq!(records.frames(surface), PanelFrames::Drawn);
    records.committed(surface, requests(&records)?);
    assert_eq!(records.frames(surface), PanelFrames::Held);
    Ok(())
}
