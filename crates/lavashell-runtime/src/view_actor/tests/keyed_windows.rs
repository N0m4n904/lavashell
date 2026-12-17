// SPDX-License-Identifier: GPL-3.0-only
use super::*;
use crate::view_definition::ViewDefinition;
use lavashell_core::reactive::State;
use lavashell_core::units::Dp;
use std::collections::BTreeSet;

type OpenKeys = State<BTreeSet<&'static str>>;

fn keys(open: &[&'static str]) -> BTreeSet<&'static str> {
    open.iter().copied().collect()
}

fn views_for(open: &OpenKeys, width: impl Fn(&str) -> Dp + 'static) -> Result<Views, TestError> {
    let open = open.clone();
    let mut setup = runtime_setup(Vec::new());
    setup.keyed_windows.add(
        move || open.get(),
        move |key: &&str| {
            let window = Window::new(*key, "test.keyed").size(width(key), 40.dp());
            (window, ViewDefinition::new(|_| {}))
        },
    );
    Views::start(setup, Capability::ALL, host([]))
}

fn sized(_: &str) -> Dp {
    320.dp()
}

fn created_windows(requests: &[PlatformRequest]) -> Vec<(SurfaceId, String)> {
    (created(requests).into_iter())
        .filter_map(|(surface, spec)| match spec.role {
            Role::Window(window) => Some((surface, window.title)),
            Role::Panel(_) | Role::Lock { .. } => None,
        })
        .collect()
}

#[test]
fn a_key_that_arrives_opens_a_window_and_a_key_that_leaves_destroys_it() -> TestResult {
    let open = State::new(keys(&["terminal"]));
    let mut views = views_for(&open, sized)?;
    assert_eq!(
        created_windows(&views.step([])?),
        [(surface_0()?, "terminal".to_owned())]
    );
    open.set(keys(&["terminal", "files"]));
    assert_eq!(
        created_windows(&views.step([])?),
        [(surface_1()?, "files".to_owned())]
    );
    open.set(keys(&["files"]));
    assert_eq!(
        surface_requests(&views.step([])?),
        [SurfaceRequest::Destroy(surface_0()?)]
    );
    Ok(())
}

#[test]
fn the_run_goes_on_while_no_key_has_a_window() -> TestResult {
    let open = State::new(keys(&[]));
    let mut views = views_for(&open, sized)?;
    assert_eq!(surface_requests(&views.step([])?), []);
    assert!(!views.actor.finished());
    open.set(keys(&["terminal"]));
    assert_eq!(
        created_windows(&views.step([])?),
        [(surface_0()?, "terminal".to_owned())]
    );
    Ok(())
}

#[test]
fn a_window_the_host_closed_opens_again_only_when_its_key_returns() -> TestResult {
    let open = State::new(keys(&["terminal"]));
    let mut views = views_for(&open, sized)?;
    assert_eq!(
        created_windows(&views.step([])?),
        [(surface_0()?, "terminal".to_owned())]
    );
    assert_eq!(
        surface_requests(&views.step([closed(surface_0()?)])?),
        [SurfaceRequest::Destroy(surface_0()?)]
    );
    assert_eq!(surface_requests(&views.step([])?), []);
    assert!(!views.actor.finished());
    open.set(keys(&[]));
    assert_eq!(surface_requests(&views.step([])?), []);
    open.set(keys(&["terminal"]));
    assert_eq!(
        created_windows(&views.step([])?),
        [(surface_1()?, "terminal".to_owned())]
    );
    Ok(())
}

#[test]
fn a_window_of_a_size_that_is_not_above_zero_is_not_opened_and_the_others_are() -> TestResult {
    let open = State::new(keys(&["flat", "terminal"]));
    let mut views = views_for(&open, |key| if key == "flat" { Dp::ZERO } else { 320.dp() })?;
    assert_eq!(
        created_windows(&views.step([])?),
        [(surface_0()?, "terminal".to_owned())]
    );
    assert_eq!(surface_requests(&views.step([])?), []);
    Ok(())
}
