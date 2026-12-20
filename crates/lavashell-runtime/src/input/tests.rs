// SPDX-License-Identifier: GPL-3.0-only
use super::*;
use crate::surface_records::test_error::SurfaceRecordsTestError;
use crate::test_error::TestResult;
use crate::test_host::closed_hosted_views;
use crate::view_actor::ViewError;
use lavashell_core::FlagSet;
use lavashell_core::geometry::{Point, Size};
use lavashell_core::keyboard::{Key, Shortcut};
use lavashell_core::preferences::PreferenceOverrides;
use lavashell_core::prelude::Modifier;
use lavashell_core::ui::PointerPhase;
use lavashell_core::units::{Density, DpExt};
use lavashell_core::view::frame_into;
use lavashell_core::view::{Cursor, View};
use lavashell_core::window::{WindowCapabilities, WindowControl, WindowRegion, WindowState};
use lavashell_platform::{KeyAction, SurfaceEvent};
use lavashell_test_fixtures::{
    NoText, RecordedScene, WithoutFailures, input_time_at_millis, issued_surface_id,
};
use std::cell::{Cell, RefCell};
use std::rc::Rc;

const MOUSE: PointerDevice = PointerDevice(1);
const TABLET: PointerDevice = PointerDevice(2);
const KEYBOARD: KeyboardDevice = KeyboardDevice(3);
const SECOND_KEYBOARD: KeyboardDevice = KeyboardDevice(4);
const SERIAL: InputSerial = InputSerial(7);

fn route_all(
    router: &mut InputRouter,
    events: impl IntoIterator<Item = DeviceEvent>,
) -> Vec<RoutedInput> {
    (events.into_iter())
        .flat_map(|event| router.route(event))
        .collect()
}

fn at(x: i32, y: i32) -> Point {
    Point::new(x.dp(), y.dp())
}

fn by(pointer: PointerDevice, surface: SurfaceId, input: InputEvent) -> RoutedInput {
    RoutedInput::Input {
        surface,
        input,
        pointer: Some(pointer),
    }
}

fn enter(pointer: PointerDevice, surface: SurfaceId, at: Point) -> DeviceEvent {
    DeviceEvent::PointerEnter {
        pointer,
        surface,
        at,
    }
}

fn button(
    pointer: PointerDevice,
    button: PointerButton,
    state: PressState,
    at: Point,
) -> DeviceEvent {
    DeviceEvent::Button {
        pointer,
        button,
        state,
        at,
        time: pressed_at(),
        serial: SERIAL,
    }
}

fn pressed_at() -> InputTime {
    input_time_at_millis(40)
}

fn routed_press(
    pointer: PointerDevice,
    button: PointerButton,
    surface: SurfaceId,
    at: Point,
) -> RoutedInput {
    RoutedInput::Press {
        surface,
        press: PointerPress {
            pointer,
            serial: SERIAL,
        },
        button,
        at,
        time: pressed_at(),
    }
}

fn primary_press(pointer: PointerDevice, surface: SurfaceId, at: Point) -> RoutedInput {
    routed_press(pointer, PointerButton::Primary, surface, at)
}

fn key(key: Key, action: KeyAction) -> DeviceEvent {
    let stroke = KeyStroke {
        key: Some(key),
        text: None,
    };
    DeviceEvent::Key {
        keyboard: KEYBOARD,
        code: 0,
        stroke,
        action,
    }
}

fn focus(surface: Option<SurfaceId>) -> DeviceEvent {
    DeviceEvent::KeyboardFocus {
        keyboard: KEYBOARD,
        surface,
    }
}

