// SPDX-License-Identifier: GPL-3.0-only
use super::input::{pointer_enters, primary_button};
use super::*;
use crate::layers::LayersPerOutput;
use crate::test_host::popover;
use lavashell_core::geometry::Point;
use lavashell_core::output::MonitorInfo;
use lavashell_core::prelude::Modifier;
use lavashell_core::reactive::State;
use lavashell_core::ui::Ui;
use lavashell_core::view::frame_into;
use lavashell_platform::{OutputEvent, PressState};

const FIRST: OutputId = OutputId(1);
const SECOND: OutputId = OutputId(2);

fn views_showing(shown: &State<bool>) -> Result<Views, TestError> {
    views_of(vec![popover(shown, |_| {})], Capability::ALL)
}

fn monitor(name: &str) -> MonitorInfo {
    MonitorInfo {
        name: Some(name.to_owned()),
        description: None,
        size: Size::new(1920.dp(), 1080.dp()),
        physical_size: None,
    }
}

fn updated(output: OutputId, name: &str) -> PlatformEvent {
    PlatformEvent::Output(OutputEvent::Updated(output, monitor(name)))
}

fn removed(output: OutputId) -> PlatformEvent {
    PlatformEvent::Output(OutputEvent::Removed(output))
}

fn sidebar_on(chosen: &State<String>) -> RuntimeSetup {
    let chosen = chosen.clone();
    let mut setup = runtime_setup(Vec::new());
    setup.layers_per_output = Some(LayersPerOutput::new(move |info| {
        let chosen = chosen.clone();
        let on_chosen_monitor = move || info.get().name.as_ref() == Some(&chosen.get());
        let surface = LayerSurface::new("sidebar").shown_when(on_chosen_monitor);
        vec![Layer::new(surface, |_| {})]
    }));
    setup
}

fn panel_outputs(requests: &[PlatformRequest]) -> Vec<(SurfaceId, Option<OutputId>)> {
    (created(requests).into_iter())
        .filter_map(|(surface, spec)| match spec.role {
            Role::Panel(panel) => Some((surface, panel.output)),
            Role::Window(_) | Role::Lock { .. } => None,
        })
        .collect()
}

#[test]
fn a_layer_shown_hidden_and_shown_again_is_created_destroyed_and_created_under_a_new_id()
-> TestResult {
    let shown = State::new(true);
    let mut views = views_showing(&shown)?;
    assert_eq!(panel_outputs(&views.step([])?), [(surface_0()?, None)]);
    shown.set(false);
    assert_eq!(
        surface_requests(&views.step([])?),
        [SurfaceRequest::Destroy(surface_0()?)]
    );
    assert!(!views.actor.surfaces.records().any_open());
    shown.set(true);
    assert_eq!(panel_outputs(&views.step([])?), [(surface_1()?, None)]);
    Ok(())
}

#[test]
fn a_late_retirement_of_a_hidden_layer_releases_only_its_surface_and_the_reopened_one_closes()
-> TestResult {
    let shown = State::new(true);
    let mut views = views_showing(&shown)?;
    let _created = views.step([])?;
    shown.set(false);
    let _destroyed = views.step([])?;
    shown.set(true);
    assert_eq!(panel_outputs(&views.step([])?), [(surface_1()?, None)]);
    let retired = views.deliver(vec![ViewInput::Renderer(RendererOutput::Retired(
        surface_0()?,
    ))])?;
    assert_eq!(
        surface_requests(&retired),
        [SurfaceRequest::Release(surface_0()?)]
    );
    shown.set(false);
    assert_eq!(
        surface_requests(&views.step([])?),
        [SurfaceRequest::Destroy(surface_1()?)]
    );
    Ok(())
}

#[test]
fn a_layer_listed_before_a_window_is_created_before_it() -> TestResult {
    let shown = State::new(true);
    let setup = vec![popover(&shown, |_| {}), window("after")];
    let mut views = views_of(setup, Capability::ALL)?;
    let requests = views.step([])?;
    let (first_surface, second_surface) = (surface_0()?, surface_1()?);
    assert!(matches!(
        created(&requests).as_slice(),
        [
            (
                first_id,
                SurfaceSpec {
                    role: Role::Panel(_),
                    ..
                }
            ),
            (
                second_id,
                SurfaceSpec {
                    role: Role::Window(_),
                    ..
                }
            ),
        ] if *first_id == first_surface && *second_id == second_surface
    ));
    Ok(())
}

#[test]
fn a_layer_hidden_at_start_is_not_created_and_keeps_the_run_going() -> TestResult {
    let shown = State::new(false);
    let mut views = views_showing(&shown)?;
    assert_eq!(surface_requests(&views.step([])?), []);
    assert!(!views.actor.finished());
    shown.set(true);
    assert_eq!(panel_outputs(&views.step([])?), [(surface_0()?, None)]);
    shown.set(false);
    let _destroy_of_the_hidden_layer = views.step([])?;
    assert!(!views.actor.finished());
    Ok(())
}

#[test]
fn a_layer_closed_by_the_compositor_while_shown_opens_again_only_after_it_was_hidden() -> TestResult
{
    let shown = State::new(true);
    let mut views = views_showing(&shown)?;
    let _created = views.step([])?;
    assert_eq!(
        surface_requests(&views.step([closed(surface_0()?)])?),
        [SurfaceRequest::Destroy(surface_0()?)]
    );
    assert_eq!(surface_requests(&views.step([])?), []);
    assert!(!views.actor.finished());
    shown.set(false);
    assert_eq!(surface_requests(&views.step([])?), []);
    shown.set(true);
    assert_eq!(panel_outputs(&views.step([])?), [(surface_1()?, None)]);
    Ok(())
}

