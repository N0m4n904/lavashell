// SPDX-License-Identifier: GPL-3.0-only
use super::*;
use crate::geometry::Axis;
use crate::local::LocalReport;
use crate::platform::{DOUBLE_PRESS, SLOP};
use crate::ui::PointerButton;
use crate::view::fixture::input_time_at_millis;
use crate::view::press_window_region;
use crate::window::{
    DragRegionPress, ResizeEdge, WindowCapabilities, WindowControl, WindowGrab, WindowRegion,
    WindowRegionPress, WindowRequest, WindowRequestQueue, WindowState,
};
use lavashell_enum_values::FlagSet;
use std::time::Duration;

const REPORTED_DOUBLE_PRESS: Duration = Duration::from_millis(400);
const REPORTED_SLOP: Dp = Dp::new(6.0);
const MOVES: Option<WindowRegionPress> = Some(WindowRegionPress::Grab(WindowGrab::Move));
const HELD: Option<WindowRegionPress> = Some(WindowRegionPress::HeldForMove);
const REQUESTED: Option<WindowRegionPress> = Some(WindowRegionPress::Requested);

fn at(x: i32, y: i32) -> Point {
    Point::new(x.dp(), y.dp())
}

fn in_bar() -> Point {
    at(100, 20)
}

fn on_button() -> Point {
    at(220, 20)
}

fn below_bar() -> Point {
    at(100, 60)
}

fn window_offering(capabilities: WindowCapabilities) -> WindowState {
    WindowState {
        capabilities,
        ..WindowState::default()
    }
}

fn offering_all() -> WindowState {
    window_offering(WindowCapabilities::all())
}

struct TitleBar {
    view: View,
    requests: WindowRequestQueue,
    time: Duration,
}

fn bar_region() -> Modifier {
    (Modifier::new().fill_max_width()).window_region(WindowRegion::Drag)
}

impl TitleBar {
    fn new(window: WindowState) -> Result<Self, TestError> {
        Self::composed(window, |ui| {
            ui.layout(Axis::Horizontal, bar_region(), |ui| {
                ui.spacer(200.dp(), 40.dp(), Modifier::new());
                ui.spacer(40.dp(), 40.dp(), Modifier::new().on_activate(|_| {}));
            });
        })
    }

    fn composed(
        window: WindowState,
        compose: impl FnMut(&mut Ui) + 'static,
    ) -> Result<Self, TestError> {
        let mut view = View::new(crate::platform::fixture::facts(), compose);
        LocalReport::value(&DOUBLE_PRESS, REPORTED_DOUBLE_PRESS).provide_to(&view);
        LocalReport::value(&SLOP, Some(REPORTED_SLOP)).provide_to(&view);
        let requests = WindowRequestQueue::default();
        view.provide_window(requests.handle(window, None));
        advance(&mut Scene::default(), &mut view, WINDOW_SIZE, 0)?;
        Ok(Self {
            view,
            requests,
            time: Duration::from_secs(1),
        })
    }

    fn report(&self, press: DragRegionPress, control: Option<WindowControl>) {
        LocalReport::value(press.control(), control).provide_to(&self.view);
    }

    fn change_window(&self, window: WindowState) {
        self.view.provide_window(self.requests.handle(window, None));
    }

    fn press_after(
        &mut self,
        wait: Duration,
        button: PointerButton,
        at: Point,
    ) -> Option<WindowRegionPress> {
        self.time += wait;
        press_window_region(&mut self.view, at, button, InputTime(self.time))
    }

    fn primary_after(&mut self, wait: Duration, at: Point) -> Option<WindowRegionPress> {
        self.press_after(wait, PointerButton::Primary, at)
    }

    fn press_once(&mut self, button: PointerButton) -> Option<WindowRegionPress> {
        self.press_after(REPORTED_DOUBLE_PRESS * 2, button, in_bar())
    }

    fn double_press(&mut self) -> [Option<WindowRegionPress>; 2] {
        [
            self.primary_after(REPORTED_DOUBLE_PRESS * 2, in_bar()),
            self.primary_after(soon(), in_bar()),
        ]
    }
}

