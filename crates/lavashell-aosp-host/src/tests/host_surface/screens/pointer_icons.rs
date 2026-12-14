// SPDX-License-Identifier: GPL-3.0-only
use super::super::{HOST_ANIMATION_SPEED, configuration, display, reports};
use super::{Host, MAIN_SCREEN, Sent, UNKNOWN, car_display, shown, shown_on_both_screens};
use crate::input::{MouseAction, mouse_on};
use crate::pointer_icon::SystemPointerIcon;
use crate::tests::TestError;
use crate::tests::motion::{hovering, mouse};
use crate::tests::simulated::{AospHost, HostMessage, ScreenMessage};
use lavashell_actor::{lock_ignoring_poison, mailbox};
use lavashell_core::platform::ColorScheme;
use lavashell_core::prelude::Density;
use lavashell_core::view::Cursor;
use lavashell_core::window::ResizeEdge;
use lavashell_platform::{
    DeviceEvent, InputRequest, OutputId, PlatformLinks, PlatformRequest, PointerDevice,
};
use std::sync::{Arc, Mutex};

#[derive(Clone, Default)]
struct DeliveredIcons(Arc<Mutex<Vec<SystemPointerIcon>>>);

impl DeliveredIcons {
    fn listener(&self) -> impl Fn(SystemPointerIcon) + Send + 'static {
        let delivered = self.clone();
        move |icon| lock_ignoring_poison(&delivered.0).push(icon)
    }

    fn take(&self) -> Vec<SystemPointerIcon> {
        std::mem::take(&mut *lock_ignoring_poison(&self.0))
    }
}

fn listen_on(host: &mut Host, output: OutputId) -> Result<DeliveredIcons, TestError> {
    let delivered = DeliveredIcons::default();
    let listener = Box::new(delivered.listener());
    host.on_screen(output, ScreenMessage::PointerIconListener(listener))?;
    Ok(delivered)
}

fn set_cursor(pointer: PointerDevice, cursor: Cursor) -> PlatformRequest {
    PlatformRequest::Input(InputRequest::SetCursor(pointer, cursor))
}

fn show_cursor(host: &mut Host, output: OutputId, cursor: Cursor) -> Result<(), TestError> {
    Ok(host.request(set_cursor(mouse_on(output), cursor))?)
}

fn entered_pointer(sent: &[Sent]) -> Result<PointerDevice, TestError> {
    (sent.iter())
        .find_map(|sent| match sent {
            Sent::Device(DeviceEvent::PointerEnter { pointer, .. }) => Some(*pointer),
            _ => None,
        })
        .ok_or(TestError::NoPointerEntered)
}

#[test]
fn a_cursor_for_the_pointer_a_screen_reported_reaches_only_the_listener_of_that_screen()
-> Result<(), TestError> {
    let (mut host, car) = shown_on_both_screens()?;
    let phone_icons = listen_on(&mut host, MAIN_SCREEN)?;
    let car_icons = listen_on(&mut host, car)?;
    host.motion_on(car, mouse(MouseAction::Move(hovering(4.0, 2.0))))?;
    let car_pointer = entered_pointer(&host.sent()?)?;
    host.request(set_cursor(
        car_pointer,
        Cursor::Resize(ResizeEdge::TopRight),
    ))?;
    assert_eq!(
        car_icons.take(),
        [SystemPointerIcon::TopRightDiagonalDoubleArrow]
    );
    assert_eq!(phone_icons.take(), []);
    show_cursor(&mut host, MAIN_SCREEN, Cursor::Text)?;
    assert_eq!(phone_icons.take(), [SystemPointerIcon::Text]);
    assert_eq!(car_icons.take(), []);
    Ok(())
}

#[test]
fn a_cursor_for_a_removed_screen_is_ignored_while_the_run_goes_on() -> Result<(), TestError> {
    let (mut host, car) = shown_on_both_screens()?;
    let phone_icons = listen_on(&mut host, MAIN_SCREEN)?;
    let car_icons = listen_on(&mut host, car)?;
    host.handle(HostMessage::ScreenRemoved(car))?;
    show_cursor(&mut host, car, Cursor::Text)?;
    assert_eq!(car_icons.take(), []);
    show_cursor(&mut host, MAIN_SCREEN, Cursor::Pointer)?;
    assert_eq!(phone_icons.take(), [SystemPointerIcon::Hand]);
    Ok(())
}