#[test]
fn a_layer_shown_always_stays_closed_once_the_compositor_closed_it() -> TestResult {
    let layer = Layer::new(LayerSurface::new("bar"), |_| {});
    let mut views = views_of(vec![SurfaceSetup::Panel(layer)], Capability::ALL)?;
    let _created = views.step([])?;
    let _destroyed = views.step([closed(surface_0()?)])?;
    assert_eq!(surface_requests(&views.step([])?), []);
    assert!(views.actor.finished());
    Ok(())
}

#[test]
fn a_layer_per_output_opens_only_on_the_monitor_its_condition_names() -> TestResult {
    let chosen = State::new("right".to_owned());
    let mut views = Views::start(sidebar_on(&chosen), Capability::ALL, host([]))?;
    let announced = views.step([updated(FIRST, "left"), updated(SECOND, "right")])?;
    assert_eq!(panel_outputs(&announced), [(surface_0()?, Some(SECOND))]);
    chosen.set("left".to_owned());
    let moved = views.step([])?;
    assert_eq!(
        surface_requests(&moved).first(),
        Some(&SurfaceRequest::Destroy(surface_0()?))
    );
    assert_eq!(panel_outputs(&moved), [(surface_1()?, Some(FIRST))]);
    Ok(())
}

#[test]
fn a_layer_per_output_refused_for_an_unknown_output_waits_for_the_next_geometry() -> TestResult {
    let chosen = State::new("left".to_owned());
    let mut views = Views::start(sidebar_on(&chosen), Capability::ALL, host([]))?;
    let _created = views.step([updated(FIRST, "left")])?;
    let refusal = views.step([refused(surface_0()?, FIRST)])?;
    assert_eq!(surface_requests(&refusal), []);
    assert_eq!(surface_requests(&views.step([])?), []);
    assert!(!views.actor.finished());
    let updated_again = views.step([updated(FIRST, "left")])?;
    assert_eq!(panel_outputs(&updated_again), [(surface_1()?, Some(FIRST))]);
    Ok(())
}

#[test]
fn a_removed_output_destroys_its_shown_layer_and_never_opens_it_again() -> TestResult {
    let chosen = State::new("left".to_owned());
    let mut views = Views::start(sidebar_on(&chosen), Capability::ALL, host([]))?;
    let _created = views.step([updated(FIRST, "left")])?;
    assert_eq!(
        surface_requests(&views.step([removed(FIRST)])?),
        [SurfaceRequest::Destroy(surface_0()?)]
    );
    chosen.set("right".to_owned());
    let _nothing_to_hide = views.step([])?;
    chosen.set("left".to_owned());
    assert_eq!(surface_requests(&views.step([])?), []);
    assert!(!views.actor.finished());
    Ok(())
}

#[test]
fn a_layer_shown_later_reads_the_overrides_and_the_locals_the_host_reported_before() -> TestResult {
    let shown = State::new(false);
    let read = Rc::new(RefCell::new(Vec::new()));
    let reading = Rc::clone(&read);
    let compose = move |ui: &mut Ui| {
        reading
            .borrow_mut()
            .push((ui.local(&CONTRAST), ui.local(&LAYOUT_DIRECTION)));
    };
    let mut setup = runtime_setup(vec![popover(&shown, compose)]);
    setup.preference_overrides.contrast = Some(ContrastPreference::More);
    let mut views = Views::start(setup, Capability::ALL, host([]))?;
    let reported = LocalReport::value(&LAYOUT_DIRECTION, LayoutDirection::RightToLeft);
    views.play([PlatformEvent::Local(reported)])?;
    shown.set(true);
    assert_eq!(panel_outputs(&views.step([])?), [(surface_0()?, None)]);
    let view = (views
        .actor
        .surfaces
        .records_mut()
        .open_view_mut(surface_0()?))
    .ok_or(TestError::Missing("the shown layer"))?;
    let viewport = Viewport::new(Size::new(100.dp(), 100.dp()), Density::ONE);
    (frame_into(view, viewport, &mut NoText, &mut RecordedScene::default())).without_failures()?;
    let expected = (ContrastPreference::More, LayoutDirection::RightToLeft);
    assert!(!read.borrow().is_empty());
    assert!(read.borrow().iter().all(|composed| *composed == expected));
    Ok(())
}

#[test]
fn a_layer_shown_by_a_click_in_a_window_is_created_in_the_turn_of_the_click() -> TestResult {
    let open = State::new(false);
    let opening = open.clone();
    let size = Size::new(100.dp(), 100.dp());
    let mut view = View::new(lavashell_test_fixtures::facts(), move |ui| {
        let opening = opening.clone();
        let opens = Modifier::new().on_activate(move |_| opening.set(true));
        ui.spacer(size.width, size.height, opens);
    });
    let viewport = Viewport::new(size, Density::ONE);
    (frame_into(
        &mut view,
        viewport,
        &mut NoText,
        &mut RecordedScene::default(),
    ))
    .without_failures()?;
    let window = Window::new("launcher", "test.app").size(size.width, size.height);
    let setup = vec![
        SurfaceSetup::Window(window, Box::new(view)),
        popover(&open, |_| {}),
    ];
    let mut views = views_of(setup, Capability::ALL)?;
    let _created_window = views.step([])?;
    let at = Point::new(10.dp(), 10.dp());
    let clicked = views.step([
        pointer_enters(surface_0()?),
        primary_button(PressState::Pressed, at),
        primary_button(PressState::Released, at),
    ])?;
    assert_eq!(panel_outputs(&clicked), [(surface_1()?, None)]);
    Ok(())
}