fn soon() -> Duration {
    REPORTED_DOUBLE_PRESS / 4
}

fn just_before(time: Duration) -> Duration {
    time.saturating_sub(Duration::from_millis(1))
}

#[test]
fn a_primary_press_on_a_drag_region_holds_the_window_without_moving_it() -> TestResult {
    let mut bar = TitleBar::new(offering_all())?;
    assert_eq!(bar.press_once(PointerButton::Primary), HELD);
    assert_eq!(bar.requests.take(), []);
    Ok(())
}

#[test]
fn a_held_press_moves_the_window_once_the_pointer_leaves_the_double_press_reach() -> TestResult {
    let mut bar = TitleBar::new(offering_all())?;
    let held = in_bar();
    assert_eq!(bar.press_once(PointerButton::Primary), HELD);
    bar.view
        .input(InputEvent::Move(Point::new(held.x + REPORTED_SLOP, held.y)));
    assert_eq!(bar.requests.take(), []);
    bar.view.input(InputEvent::Move(Point::new(
        held.x + REPORTED_SLOP + 0.5.dp(),
        held.y,
    )));
    assert_eq!(bar.requests.take(), [WindowRequest::BeginMove]);
    bar.view.input(InputEvent::Move(Point::new(
        held.x + REPORTED_SLOP * 2.0,
        held.y,
    )));
    assert_eq!(bar.requests.take(), []);
    Ok(())
}

#[test]
fn a_held_press_that_ends_before_the_pointer_leaves_the_double_press_reach_moves_nothing()
-> TestResult {
    let beyond_reach = Point::new(in_bar().x + REPORTED_SLOP * 2.0, in_bar().y);
    let mut bar = TitleBar::new(offering_all())?;
    for end in [InputEvent::Release(in_bar()), InputEvent::Leave] {
        assert_eq!(bar.press_once(PointerButton::Primary), HELD);
        bar.view.input(end);
        bar.view.input(InputEvent::Move(beyond_reach));
        assert_eq!(bar.requests.take(), []);
    }
    Ok(())
}

#[test]
fn a_second_primary_press_sooner_than_the_double_press_time_toggles_maximize() -> TestResult {
    let mut bar = TitleBar::new(offering_all())?;
    assert_eq!(bar.primary_after(Duration::ZERO, in_bar()), HELD);
    let second = bar.primary_after(just_before(REPORTED_DOUBLE_PRESS), in_bar());
    assert_eq!(second, REQUESTED);
    assert_eq!(bar.requests.take(), [WindowRequest::SetMaximized(true)]);
    bar.change_window(WindowState {
        maximized: true,
        ..offering_all()
    });
    assert_eq!(bar.double_press(), [HELD, REQUESTED]);
    assert_eq!(bar.requests.take(), [WindowRequest::SetMaximized(false)]);
    Ok(())
}

#[test]
fn a_second_press_once_the_double_press_time_has_passed_holds_the_window_again() -> TestResult {
    let mut bar = TitleBar::new(offering_all())?;
    assert_eq!(bar.primary_after(Duration::ZERO, in_bar()), HELD);
    assert_eq!(bar.primary_after(REPORTED_DOUBLE_PRESS, in_bar()), HELD);
    assert_eq!(bar.requests.take(), []);
    Ok(())
}

#[test]
fn a_second_press_farther_than_the_slop_from_the_first_holds_the_window_again() -> TestResult {
    let mut bar = TitleBar::new(offering_all())?;
    let first = in_bar();
    let within_slop = Point::new(first.x + REPORTED_SLOP, first.y);
    let beyond_slop = Point::new(within_slop.x + 0.5.dp(), first.y);
    assert_eq!(bar.primary_after(Duration::ZERO, first), HELD);
    assert_eq!(bar.primary_after(soon(), beyond_slop), HELD);
    assert_eq!(bar.requests.take(), []);
    assert_eq!(bar.primary_after(REPORTED_DOUBLE_PRESS, first), HELD);
    assert_eq!(bar.primary_after(soon(), within_slop), REQUESTED);
    assert_eq!(bar.requests.take(), [WindowRequest::SetMaximized(true)]);
    Ok(())
}

