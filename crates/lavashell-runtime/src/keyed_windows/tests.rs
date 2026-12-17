// SPDX-License-Identifier: GPL-3.0-only
use super::*;
use crate::test_error::TestResult;
use lavashell_core::reactive::State;
use lavashell_ids::IdsExhausted;
use lavashell_test_fixtures::issued_surface_id;

fn keys(open: &[&'static str]) -> BTreeSet<&'static str> {
    open.iter().copied().collect()
}

fn windows_for(keys: &State<BTreeSet<&'static str>>) -> KeyedWindows {
    let mut windows = KeyedWindows::default();
    add_set(&mut windows, keys);
    windows
}

fn add_set(windows: &mut KeyedWindows, keys: &State<BTreeSet<&'static str>>) {
    let keys = keys.clone();
    windows.add(
        move || keys.get(),
        |key: &&str| {
            let window = Window::new(*key, "test.keyed");
            (window, ViewDefinition::new(|_| {}))
        },
    );
}

struct Changed {
    closed: Vec<SurfaceId>,
    opening: Vec<(OpeningTicket, String)>,
}

fn changes(windows: &mut KeyedWindows) -> Changed {
    let KeyedWindowChanges { closed, opening } = windows.changes();
    Changed {
        closed,
        opening: (opening.into_iter())
            .map(|opening| (opening.ticket, opening.window.title))
            .collect(),
    }
}

fn titles(changed: &Changed) -> Vec<&str> {
    changed
        .opening
        .iter()
        .map(|(_, title)| title.as_str())
        .collect()
}

fn open_all(windows: &mut KeyedWindows, first: u64) -> Result<Vec<SurfaceId>, IdsExhausted> {
    let changed = changes(windows);
    assert_eq!(changed.closed, []);
    (changed.opening.into_iter().zip(first..))
        .map(|((ticket, _), number)| {
            let surface = issued_surface_id(number)?;
            windows.opened(ticket, surface);
            Ok(surface)
        })
        .collect()
}

#[test]
fn a_window_opens_once_for_every_key() -> TestResult {
    let open = State::new(keys(&["terminal", "files"]));
    let mut windows = windows_for(&open);
    let changed = changes(&mut windows);
    assert_eq!(titles(&changed), ["files", "terminal"]);
    for ((ticket, _), number) in changed.opening.into_iter().zip(0..) {
        windows.opened(ticket, issued_surface_id(number)?);
    }
    let unchanged = changes(&mut windows);
    assert_eq!(titles(&unchanged), Vec::<&str>::new());
    assert_eq!(unchanged.closed, []);
    Ok(())
}

#[test]
fn a_key_that_arrives_later_opens_its_window_beside_the_others() -> TestResult {
    let open = State::new(keys(&["terminal"]));
    let mut windows = windows_for(&open);
    assert_eq!(open_all(&mut windows, 0)?, [issued_surface_id(0)?]);
    open.set(keys(&["terminal", "browser"]));
    let changed = changes(&mut windows);
    assert_eq!(titles(&changed), ["browser"]);
    assert_eq!(changed.closed, []);
    Ok(())
}

#[test]
fn a_key_that_leaves_closes_its_window() -> TestResult {
    let open = State::new(keys(&["terminal", "files"]));
    let mut windows = windows_for(&open);
    let (files, terminal) = (issued_surface_id(0)?, issued_surface_id(1)?);
    assert_eq!(open_all(&mut windows, 0)?, [files, terminal]);
    open.set(keys(&["files"]));
    let changed = changes(&mut windows);
    assert_eq!(changed.closed, [terminal]);
    assert_eq!(titles(&changed), Vec::<&str>::new());
    open.set(keys(&[]));
    assert_eq!(changes(&mut windows).closed, [files]);
    Ok(())
}

#[test]
fn a_window_closed_from_outside_stays_closed_until_its_key_returns() -> TestResult {
    let open = State::new(keys(&["terminal"]));
    let mut windows = windows_for(&open);
    let terminal = issued_surface_id(0)?;
    assert_eq!(open_all(&mut windows, 0)?, [terminal]);
    windows.forget_surface(terminal);
    let changed = changes(&mut windows);
    assert_eq!(titles(&changed), Vec::<&str>::new());
    assert_eq!(changed.closed, []);
    open.set(keys(&[]));
    assert_eq!(changes(&mut windows).closed, []);
    open.set(keys(&["terminal"]));
    assert_eq!(titles(&changes(&mut windows)), ["terminal"]);
    Ok(())
}

#[test]
fn a_refused_window_stays_closed_until_its_key_returns() {
    let open = State::new(keys(&["terminal"]));
    let mut windows = windows_for(&open);
    let changed = changes(&mut windows);
    for (ticket, _) in changed.opening {
        windows.refused(ticket);
    }
    assert_eq!(titles(&changes(&mut windows)), Vec::<&str>::new());
    open.set(keys(&[]));
    assert_eq!(changes(&mut windows).closed, []);
    open.set(keys(&["terminal"]));
    assert_eq!(titles(&changes(&mut windows)), ["terminal"]);
}

#[test]
fn each_set_settles_its_own_windows() -> TestResult {
    let frames = State::new(keys(&["terminal"]));
    let docks = State::new(keys(&["terminal"]));
    let mut windows = windows_for(&frames);
    add_set(&mut windows, &docks);
    let (frame, dock) = (issued_surface_id(0)?, issued_surface_id(1)?);
    assert_eq!(open_all(&mut windows, 0)?, [frame, dock]);
    frames.set(keys(&[]));
    assert_eq!(changes(&mut windows).closed, [frame]);
    docks.set(keys(&[]));
    assert_eq!(changes(&mut windows).closed, [dock]);
    Ok(())
}

#[test]
fn a_surface_forgotten_elsewhere_leaves_the_keyed_windows_alone() -> TestResult {
    let open = State::new(keys(&["terminal"]));
    let mut windows = windows_for(&open);
    let terminal = issued_surface_id(0)?;
    assert_eq!(open_all(&mut windows, 0)?, [terminal]);
    windows.forget_surface(issued_surface_id(7)?);
    open.set(keys(&[]));
    assert_eq!(changes(&mut windows).closed, [terminal]);
    Ok(())
}