#[test]
fn pointer_input_reaches_the_surface_under_the_pointer_at_the_position_of_each_event() -> TestResult
{
    let window = issued_surface_id(0)?;
    let mut router = InputRouter::new(None);
    let delta = at(0, 5);
    let received = route_all(
        &mut router,
        [
            enter(MOUSE, window, at(4, 2)),
            DeviceEvent::PointerMotion {
                pointer: MOUSE,
                at: at(6, 3),
            },
            button(MOUSE, PointerButton::Primary, PressState::Pressed, at(7, 3)),
            button(
                MOUSE,
                PointerButton::Primary,
                PressState::Released,
                at(8, 3),
            ),
            button(
                MOUSE,
                PointerButton::Secondary,
                PressState::Pressed,
                at(9, 3),
            ),
            button(
                MOUSE,
                PointerButton::Secondary,
                PressState::Released,
                at(9, 3),
            ),
            DeviceEvent::Axis {
                pointer: MOUSE,
                at: at(9, 4),
                delta,
            },
            DeviceEvent::PointerLeave { pointer: MOUSE },
            button(MOUSE, PointerButton::Primary, PressState::Pressed, at(9, 4)),
        ],
    );
    let scroll = InputEvent::Scroll {
        at: at(9, 4),
        delta,
    };
    let expected = [
        by(MOUSE, window, InputEvent::Move(at(4, 2))),
        by(MOUSE, window, InputEvent::Move(at(6, 3))),
        primary_press(MOUSE, window, at(7, 3)),
        by(MOUSE, window, InputEvent::Release(at(8, 3))),
        routed_press(MOUSE, PointerButton::Secondary, window, at(9, 3)),
        by(MOUSE, window, scroll),
        by(MOUSE, window, InputEvent::Leave),
    ];
    assert_eq!(received, expected);
    Ok(())
}

#[test]
fn a_pointer_that_takes_over_a_surface_cancels_the_interaction_of_the_pointer_before() -> TestResult
{
    let window = issued_surface_id(0)?;
    let mut router = InputRouter::new(None);
    let received = route_all(
        &mut router,
        [
            enter(MOUSE, window, at(1, 1)),
            button(MOUSE, PointerButton::Primary, PressState::Pressed, at(1, 1)),
            enter(TABLET, window, at(2, 2)),
            button(
                MOUSE,
                PointerButton::Primary,
                PressState::Released,
                at(1, 1),
            ),
            DeviceEvent::PointerLeave { pointer: MOUSE },
        ],
    );
    let expected = [
        by(MOUSE, window, InputEvent::Move(at(1, 1))),
        primary_press(MOUSE, window, at(1, 1)),
        RoutedInput::Cancel {
            surface: window,
            pointer: MOUSE,
        },
        by(TABLET, window, InputEvent::Move(at(2, 2))),
    ];
    assert_eq!(received, expected);
    assert_eq!(router.interacting_pointer(window), Some(TABLET));
    Ok(())
}

#[test]
fn a_press_of_another_button_takes_the_surface_over_and_its_release_is_not_routed() -> TestResult {
    let window = issued_surface_id(0)?;
    let mut router = InputRouter::new(None);
    let received = route_all(
        &mut router,
        [
            enter(MOUSE, window, at(1, 1)),
            enter(TABLET, window, at(2, 2)),
            button(MOUSE, PointerButton::Other, PressState::Pressed, at(1, 1)),
            button(MOUSE, PointerButton::Other, PressState::Released, at(1, 1)),
        ],
    );
    let expected = [
        by(MOUSE, window, InputEvent::Move(at(1, 1))),
        RoutedInput::Cancel {
            surface: window,
            pointer: MOUSE,
        },
        by(TABLET, window, InputEvent::Move(at(2, 2))),
        RoutedInput::Cancel {
            surface: window,
            pointer: TABLET,
        },
        routed_press(MOUSE, PointerButton::Other, window, at(1, 1)),
    ];
    assert_eq!(received, expected);
    assert_eq!(router.interacting_pointer(window), Some(MOUSE));
    Ok(())
}

#[test]
fn a_removed_pointer_cancels_its_interaction_with_every_surface() -> TestResult {
    let window = issued_surface_id(0)?;
    let panel = issued_surface_id(1)?;
    let mut router = InputRouter::new(None);
    let received = route_all(
        &mut router,
        [
            enter(MOUSE, window, at(1, 1)),
            DeviceEvent::PointerLeave { pointer: MOUSE },
            enter(MOUSE, panel, at(1, 1)),
        ],
    );
    assert_eq!(received.len(), 3);
    let removed = router.route(DeviceEvent::PointerRemoved(MOUSE));
    let cancel = |surface| RoutedInput::Cancel {
        surface,
        pointer: MOUSE,
    };
    assert_eq!(removed, [cancel(window), cancel(panel)]);
    assert_eq!(router.interacting_pointer(window), None);
    let motion = DeviceEvent::PointerMotion {
        pointer: MOUSE,
        at: at(2, 2),
    };
    assert_eq!(router.route(motion), []);
    Ok(())
}