#[test]
fn a_second_press_stamped_before_the_first_holds_the_window_again() -> TestResult {
    let mut bar = TitleBar::new(offering_all())?;
    let earlier = InputTime(bar.time);
    assert_eq!(bar.primary_after(soon(), in_bar()), HELD);
    let second = press_window_region(&mut bar.view, in_bar(), PointerButton::Primary, earlier);
    assert_eq!(second, HELD);
    assert_eq!(bar.requests.take(), []);
    Ok(())
}

#[test]
fn a_pointer_moving_farther_than_the_slop_from_the_first_press_breaks_the_pair() -> TestResult {
    let mut bar = TitleBar::new(offering_all())?;
    let first = in_bar();
    let within_slop = Point::new(first.x, first.y + REPORTED_SLOP);
    let beyond_slop = Point::new(first.x, within_slop.y + 0.5.dp());
    assert_eq!(bar.primary_after(Duration::ZERO, first), HELD);
    bar.view.input(InputEvent::Move(within_slop));
    assert_eq!(bar.primary_after(soon(), first), REQUESTED);
    assert_eq!(bar.requests.take(), [WindowRequest::SetMaximized(true)]);
    assert_eq!(bar.primary_after(REPORTED_DOUBLE_PRESS, first), HELD);
    bar.view.input(InputEvent::Release(first));
    bar.view.input(InputEvent::Move(beyond_slop));
    bar.view.input(InputEvent::Move(first));
    assert_eq!(bar.primary_after(soon(), first), HELD);
    assert_eq!(bar.requests.take(), []);
    Ok(())
}

#[test]
fn a_third_quick_press_starts_a_new_pair_instead_of_a_second_double_press() -> TestResult {
    let mut bar = TitleBar::new(offering_all())?;
    let presses =
        [Duration::ZERO, soon(), soon(), soon()].map(|wait| bar.primary_after(wait, in_bar()));
    assert_eq!(presses, [HELD, REQUESTED, HELD, REQUESTED]);
    let maximize = WindowRequest::SetMaximized(true);
    assert_eq!(bar.requests.take(), [maximize, maximize]);
    Ok(())
}

#[test]
fn the_host_reported_double_press_time_decides_which_presses_pair() -> TestResult {
    let mut bar = TitleBar::new(offering_all())?;
    let shorter = soon() / 2;
    LocalReport::value(&DOUBLE_PRESS, shorter).provide_to(&bar.view);
    assert_eq!(bar.double_press(), [HELD, HELD]);
    LocalReport::withdrawn(&DOUBLE_PRESS).provide_to(&bar.view);
    LocalReport::value(&DOUBLE_PRESS, REPORTED_DOUBLE_PRESS).provide_to(&bar.view);
    assert_eq!(bar.double_press(), [HELD, REQUESTED]);
    Ok(())
}

#[test]
fn a_double_press_does_the_control_the_host_reports_for_it() -> TestResult {
    let window = WindowState {
        fullscreen: true,
        ..offering_all()
    };
    let cases = [
        (WindowControl::Minimize, [WindowRequest::Minimize]),
        (
            WindowControl::WindowMenu,
            [WindowRequest::ShowMenu(in_bar())],
        ),
        (
            WindowControl::Fullscreen,
            [WindowRequest::SetFullscreen(false)],
        ),
    ];
    for (control, requested) in cases {
        let mut bar = TitleBar::new(window)?;
        bar.report(DragRegionPress::DoublePress, Some(control));
        assert_eq!(bar.double_press(), [HELD, REQUESTED], "{control:?}");
        assert_eq!(bar.requests.take(), requested, "{control:?}");
    }
    Ok(())
}

#[test]
fn a_double_press_without_a_control_or_with_one_that_needs_an_edge_holds_the_window_again()
-> TestResult {
    let cases = [
        (None, HELD),
        (Some(WindowControl::Move), MOVES),
        (Some(WindowControl::Resize), HELD),
    ];
    for (control, second) in cases {
        let mut bar = TitleBar::new(offering_all())?;
        bar.report(DragRegionPress::DoublePress, control);
        assert_eq!(bar.double_press(), [HELD, second], "{control:?}");
        assert_eq!(bar.requests.take(), [], "{control:?}");
    }
    Ok(())
}

