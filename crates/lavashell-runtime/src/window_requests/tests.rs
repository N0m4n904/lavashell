// SPDX-License-Identifier: GPL-3.0-only
use super::*;
use crate::test_error::TestResult;
use lavashell_core::geometry::Point;
use lavashell_core::units::DpExt;
use lavashell_platform::{InputSerial, KeyPress, KeyboardDevice, PointerDevice, PointerPress};
use lavashell_test_fixtures::issued_surface_id;

const PRESS: PointerPress = PointerPress {
    pointer: PointerDevice(1),
    serial: InputSerial(4127),
};

#[test]
fn each_control_request_names_its_window_and_the_menu_opens_from_the_last_press() -> TestResult {
    let window = issued_surface_id(0)?;
    let at = Point::new(212.dp(), 23.dp());
    let requests = [
        WindowRequest::SetMaximized(true),
        WindowRequest::Minimize,
        WindowRequest::SetFullscreen(false),
        WindowRequest::ShowMenu(at),
    ]
    .map(|request| route_window_request(window, request, Some(PRESS.into())));
    let expected = [
        WindowControlRequest::SetMaximized {
            surface: window,
            maximized: true,
        },
        WindowControlRequest::Minimize { surface: window },
        WindowControlRequest::SetFullscreen {
            surface: window,
            fullscreen: false,
        },
        WindowControlRequest::ShowMenu {
            surface: window,
            press: PRESS.into(),
            at,
        },
    ]
    .map(|control| Some(WindowRequestRoute::Platform(control)));
    assert_eq!(requests, expected);
    Ok(())
}

#[test]
fn the_menu_does_not_open_without_a_press_on_the_window() -> TestResult {
    let window = issued_surface_id(0)?;
    let menu = WindowRequest::ShowMenu(Point::new(1.dp(), 1.dp()));
    assert_eq!(route_window_request(window, menu, None), None);
    Ok(())
}

#[test]
fn the_menu_opens_from_a_key_press_with_its_keyboard_and_serial() -> TestResult {
    let window = issued_surface_id(0)?;
    let at = Point::new(8.dp(), 8.dp());
    let press = InputPress::Key(KeyPress {
        keyboard: KeyboardDevice(3),
        serial: InputSerial(52),
    });
    let menu = WindowControlRequest::ShowMenu {
        surface: window,
        press,
        at,
    };
    assert_eq!(
        route_window_request(window, WindowRequest::ShowMenu(at), Some(press)),
        Some(WindowRequestRoute::Platform(menu))
    );
    Ok(())
}

#[test]
fn a_move_begins_from_the_last_pointer_press_on_the_window() -> TestResult {
    let window = issued_surface_id(0)?;
    let key_press = InputPress::Key(KeyPress {
        keyboard: KeyboardDevice(3),
        serial: InputSerial(52),
    });
    let routes = [Some(PRESS.into()), Some(key_press), None]
        .map(|press| route_window_request(window, WindowRequest::BeginMove, press));
    let moves = WindowControlRequest::BeginMove {
        surface: window,
        press: PRESS,
    };
    assert_eq!(
        routes,
        [Some(WindowRequestRoute::Platform(moves)), None, None]
    );
    Ok(())
}