#[test]
fn a_surface_remembers_the_last_press_of_any_button_until_its_pointer_goes() -> TestResult {
    let window = issued_surface_id(0)?;
    let panel = issued_surface_id(1)?;
    let mut router = InputRouter::new(None);
    let secondary = DeviceEvent::Button {
        pointer: TABLET,
        button: PointerButton::Secondary,
        state: PressState::Pressed,
        at: at(2, 2),
        time: pressed_at(),
        serial: InputSerial(8),
    };
    let _routed_input_is_not_needed = route_all(
        &mut router,
        [
            enter(MOUSE, window, at(1, 1)),
            button(MOUSE, PointerButton::Primary, PressState::Pressed, at(1, 1)),
            button(
                MOUSE,
                PointerButton::Primary,
                PressState::Released,
                at(1, 1),
            ),
            enter(TABLET, window, at(2, 2)),
            secondary,
            button(
                TABLET,
                PointerButton::Secondary,
                PressState::Released,
                at(2, 2),
            ),
        ],
    );
    let tablet_press = PointerPress {
        pointer: TABLET,
        serial: InputSerial(8),
    };
    assert_eq!(router.last_press(window), Some(tablet_press.into()));
    assert_eq!(router.last_press(panel), None);
    let _cancels_are_not_needed = router.route(DeviceEvent::PointerRemoved(TABLET));
    assert_eq!(router.last_press(window), None);
    Ok(())
}

#[test]
fn a_surface_remembers_only_a_press_over_it_and_forgets_it_with_the_surface() -> TestResult {
    let window = issued_surface_id(0)?;
    let mut router = InputRouter::new(None);
    let press = || {
        button(
            MOUSE,
            PointerButton::Secondary,
            PressState::Pressed,
            at(1, 1),
        )
    };
    let _routed_input_is_not_needed = route_all(
        &mut router,
        [
            enter(MOUSE, window, at(1, 1)),
            DeviceEvent::PointerLeave { pointer: MOUSE },
            press(),
        ],
    );
    assert_eq!(router.last_press(window), None);
    let _routed_input_is_not_needed =
        route_all(&mut router, [enter(MOUSE, window, at(1, 1)), press()]);
    let mouse_press = PointerPress {
        pointer: MOUSE,
        serial: SERIAL,
    };
    assert_eq!(router.last_press(window), Some(mouse_press.into()));
    router.forget_surface(window);
    assert_eq!(router.last_press(window), None);
    Ok(())
}

#[test]
fn a_key_press_on_the_focused_surface_is_its_last_press_until_its_keyboard_is_removed() -> TestResult
{
    let window = issued_surface_id(0)?;
    let mut router = InputRouter::new(None);
    let space = |action| key(Key::Space, action);
    let key_serial = InputSerial(9);
    let _routed_input_is_not_needed = route_all(
        &mut router,
        [
            space(KeyAction::Pressed(InputSerial(8))),
            enter(MOUSE, window, at(1, 1)),
            button(
                MOUSE,
                PointerButton::Secondary,
                PressState::Pressed,
                at(1, 1),
            ),
            focus(Some(window)),
            space(KeyAction::Pressed(key_serial)),
            space(KeyAction::Repeated),
            space(KeyAction::Released),
        ],
    );
    let key_press = InputPress::Key(KeyPress {
        keyboard: KEYBOARD,
        serial: key_serial,
    });
    assert_eq!(router.last_press(window), Some(key_press));
    let _cancels_are_not_needed = router.route(DeviceEvent::PointerRemoved(MOUSE));
    assert_eq!(router.last_press(window), Some(key_press));
    let _focus_loss_is_not_needed = router.route(DeviceEvent::KeyboardRemoved(KEYBOARD));
    assert_eq!(router.last_press(window), None);
    Ok(())
}