#[test]
fn a_secondary_press_opens_the_window_menu_at_the_press_unless_the_host_reports_otherwise()
-> TestResult {
    let mut bar = TitleBar::new(offering_all())?;
    assert_eq!(bar.press_once(PointerButton::Secondary), REQUESTED);
    assert_eq!(bar.requests.take(), [WindowRequest::ShowMenu(in_bar())]);
    let reported = [
        (WindowControl::Maximize, WindowRequest::SetMaximized(true)),
        (WindowControl::Minimize, WindowRequest::Minimize),
    ];
    for (control, requested) in reported {
        bar.report(DragRegionPress::Secondary, Some(control));
        assert_eq!(bar.press_once(PointerButton::Secondary), REQUESTED);
        assert_eq!(bar.requests.take(), [requested]);
    }
    bar.report(DragRegionPress::Secondary, None);
    assert_eq!(bar.press_once(PointerButton::Secondary), None);
    assert_eq!(bar.requests.take(), []);
    Ok(())
}

#[test]
fn a_tertiary_press_does_nothing_unless_the_host_reports_a_control_for_it() -> TestResult {
    let mut bar = TitleBar::new(offering_all())?;
    assert_eq!(bar.press_once(PointerButton::Tertiary), None);
    assert_eq!(bar.requests.take(), []);
    let reported = [
        (WindowControl::Minimize, WindowRequest::Minimize),
        (WindowControl::Maximize, WindowRequest::SetMaximized(true)),
        (WindowControl::WindowMenu, WindowRequest::ShowMenu(in_bar())),
    ];
    for (control, requested) in reported {
        bar.report(DragRegionPress::Tertiary, Some(control));
        assert_eq!(bar.press_once(PointerButton::Tertiary), REQUESTED);
        assert_eq!(bar.requests.take(), [requested]);
    }
    bar.report(DragRegionPress::Tertiary, Some(WindowControl::Move));
    assert_eq!(bar.press_once(PointerButton::Tertiary), MOVES);
    Ok(())
}

#[test]
fn other_buttons_do_nothing_on_a_drag_region() -> TestResult {
    let mut bar = TitleBar::new(offering_all())?;
    assert_eq!(bar.press_once(PointerButton::Other), None);
    assert_eq!(bar.requests.take(), []);
    Ok(())
}

#[test]
fn a_press_whose_control_the_window_does_not_offer_does_nothing() -> TestResult {
    let only_move = window_offering(WindowCapabilities::new([WindowControl::Move]));
    let mut bar = TitleBar::new(only_move)?;
    bar.report(DragRegionPress::Tertiary, Some(WindowControl::Minimize));
    assert_eq!(bar.double_press(), [HELD, HELD]);
    assert_eq!(bar.press_once(PointerButton::Secondary), None);
    assert_eq!(bar.press_once(PointerButton::Tertiary), None);
    assert_eq!(bar.requests.take(), []);
    Ok(())
}

#[test]
fn a_window_that_cannot_move_still_maximizes_on_a_double_press() -> TestResult {
    let only_maximize = window_offering(WindowCapabilities::new([WindowControl::Maximize]));
    let mut bar = TitleBar::new(only_maximize)?;
    assert_eq!(bar.double_press(), [None, REQUESTED]);
    assert_eq!(bar.requests.take(), [WindowRequest::SetMaximized(true)]);
    Ok(())
}