#[test]
fn a_cursor_for_a_screen_the_host_never_had_is_ignored_while_the_run_goes_on()
-> Result<(), TestError> {
    let mut host = shown()?;
    let phone_icons = listen_on(&mut host, MAIN_SCREEN)?;
    show_cursor(&mut host, UNKNOWN, Cursor::Text)?;
    assert_eq!(phone_icons.take(), []);
    show_cursor(&mut host, MAIN_SCREEN, Cursor::Text)?;
    assert_eq!(phone_icons.take(), [SystemPointerIcon::Text]);
    Ok(())
}

#[test]
fn a_repeated_cursor_reaches_the_listener_once_and_a_changed_cursor_again() -> Result<(), TestError>
{
    let mut host = shown()?;
    let icons = listen_on(&mut host, MAIN_SCREEN)?;
    for cursor in [Cursor::Text, Cursor::Text, Cursor::Pointer, Cursor::Pointer] {
        show_cursor(&mut host, MAIN_SCREEN, cursor)?;
    }
    assert_eq!(
        icons.take(),
        [SystemPointerIcon::Text, SystemPointerIcon::Hand]
    );
    show_cursor(&mut host, MAIN_SCREEN, Cursor::Text)?;
    assert_eq!(icons.take(), [SystemPointerIcon::Text]);
    Ok(())
}

#[test]
fn cursors_that_share_an_icon_reach_the_listener_once() -> Result<(), TestError> {
    let mut host = shown()?;
    let icons = listen_on(&mut host, MAIN_SCREEN)?;
    for edge in [ResizeEdge::Left, ResizeEdge::Right] {
        show_cursor(&mut host, MAIN_SCREEN, Cursor::Resize(edge))?;
    }
    assert_eq!(icons.take(), [SystemPointerIcon::HorizontalDoubleArrow]);
    Ok(())
}

#[test]
fn a_listener_attached_after_cursors_were_set_receives_only_the_latest_icon()
-> Result<(), TestError> {
    let mut host = shown()?;
    show_cursor(&mut host, MAIN_SCREEN, Cursor::Text)?;
    show_cursor(&mut host, MAIN_SCREEN, Cursor::Pointer)?;
    let icons = listen_on(&mut host, MAIN_SCREEN)?;
    assert_eq!(icons.take(), [SystemPointerIcon::Hand]);
    Ok(())
}

#[test]
fn a_listener_attached_before_any_cursor_receives_nothing() -> Result<(), TestError> {
    let mut host = shown()?;
    let icons = listen_on(&mut host, MAIN_SCREEN)?;
    assert_eq!(icons.take(), []);
    Ok(())
}

#[test]
fn a_second_listener_replaces_the_first_and_receives_the_latest_icon() -> Result<(), TestError> {
    let mut host = shown()?;
    let first = listen_on(&mut host, MAIN_SCREEN)?;
    show_cursor(&mut host, MAIN_SCREEN, Cursor::Text)?;
    let second = listen_on(&mut host, MAIN_SCREEN)?;
    show_cursor(&mut host, MAIN_SCREEN, Cursor::Default)?;
    assert_eq!(first.take(), [SystemPointerIcon::Text]);
    assert_eq!(
        second.take(),
        [SystemPointerIcon::Text, SystemPointerIcon::Arrow]
    );
    Ok(())
}

#[test]
fn cursor_requests_inside_serve_reach_the_listener_of_each_screen() -> Result<(), TestError> {
    let (host, phone) = AospHost::new(
        display(Density::ONE),
        configuration(ColorScheme::Light),
        HOST_ANIMATION_SPEED,
    );
    let car = host.add_screen(car_display()?)?;
    let phone_icons = DeliveredIcons::default();
    let car_icons = DeliveredIcons::default();
    phone.listen_to_pointer_icon(phone_icons.listener());
    car.listen_to_pointer_icon(car_icons.listener());
    let (requests, received) = mailbox();
    requests.deliver(set_cursor(mouse_on(phone.output()), Cursor::Text))?;
    let bottom_left = Cursor::Resize(ResizeEdge::BottomLeft);
    requests.deliver(set_cursor(mouse_on(car.output()), bottom_left))?;
    drop(requests);
    let (reports, ..) = reports();
    host.serve(|link| {
        link.serve(
            PlatformLinks {
                reports,
                requests: received,
            },
            None,
        )
    })??;
    assert_eq!(phone_icons.take(), [SystemPointerIcon::Text]);
    assert_eq!(
        car_icons.take(),
        [SystemPointerIcon::TopRightDiagonalDoubleArrow]
    );
    Ok(())
}