#[test]
fn a_pointer_press_after_a_key_press_becomes_the_last_press() -> TestResult {
    let window = issued_surface_id(0)?;
    let mut router = InputRouter::new(None);
    let _routed_input_is_not_needed = route_all(
        &mut router,
        [
            focus(Some(window)),
            key(Key::Space, KeyAction::Pressed(InputSerial(8))),
            enter(MOUSE, window, at(1, 1)),
            button(
                MOUSE,
                PointerButton::Secondary,
                PressState::Pressed,
                at(1, 1),
            ),
        ],
    );
    let mouse_press = PointerPress {
        pointer: MOUSE,
        serial: SERIAL,
    };
    assert_eq!(router.last_press(window), Some(mouse_press.into()));
    let _routed_input_is_not_needed = router.route(DeviceEvent::KeyboardRemoved(KEYBOARD));
    assert_eq!(router.last_press(window), Some(mouse_press.into()));
    Ok(())
}

#[test]
fn forgetting_a_surface_drops_the_pointers_on_it_so_a_later_pointer_enters_without_a_cancel()
-> TestResult {
    let window = issued_surface_id(0)?;
    let mut router = InputRouter::new(None);
    let entered = router.route(enter(MOUSE, window, at(1, 1)));
    assert_eq!(entered, [by(MOUSE, window, InputEvent::Move(at(1, 1)))]);
    router.forget_surface(window);
    let motion = DeviceEvent::PointerMotion {
        pointer: MOUSE,
        at: at(2, 2),
    };
    assert_eq!(router.route(motion), []);
    assert_eq!(router.interacting_pointer(window), None);
    let entered = router.route(enter(TABLET, window, at(3, 3)));
    assert_eq!(entered, [by(TABLET, window, InputEvent::Move(at(3, 3)))]);
    Ok(())
}

#[test]
fn keys_reach_the_focused_surface_with_the_modifiers_held_on_their_keyboard() -> TestResult {
    let window = issued_surface_id(0)?;
    let mut router = InputRouter::new(None);
    let control = InputModifiers {
        control: true,
        ..InputModifiers::default()
    };
    let received = route_all(
        &mut router,
        [
            key(Key::Tab, KeyAction::Pressed(SERIAL)),
            focus(Some(window)),
            DeviceEvent::Modifiers {
                keyboard: KEYBOARD,
                modifiers: control,
            },
            key(Key::Character('a'), KeyAction::Pressed(SERIAL)),
            key(Key::Enter, KeyAction::Released),
            focus(None),
            key(Key::Enter, KeyAction::Released),
        ],
    );
    let shortcut = Shortcut::control(Key::Character('a'));
    let expected = [
        input_without_pointer(window, InputEvent::WindowFocus(true)),
        input_without_pointer(window, InputEvent::Modifiers(control)),
        input_without_pointer(window, InputEvent::Shortcut(shortcut)),
        input_without_pointer(window, InputEvent::KeyRelease(Key::Enter)),
        input_without_pointer(window, InputEvent::WindowFocus(false)),
    ];
    assert_eq!(received, expected);
    assert_eq!(router.keyboard_focus(KEYBOARD), None);
    assert_eq!(router.route(DeviceEvent::KeyboardRemoved(KEYBOARD)), []);
    Ok(())
}

#[test]
fn a_surface_has_window_focus_while_any_keyboard_focuses_it() -> TestResult {
    let window = issued_surface_id(0)?;
    let panel = issued_surface_id(1)?;
    let mut router = InputRouter::new(None);
    let window_focus =
        |surface, focused| input_without_pointer(surface, InputEvent::WindowFocus(focused));
    assert_eq!(
        router.route(focus(Some(window))),
        [window_focus(window, true)]
    );
    let second_on_window = DeviceEvent::KeyboardFocus {
        keyboard: SECOND_KEYBOARD,
        surface: Some(window),
    };
    assert_eq!(router.route(second_on_window), []);
    assert_eq!(
        router.route(focus(Some(panel))),
        [window_focus(panel, true)]
    );
    assert!(router.is_keyboard_focused(window));
    assert_eq!(
        router.route(DeviceEvent::KeyboardRemoved(SECOND_KEYBOARD)),
        [window_focus(window, false)]
    );
    assert!(!router.is_keyboard_focused(window));
    Ok(())
}