#[test]
fn a_press_on_a_node_over_the_drag_region_is_left_to_the_node_and_breaks_a_pair() -> TestResult {
    let mut bar = TitleBar::new(offering_all())?;
    for button in [PointerButton::Primary, PointerButton::Secondary] {
        assert_eq!(bar.press_after(soon(), button, on_button()), None);
    }
    assert_eq!(bar.primary_after(soon(), on_button()), None);
    assert_eq!(bar.requests.take(), []);
    assert_eq!(bar.primary_after(REPORTED_DOUBLE_PRESS, in_bar()), HELD);
    assert_eq!(bar.primary_after(Duration::ZERO, on_button()), None);
    assert_eq!(bar.primary_after(Duration::ZERO, in_bar()), HELD);
    assert_eq!(bar.primary_after(Duration::ZERO, below_bar()), None);
    assert_eq!(bar.primary_after(Duration::ZERO, in_bar()), HELD);
    assert_eq!(bar.requests.take(), []);
    Ok(())
}

#[test]
fn a_press_of_another_button_between_two_primary_presses_breaks_the_pair() -> TestResult {
    let mut bar = TitleBar::new(offering_all())?;
    bar.report(DragRegionPress::Secondary, None);
    assert_eq!(bar.primary_after(Duration::ZERO, in_bar()), HELD);
    let between = bar.press_after(Duration::ZERO, PointerButton::Secondary, in_bar());
    assert_eq!(between, None);
    assert_eq!(bar.primary_after(Duration::ZERO, in_bar()), HELD);
    assert_eq!(bar.requests.take(), []);
    Ok(())
}

#[test]
fn while_a_modal_is_open_presses_on_a_drag_region_below_it_do_nothing() -> TestResult {
    let open = State::new(false);
    let modal = open.clone();
    let mut bar = TitleBar::composed(offering_all(), move |ui| {
        ui.layout(Axis::Vertical, Modifier::new(), |ui| {
            ui.spacer(200.dp(), 40.dp(), bar_region());
            if modal.get() {
                ui.spacer(40.dp(), 40.dp(), Modifier::new().modal());
            }
        });
    })?;
    bar.report(DragRegionPress::Tertiary, Some(WindowControl::Minimize));
    assert_eq!(bar.double_press(), [HELD, REQUESTED]);
    assert_eq!(bar.requests.take(), [WindowRequest::SetMaximized(true)]);
    open.set(true);
    advance(&mut Scene::default(), &mut bar.view, WINDOW_SIZE, 16)?;
    assert_eq!(bar.double_press(), [None, None]);
    for button in [PointerButton::Secondary, PointerButton::Tertiary] {
        assert_eq!(bar.press_once(button), None);
    }
    assert_eq!(bar.requests.take(), []);
    Ok(())
}

#[test]
fn a_press_in_a_view_without_a_window_does_nothing() -> TestResult {
    let mut view = View::new(crate::platform::fixture::facts(), |ui| {
        let region = Modifier::new().window_region(WindowRegion::Drag);
        ui.spacer(40.dp(), 40.dp(), region);
    });
    advance(&mut Scene::default(), &mut view, WINDOW_SIZE, 0)?;
    for button in [PointerButton::Primary, PointerButton::Secondary] {
        let press = press_window_region(&mut view, at(20, 20), button, input_time_at_millis(0));
        assert_eq!(press, None);
    }
    Ok(())
}

#[test]
fn a_secondary_press_in_the_margin_of_the_window_frame_does_nothing() -> TestResult {
    let mut view = View::new(crate::platform::fixture::facts(), |ui| {
        let frame = Modifier::new().fill_max_width().fill_max_height();
        let frame = frame.padding(8.dp()).window_region(WindowRegion::Frame);
        ui.spacer(Dp::ZERO, Dp::ZERO, frame);
    });
    let requests = WindowRequestQueue::default();
    view.provide_window(requests.handle(offering_all(), None));
    advance(&mut Scene::default(), &mut view, WINDOW_SIZE, 0)?;
    let margin = at(2, 150);
    let time = input_time_at_millis(0);
    let secondary = press_window_region(&mut view, margin, PointerButton::Secondary, time);
    assert_eq!(secondary, None);
    let primary = press_window_region(&mut view, margin, PointerButton::Primary, time);
    let left = Some(WindowRegionPress::Grab(WindowGrab::Resize(
        ResizeEdge::Left,
    )));
    assert_eq!(primary, left);
    assert_eq!(requests.take(), []);
    Ok(())
}
