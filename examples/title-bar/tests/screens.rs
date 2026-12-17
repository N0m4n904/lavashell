// SPDX-License-Identifier: GPL-3.0-only
#![forbid(unsafe_code)]
use lavashell::prelude::*;
use lavashell_core::ui::PointerButton;
use lavashell_core::view::press_window_region;
use lavashell_core::window::{WindowGrab, WindowRegionPress, WindowRequestQueue};
use lavashell_example_recordings::testing::{control, interaction, node, press_and_release};
use lavashell_example_recordings::{Start, Steps, at_rest, capture_path, write_first_frames};
use lavashell_example_support::{Theme, ThemeChoice, default_app};
use lavashell_title_bar::{INITIAL_SIZE, Tag, WindowButton, app, copy};
use std::cell::RefCell;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::Duration;

#[derive(Debug, thiserror::Error)]
enum Error {
    #[error(transparent)]
    TitleBar(#[from] lavashell_title_bar::Error),
    #[error(transparent)]
    Example(#[from] lavashell_example_support::Error),
    #[error(transparent)]
    Recording(#[from] lavashell_example_recordings::Error),
    #[error("the view shows a window without bounds")]
    NoWindowBounds,
}

type Play = Steps<Fixture, PathBuf, Error>;

#[derive(Clone)]
struct Fixture {
    queue: Rc<WindowRequestQueue>,
    refusals: Rc<RefCell<Vec<WindowRequestRefusal>>>,
    theme: Theme,
}

fn start() -> Result<(Fixture, Play), Error> {
    let fixture = Fixture {
        queue: Rc::default(),
        refusals: Rc::default(),
        theme: Theme::new(ThemeChoice::System)?,
    };
    let play = Play::new(fixture.clone());
    Ok((fixture, play))
}

fn mark_in_light_and_dark(play: &mut Play, name: &str) {
    let captures = Path::new(env!("CARGO_TARGET_TMPDIR")).join("title-bar");
    play.push(Start::at_rest(), |view, _, _| {
        view.input(InputEvent::Leave);
        Ok(())
    });
    for choice in [ThemeChoice::Light, ThemeChoice::Dark] {
        play.push(Start::at_rest(), move |_, _, fixture| {
            fixture.theme.choose(choice);
            Ok(())
        });
        let capture = capture_path(captures.join(choice.spelling()), name);
        play.mark(Start::at_rest(), capture);
    }
}

fn record(fixture: &Fixture, play: Play) -> Result<(), Error> {
    let refusals = Rc::clone(&fixture.refusals);
    let report = move |refusal| refusals.borrow_mut().push(refusal);
    let app = app(default_app()?, &fixture.theme, INITIAL_SIZE, report)?;
    Ok(write_first_frames(play.play(app, Density::ONE)?)?)
}

fn offering_everything() -> WindowState {
    WindowState {
        capabilities: WindowCapabilities::all(),
        ..WindowState::default()
    }
}

fn provide(play: &mut Play, state: WindowState) {
    play.push(Start::at_rest(), move |view, _, fixture| {
        view.provide_window(fixture.queue.handle(state, None));
        Ok(())
    });
}

fn showing(button: WindowButton) -> Start {
    Start::when(move |view| at_rest(view) && view.bounds_of(&button).is_some())
}

fn press(play: &mut Play, button: WindowButton) {
    play.push(Start::at_rest(), move |view, _, _| {
        Ok(press_and_release(view, button)?)
    });
}

fn expect_requests(play: &mut Play, requests: Vec<WindowRequest>) {
    play.check(Start::at_rest(), move |_, _, fixture| {
        assert_eq!(fixture.queue.take(), requests);
        Ok(())
    });
}

fn shown_buttons(view: &View) -> Vec<WindowButton> {
    (WindowButton::ALL.into_iter())
        .filter(|button| view.bounds_of(button).is_some())
        .collect()
}

fn near(edge: ResizeEdge, size: Size) -> Point {
    let (west, middle, east) = (1.dp(), size.width / 2.0, size.width - 1.dp());
    let (north, centre, south) = (1.dp(), size.height / 2.0, size.height - 1.dp());
    let (x, y) = match edge {
        ResizeEdge::TopLeft => (west, north),
        ResizeEdge::Top => (middle, north),
        ResizeEdge::TopRight => (east, north),
        ResizeEdge::Right => (east, centre),
        ResizeEdge::BottomRight => (east, south),
        ResizeEdge::Bottom => (middle, south),
        ResizeEdge::BottomLeft => (west, south),
        ResizeEdge::Left => (west, centre),
    };
    Point::new(x, y)
}

fn grab_pressed_at(view: &mut View, at: Point) -> Option<WindowGrab> {
    match press_window_region(view, at, PointerButton::Primary, InputTime(Duration::ZERO)) {
        Some(WindowRegionPress::Grab(grab)) => Some(grab),
        Some(WindowRegionPress::HeldForMove) => Some(WindowGrab::Move),
        Some(WindowRegionPress::Requested | WindowRegionPress::Intercepted) | None => None,
    }
}

fn resize_edges(view: &mut View, size: Size) -> Vec<ResizeEdge> {
    (ResizeEdge::ALL.into_iter())
        .filter(|&edge| grab_pressed_at(view, near(edge, size)) == Some(WindowGrab::Resize(edge)))
        .collect()
}

fn expect_buttons(play: &mut Play, start: Start, buttons: Vec<WindowButton>) {
    play.check(start, move |view, _, _| {
        assert_eq!(shown_buttons(view), buttons);
        Ok(())
    });
}

fn expect_shown(play: &mut Play, start: Start, buttons: Vec<WindowButton>, edges: Vec<ResizeEdge>) {
    play.push(start, move |view, viewport, _| {
        assert_eq!(shown_buttons(view), buttons);
        assert_eq!(resize_edges(view, viewport.size), edges);
        Ok(())
    });
}

#[test]
fn the_title_bar_and_the_frame_follow_the_state_the_window_reports() -> Result<(), Error> {
    let (fixture, mut play) = start()?;
    let floating = vec![
        WindowButton::Minimize,
        WindowButton::Maximize,
        WindowButton::EnterFullscreen,
    ];
    expect_shown(
        &mut play,
        Start::at_rest(),
        floating.clone(),
        ResizeEdge::ALL.to_vec(),
    );
    mark_in_light_and_dark(&mut play, "floating");
    press(&mut play, WindowButton::Maximize);
    let maximized = vec![
        WindowButton::Minimize,
        WindowButton::Restore,
        WindowButton::EnterFullscreen,
    ];
    expect_shown(
        &mut play,
        showing(WindowButton::Restore),
        maximized,
        Vec::new(),
    );
    mark_in_light_and_dark(&mut play, "maximized");
    press(&mut play, WindowButton::Restore);
    expect_shown(
        &mut play,
        showing(WindowButton::Maximize),
        floating,
        ResizeEdge::ALL.to_vec(),
    );
    press(&mut play, WindowButton::EnterFullscreen);
    let fullscreen = vec![
        WindowButton::Minimize,
        WindowButton::Maximize,
        WindowButton::LeaveFullscreen,
    ];
    expect_shown(
        &mut play,
        showing(WindowButton::LeaveFullscreen),
        fullscreen,
        Vec::new(),
    );
    mark_in_light_and_dark(&mut play, "fullscreen");
    record(&fixture, play)
}

#[test]
fn only_the_controls_the_window_offers_are_shown() -> Result<(), Error> {
    let (fixture, mut play) = start()?;
    let offered = WindowCapabilities::new([
        WindowControl::Minimize,
        WindowControl::Fullscreen,
        WindowControl::Move,
    ]);
    let state = WindowState {
        capabilities: offered,
        ..WindowState::default()
    };
    provide(&mut play, state);
    expect_buttons(
        &mut play,
        Start::at_rest(),
        vec![WindowButton::Minimize, WindowButton::EnterFullscreen],
    );
    mark_in_light_and_dark(&mut play, "some-controls-offered");
    provide(&mut play, WindowState::default());
    expect_buttons(&mut play, Start::at_rest(), Vec::new());
    mark_in_light_and_dark(&mut play, "no-controls-offered");
    record(&fixture, play)
}

#[test]
fn the_title_bar_drags_the_window_except_under_its_buttons() -> Result<(), Error> {
    let (fixture, mut play) = start()?;
    play.push(Start::at_rest(), |view, _, _| {
        let bar = control(view, Tag::TitleBar)?;
        let button = control(view, WindowButton::Minimize)?;
        assert_eq!(grab_pressed_at(view, bar.center()), Some(WindowGrab::Move));
        assert_eq!(grab_pressed_at(view, button.center()), None);
        Ok(())
    });
    record(&fixture, play)
}

#[test]
fn a_window_tiled_on_the_left_resizes_on_its_other_edges() -> Result<(), Error> {
    let (fixture, mut play) = start()?;
    let tiled = WindowState {
        tiled: Edges::new([Edge::Left]),
        ..offering_everything()
    };
    provide(&mut play, tiled);
    play.push(Start::at_rest(), |view, viewport, _| {
        let free = [
            ResizeEdge::Top,
            ResizeEdge::TopRight,
            ResizeEdge::Right,
            ResizeEdge::BottomRight,
            ResizeEdge::Bottom,
        ];
        assert_eq!(resize_edges(view, viewport.size), free);
        Ok(())
    });
    record(&fixture, play)
}

fn maximized() -> WindowState {
    WindowState {
        maximized: true,
        ..offering_everything()
    }
}

#[test]
fn a_press_on_a_control_sends_its_request_to_the_window() -> Result<(), Error> {
    let (fixture, mut play) = start()?;
    provide(&mut play, maximized());
    press(&mut play, WindowButton::Restore);
    expect_requests(&mut play, vec![WindowRequest::SetMaximized(false)]);
    let fullscreen = WindowState {
        fullscreen: true,
        ..offering_everything()
    };
    provide(&mut play, fullscreen);
    press(&mut play, WindowButton::LeaveFullscreen);
    expect_requests(&mut play, vec![WindowRequest::SetFullscreen(false)]);
    provide(&mut play, offering_everything());
    let requests = [
        (WindowButton::Minimize, WindowRequest::Minimize),
        (WindowButton::Maximize, WindowRequest::SetMaximized(true)),
        (
            WindowButton::EnterFullscreen,
            WindowRequest::SetFullscreen(true),
        ),
    ];
    for (button, request) in requests {
        press(&mut play, button);
        expect_requests(&mut play, vec![request]);
    }
    record(&fixture, play)
}

fn expect_focused_and_hovered(play: &mut Play, start: Start, button: WindowButton) {
    play.check(start, move |view, _, _| {
        let state = interaction(view, button)?;
        assert!(state.focus.focused, "{button:?} keeps the keyboard focus");
        assert!(
            state.pointer.is_hovered(),
            "{button:?} stays under the pointer"
        );
        Ok(())
    });
}

#[test]
fn a_button_shown_in_both_states_keeps_focus_and_hover_when_the_window_maximizes()
-> Result<(), Error> {
    let (fixture, mut play) = start()?;
    play.push(Start::at_rest(), |view, _, _| {
        let target = node(view, &Role::Button, copy(WindowButton::Minimize.name()))?.id;
        let focus = view.accessibility_action(ActionRequest {
            target,
            action: AccessibilityAction::Focus,
        });
        assert_eq!(focus, Ok(ActionOutcome::Performed));
        let minimize = control(view, WindowButton::Minimize)?;
        view.input(InputEvent::Move(minimize.center()));
        Ok(())
    });
    expect_focused_and_hovered(&mut play, Start::at_rest(), WindowButton::Minimize);
    provide(&mut play, maximized());
    expect_focused_and_hovered(
        &mut play,
        showing(WindowButton::Restore),
        WindowButton::Minimize,
    );
    record(&fixture, play)
}

#[test]
fn a_press_while_the_window_closes_sends_and_reports_nothing() -> Result<(), Error> {
    let (fixture, mut play) = start()?;
    play.push(Start::at_rest(), |view, _, _| {
        let dropped_queue = WindowRequestQueue::default();
        view.provide_window(dropped_queue.handle(maximized(), None));
        Ok(())
    });
    press(&mut play, WindowButton::Restore);
    play.check(Start::at_rest(), |_, _, fixture| {
        assert_eq!(fixture.queue.take(), []);
        assert_eq!(fixture.refusals.take(), []);
        Ok(())
    });
    provide(&mut play, offering_everything());
    press(&mut play, WindowButton::Maximize);
    expect_requests(&mut play, vec![WindowRequest::SetMaximized(true)]);
    record(&fixture, play)
}

fn margins_around(bounds: Rect, view: Size) -> Insets {
    let end = bounds.bottom_right();
    Insets {
        top: bounds.y,
        right: view.width - end.x,
        bottom: view.height - end.y,
        left: bounds.x,
    }
}

fn expect_margins_on(play: &mut Play, start: Start, edges: Vec<Edge>) {
    play.check(start, move |view, viewport, _| {
        let bounds = view.window_bounds().ok_or(Error::NoWindowBounds)?;
        let margins = margins_around(bounds, viewport.size);
        let margin = |edge| match edge {
            Edge::Top => margins.top,
            Edge::Right => margins.right,
            Edge::Bottom => margins.bottom,
            Edge::Left => margins.left,
        };
        let widths: Vec<Dp> = edges.iter().map(|&edge| margin(edge)).collect();
        let first = widths.first().copied();
        assert!((widths.iter()).all(|&width| width > Dp::ZERO && Some(width) == first));
        let without = Edge::ALL.into_iter().filter(|edge| !edges.contains(edge));
        assert!(without.map(margin).all(|width| width == Dp::ZERO));
        Ok(())
    });
}

#[test]
fn the_window_bounds_leave_out_the_resize_margin_on_each_edge_that_resizes() -> Result<(), Error> {
    let (fixture, mut play) = start()?;
    provide(&mut play, offering_everything());
    expect_margins_on(&mut play, Start::at_rest(), Edge::ALL.to_vec());
    play.push(Start::at_rest(), |view, viewport, _| {
        let bounds = view.window_bounds().ok_or(Error::NoWindowBounds)?;
        let middle = viewport.size.height / 2.0;
        let outside = Point::new(bounds.x - 1.dp(), middle);
        let inside = Point::new(bounds.x + 1.dp(), middle);
        let left = Some(WindowGrab::Resize(ResizeEdge::Left));
        assert_eq!(grab_pressed_at(view, outside), left);
        assert_ne!(grab_pressed_at(view, inside), left);
        Ok(())
    });
    let tiled = WindowState {
        tiled: Edges::new([Edge::Left]),
        ..offering_everything()
    };
    provide(&mut play, tiled);
    let free = vec![Edge::Top, Edge::Right, Edge::Bottom];
    expect_margins_on(&mut play, Start::at_rest(), free);
    provide(&mut play, maximized());
    expect_margins_on(&mut play, showing(WindowButton::Restore), Vec::new());
    let fixed = WindowState {
        capabilities: WindowCapabilities::new([WindowControl::Move]),
        ..WindowState::default()
    };
    provide(&mut play, fixed);
    expect_margins_on(&mut play, Start::at_rest(), Vec::new());
    record(&fixture, play)
}