#[test]
fn the_filter_receives_each_pressed_key_and_passes_on_what_it_returns() -> TestResult {
    let window = issued_surface_id(0)?;
    let filtered = Rc::new(Cell::new(0));
    let counted = filtered.clone();
    let filter: InputFilter = Box::new(move |_, input| {
        counted.set(counted.get() + 1);
        match input {
            InputEvent::Key {
                key: Key::Escape, ..
            } => None,
            other => Some(other),
        }
    });
    let mut router = InputRouter::new(Some(filter));
    let received = route_all(
        &mut router,
        [
            focus(Some(window)),
            key(Key::Escape, KeyAction::Pressed(SERIAL)),
            key(Key::Tab, KeyAction::Pressed(SERIAL)),
            key(Key::Space, KeyAction::Released),
        ],
    );
    let tab = InputEvent::Key {
        key: Key::Tab,
        shift: false,
    };
    let expected = [
        input_without_pointer(window, InputEvent::WindowFocus(true)),
        input_without_pointer(window, tab),
        input_without_pointer(window, InputEvent::KeyRelease(Key::Space)),
    ];
    assert_eq!(received, expected);
    assert_eq!(filtered.get(), 2);
    Ok(())
}

fn caps_lock(engaged: bool) -> DeviceEvent {
    DeviceEvent::CapsLock {
        keyboard: KEYBOARD,
        engaged,
    }
}

#[test]
fn caps_lock_reaches_the_focused_surface_through_the_filter() -> TestResult {
    let window = issued_surface_id(0)?;
    let seen = Rc::new(RefCell::new(Vec::new()));
    let recorded = seen.clone();
    let filter: InputFilter = Box::new(move |_, input| {
        recorded.borrow_mut().push(input.clone());
        (input != InputEvent::CapsLock(false)).then_some(input)
    });
    let mut router = InputRouter::new(Some(filter));
    let unfocused = route_all(&mut router, [caps_lock(true)]);
    assert_eq!(unfocused, []);
    let received = route_all(
        &mut router,
        [focus(Some(window)), caps_lock(true), caps_lock(false)],
    );
    let expected = [
        input_without_pointer(window, InputEvent::WindowFocus(true)),
        input_without_pointer(window, InputEvent::CapsLock(true)),
    ];
    assert_eq!(received, expected);
    assert_eq!(
        *seen.borrow(),
        [InputEvent::CapsLock(true), InputEvent::CapsLock(false)]
    );
    Ok(())
}

#[test]
fn a_delivered_input_reaches_an_open_view_and_its_pointer_takes_the_cursor_of_the_view()
-> Result<(), crate::surface_records::Error> {
    let mut records = SurfaceRecords::new(&PreferenceOverrides::default(), closed_hosted_views());
    let view = View::new(lavashell_test_fixtures::facts(), |_| {});
    let surface = records.open(view, Size::new(10.dp(), 10.dp()), Density::ONE, None)?;
    let moved = by(MOUSE, surface, InputEvent::Move(at(1, 1)));
    let mut cursors = ShownCursors::default();
    let sets_default_cursor = |request: Option<PlatformRequest>| {
        matches!(
            request,
            Some(PlatformRequest::Input(InputRequest::SetCursor(
                MOUSE,
                Cursor::Default
            )))
        )
    };
    assert!(sets_default_cursor(
        moved.deliver(&mut records, &mut cursors)
    ));
    let pressed = primary_press(MOUSE, surface, at(1, 1));
    assert!(sets_default_cursor(
        pressed.deliver(&mut records, &mut cursors)
    ));
    let cancel = RoutedInput::Cancel {
        surface,
        pointer: TABLET,
    };
    assert!(cancel.deliver(&mut records, &mut cursors).is_none());
    assert!(records.handle(surface, &SurfaceEvent::Closed).is_some());
    let left = by(MOUSE, surface, InputEvent::Leave);
    assert!(left.deliver(&mut records, &mut cursors).is_none());
    Ok(())
}

#[test]
fn a_press_outside_any_window_region_reaches_the_view_as_a_press_a_context_request_or_nothing()
-> TestResult {
    let received = Rc::new(RefCell::new(Vec::new()));
    let recorded = Rc::clone(&received);
    let view = View::new(lavashell_test_fixtures::facts(), move |ui| {
        let recorded = Rc::clone(&recorded);
        let context = Modifier::new().on_context(move |request| {
            recorded.borrow_mut().push(request.position);
        });
        ui.spacer(10.dp(), 10.dp(), context.on_activate(|_| {}));
    });
    let mut records = SurfaceRecords::new(&PreferenceOverrides::default(), closed_hosted_views());
    let surface = (records.open(view, Size::new(10.dp(), 10.dp()), Density::ONE, None))
        .map_err(ViewError::from)?;
    let viewport = (records.open_viewport(surface)).ok_or(SurfaceRecordsTestError::NotOpen)?;
    let opened = (records.open_view_mut(surface)).ok_or(SurfaceRecordsTestError::NotOpen)?;
    (frame_into(opened, viewport, &mut NoText, &mut RecordedScene::default()))
        .without_failures()?;
    let press = |button| routed_press(MOUSE, button, surface, at(5, 5));
    let mut cursors = ShownCursors::default();
    let sets_cursor = |request: Option<PlatformRequest>| {
        matches!(
            request,
            Some(PlatformRequest::Input(InputRequest::SetCursor(MOUSE, _)))
        )
    };
    assert!(sets_cursor(
        press(PointerButton::Secondary).deliver(&mut records, &mut cursors)
    ));
    assert_eq!(*received.borrow(), [at(5, 5)]);
    for unrouted in [PointerButton::Tertiary, PointerButton::Other] {
        assert!(
            press(unrouted)
                .deliver(&mut records, &mut cursors)
                .is_none()
        );
    }
    assert!(sets_cursor(
        press(PointerButton::Primary).deliver(&mut records, &mut cursors)
    ));
    assert_eq!(*received.borrow(), [at(5, 5)]);
    Ok(())
}

#[test]
fn a_primary_press_in_a_drag_region_holds_the_window_once_it_offers_the_move() -> TestResult {
    let phases = Rc::new(RefCell::new(Vec::new()));
    let recorded = phases.clone();
    let size = Size::new(10.dp(), 10.dp());
    let view = View::new(lavashell_test_fixtures::facts(), move |ui| {
        let recorded = recorded.clone();
        let modifier =
            Modifier::new().on_pointer(move |input| recorded.borrow_mut().push(input.phase));
        ui.spacer(size.width, size.height, modifier);
        let upper_half = Modifier::new().window_region(WindowRegion::Drag);
        ui.spacer(size.width, size.height * 0.5, upper_half);
    });
    let presses = || {
        (phases.borrow().iter())
            .filter(|&&phase| phase == PointerPhase::Pressed)
            .count()
    };
    let sets_pointer_cursor = |request: Option<PlatformRequest>| {
        matches!(
            request,
            Some(PlatformRequest::Input(InputRequest::SetCursor(
                MOUSE,
                Cursor::Pointer
            )))
        )
    };
    let mut records = SurfaceRecords::new(&PreferenceOverrides::default(), closed_hosted_views());
    let surface = records
        .open(view, size, Density::ONE, None)
        .map_err(ViewError::from)?;
    let viewport = (records.open_viewport(surface)).ok_or(SurfaceRecordsTestError::NotOpen)?;
    let view = (records.open_view_mut(surface)).ok_or(SurfaceRecordsTestError::NotOpen)?;
    (frame_into(view, viewport, &mut NoText, &mut RecordedScene::default())).without_failures()?;
    let in_region = || primary_press(MOUSE, surface, at(5, 2));
    let mut cursors = ShownCursors::default();
    assert!(sets_pointer_cursor(
        in_region().deliver(&mut records, &mut cursors)
    ));
    assert_eq!(presses(), 1);
    let movable = SurfaceEvent::Configured {
        width: None,
        height: None,
        token: None,
        window: Some(WindowState {
            capabilities: WindowCapabilities::new([WindowControl::Move]),
            ..WindowState::default()
        }),
    };
    assert!(records.handle(surface, &movable).is_none());
    assert!(in_region().deliver(&mut records, &mut cursors).is_none());
    let held = (records.open_view(surface)).is_some_and(View::holds_window_for_move);
    assert!(held);
    assert_eq!(presses(), 1);
    let outside = primary_press(MOUSE, surface, at(5, 8));
    assert!(sets_pointer_cursor(
        outside.deliver(&mut records, &mut cursors)
    ));
    assert_eq!(presses(), 2);
    assert!(records.handle(surface, &SurfaceEvent::Closed).is_some());
    records.retire(surface);
    assert!(in_region().deliver(&mut records, &mut cursors).is_none());
    Ok(())
}
