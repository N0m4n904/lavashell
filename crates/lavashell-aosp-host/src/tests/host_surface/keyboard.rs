// SPDX-License-Identifier: GPL-3.0-only
use super::{
    Host, HostMessage, KeptReports, MAIN_SCREEN, SIDE, ScreenMessage, Sent, TestError,
    configuration, create, display, displayed, first_surface, host_with, reports_sent_to,
    second_surface, shown, take_until, window,
};
use crate::host::AospError;
use crate::key_input::{KeyInput, KeyPhase};
use crate::tests::simulated::DisplaySurface;
use lavashell_actor::mailbox;
use lavashell_core::keyboard::{Key, KeyStroke};
use lavashell_core::platform::ColorScheme;
use lavashell_core::prelude::Density;
use lavashell_core::surface::SurfaceId;
use lavashell_core::ui::InputModifiers;
use lavashell_platform::{
    DeviceEvent, InputSerial, KeyAction, KeyboardDevice, OutputEvent, PlatformLinks,
    PlatformRequest, SurfaceEvent, SurfaceRequest,
};
use lavashell_renderer_vulkan::SwapchainImageAccess;
use std::{panic, thread};

const KEYBOARD: KeyboardDevice = KeyboardDevice(MAIN_SCREEN.0);
const SCAN_CODE: u32 = 30;
const CONTROL: InputModifiers = InputModifiers {
    control: true,
    shift: false,
    alt: false,
};

fn stroke() -> KeyStroke {
    KeyStroke {
        key: Some(Key::Character('a')),
        text: Some("a".to_owned()),
    }
}

fn key_with(phase: KeyPhase, modifiers: InputModifiers) -> KeyInput {
    KeyInput {
        scan_code: SCAN_CODE,
        stroke: stroke(),
        phase,
        modifiers,
    }
}

fn key(phase: KeyPhase) -> KeyInput {
    key_with(phase, InputModifiers::default())
}

fn reported_key(action: KeyAction) -> Sent {
    Sent::Device(DeviceEvent::Key {
        keyboard: KEYBOARD,
        code: SCAN_CODE,
        stroke: stroke(),
        action,
    })
}

fn reported_modifiers(modifiers: InputModifiers) -> Sent {
    Sent::Device(DeviceEvent::Modifiers {
        keyboard: KEYBOARD,
        modifiers,
    })
}

fn keyboard_focus(surface: Option<SurfaceId>) -> Sent {
    Sent::Device(DeviceEvent::KeyboardFocus {
        keyboard: KEYBOARD,
        surface,
    })
}

impl Host {
    fn focus_input(&mut self, focused: bool) -> Result<(), AospError> {
        self.on_main_screen(ScreenMessage::InputFocus(focused))
    }

    fn key(&mut self, input: KeyInput) -> Result<(), AospError> {
        self.handle(HostMessage::Key(MAIN_SCREEN, input))
    }
}

fn focused() -> Result<Host, TestError> {
    let mut host = shown()?;
    host.focus_input(true)?;
    assert_eq!(host.sent()?, [keyboard_focus(Some(first_surface()?))]);
    Ok(host)
}

fn actions(sent: &[Sent]) -> Vec<KeyAction> {
    (sent.iter())
        .filter_map(|sent| match sent {
            Sent::Device(DeviceEvent::Key { action, .. }) => Some(*action),
            _ => None,
        })
        .collect()
}

#[test]
fn input_focus_on_a_shown_surface_focuses_the_keyboard_of_the_screen_on_it() -> Result<(), TestError>
{
    let mut host = shown()?;
    host.focus_input(true)?;
    assert_eq!(host.sent()?, [keyboard_focus(Some(first_surface()?))]);
    host.focus_input(true)?;
    assert_eq!(host.sent()?, []);
    Ok(())
}

#[test]
fn input_focus_without_a_shown_surface_focuses_the_surface_once_it_is_shown()
-> Result<(), TestError> {
    let mut host = displayed(display(Density::ONE))?;
    host.focus_input(true)?;
    host.execute(create(first_surface()?))?;
    assert_eq!(host.sent()?, []);
    host.created(window(&DisplaySurface::new(SIDE, SIDE)))?;
    let sent = host.sent()?;
    assert_eq!(sent.last(), Some(&keyboard_focus(Some(first_surface()?))));
    assert!(matches!(
        sent.iter().rev().nth(1),
        Some(Sent::TimedBy(surface, _)) if *surface == first_surface()?
    ));
    Ok(())
}

#[test]
fn losing_input_focus_takes_the_keyboard_focus_off_the_surface() -> Result<(), TestError> {
    let mut host = focused()?;
    host.focus_input(false)?;
    assert_eq!(host.sent()?, [keyboard_focus(None)]);
    host.focus_input(false)?;
    assert_eq!(host.sent()?, []);
    host.focus_input(true)?;
    assert_eq!(host.sent()?, [keyboard_focus(Some(first_surface()?))]);
    Ok(())
}

#[test]
fn losing_input_focus_before_the_keyboard_was_ever_focused_reports_nothing() -> Result<(), TestError>
{
    let mut host = shown()?;
    host.focus_input(false)?;
    let waiter = host.destroyed()?;
    assert_eq!(
        host.sent()?,
        [Sent::Surface(first_surface()?, SurfaceEvent::WindowLost)]
    );
    assert!(!host.destroy_returned(&waiter));
    Ok(())
}

#[test]
fn a_lost_window_takes_the_keyboard_focus_off_and_the_next_window_brings_it_back()
-> Result<(), TestError> {
    let mut host = focused()?;
    let waiter = host.destroyed()?;
    let lost = [
        Sent::Surface(first_surface()?, SurfaceEvent::WindowLost),
        keyboard_focus(None),
    ];
    assert_eq!(host.sent()?, lost);
    host.execute(SurfaceRequest::DetachWindow(first_surface()?))?;
    host.execute(SurfaceRequest::Release(first_surface()?))?;
    host.created(window(&DisplaySurface::new(SIDE, SIDE)))?;
    let sent = host.sent()?;
    assert_eq!(sent.last(), Some(&keyboard_focus(Some(first_surface()?))));
    assert!(host.destroy_returned(&waiter));
    Ok(())
}

#[test]
fn a_destroyed_surface_loses_the_keyboard_focus_to_the_surface_created_after_it()
-> Result<(), TestError> {
    let mut host = focused()?;
    host.execute(SurfaceRequest::Destroy(first_surface()?))?;
    let destroyed = [keyboard_focus(None), Sent::Detach(first_surface()?)];
    assert_eq!(host.sent()?, destroyed);
    host.execute(SurfaceRequest::Release(first_surface()?))?;
    host.execute(create(second_surface()?))?;
    let sent = host.sent()?;
    assert_eq!(sent.last(), Some(&keyboard_focus(Some(second_surface()?))));
    Ok(())
}

#[test]
fn keys_on_the_focused_surface_report_a_serial_only_for_presses() -> Result<(), TestError> {
    let mut host = focused()?;
    for phase in [
        KeyPhase::Pressed,
        KeyPhase::Repeated,
        KeyPhase::Released,
        KeyPhase::Pressed,
    ] {
        host.key(key(phase))?;
    }
    let sent = host.sent()?;
    let actions = actions(&sent);
    assert_eq!(actions.len(), sent.len(), "{sent:?}");
    assert!(
        matches!(
            actions[..],
            [
                KeyAction::Pressed(InputSerial(first)),
                KeyAction::Repeated,
                KeyAction::Released,
                KeyAction::Pressed(InputSerial(second)),
            ] if second == first + 1
        ),
        "{actions:?}"
    );
    Ok(())
}

#[test]
fn changed_modifiers_are_reported_once_and_before_the_key_that_carries_them()
-> Result<(), TestError> {
    let mut host = focused()?;
    host.key(key(KeyPhase::Released))?;
    host.key(key_with(KeyPhase::Repeated, CONTROL))?;
    host.key(key_with(KeyPhase::Released, CONTROL))?;
    host.key(key(KeyPhase::Released))?;
    let reported = [
        reported_key(KeyAction::Released),
        reported_modifiers(CONTROL),
        reported_key(KeyAction::Repeated),
        reported_key(KeyAction::Released),
        reported_modifiers(InputModifiers::default()),
        reported_key(KeyAction::Released),
    ];
    assert_eq!(host.sent()?, reported);
    Ok(())
}

#[test]
fn keys_without_a_focused_shown_surface_are_dropped_with_their_modifiers() -> Result<(), TestError>
{
    let mut unfocused = shown()?;
    unfocused.key(key_with(KeyPhase::Pressed, CONTROL))?;
    assert_eq!(unfocused.sent()?, []);

    let mut unshown = displayed(display(Density::ONE))?;
    unshown.focus_input(true)?;
    unshown.execute(create(first_surface()?))?;
    unshown.key(key_with(KeyPhase::Pressed, CONTROL))?;
    assert_eq!(unshown.sent()?, []);

    let mut hidden = focused()?;
    let waiter = hidden.destroyed()?;
    let lost = [
        Sent::Surface(first_surface()?, SurfaceEvent::WindowLost),
        keyboard_focus(None),
    ];
    assert_eq!(hidden.sent()?, lost);
    hidden.key(key_with(KeyPhase::Pressed, CONTROL))?;
    assert_eq!(hidden.sent()?, []);
    assert!(!hidden.destroy_returned(&waiter));

    let mut refocused = focused()?;
    refocused.focus_input(false)?;
    refocused.key(key_with(KeyPhase::Released, CONTROL))?;
    refocused.focus_input(true)?;
    refocused.key(key(KeyPhase::Released))?;
    let reported = [
        keyboard_focus(None),
        keyboard_focus(Some(first_surface()?)),
        reported_key(KeyAction::Released),
    ];
    assert_eq!(refocused.sent()?, reported);
    Ok(())
}

#[test]
fn modifiers_held_when_the_keyboard_focus_leaves_are_released_before_it_leaves()
-> Result<(), TestError> {
    let held = [
        reported_modifiers(CONTROL),
        reported_key(KeyAction::Repeated),
    ];

    let mut unfocused = focused()?;
    unfocused.key(key_with(KeyPhase::Repeated, CONTROL))?;
    assert_eq!(unfocused.sent()?, held);
    unfocused.focus_input(false)?;
    let lost = [
        reported_modifiers(InputModifiers::default()),
        keyboard_focus(None),
    ];
    assert_eq!(unfocused.sent()?, lost);
    unfocused.focus_input(true)?;
    unfocused.key(key(KeyPhase::Released))?;
    let refocused = [
        keyboard_focus(Some(first_surface()?)),
        reported_key(KeyAction::Released),
    ];
    assert_eq!(unfocused.sent()?, refocused);

    let mut hidden = focused()?;
    hidden.key(key_with(KeyPhase::Repeated, CONTROL))?;
    assert_eq!(hidden.sent()?, held);
    let waiter = hidden.destroyed()?;
    let lost = [
        Sent::Surface(first_surface()?, SurfaceEvent::WindowLost),
        reported_modifiers(InputModifiers::default()),
        keyboard_focus(None),
    ];
    assert_eq!(hidden.sent()?, lost);
    hidden.execute(SurfaceRequest::DetachWindow(first_surface()?))?;
    hidden.execute(SurfaceRequest::Release(first_surface()?))?;
    hidden.created(window(&DisplaySurface::new(SIDE, SIDE)))?;
    let shown_again = hidden.sent()?;
    assert_eq!(
        shown_again.last(),
        Some(&keyboard_focus(Some(first_surface()?)))
    );
    hidden.key(key(KeyPhase::Released))?;
    assert_eq!(hidden.sent()?, [reported_key(KeyAction::Released)]);
    assert!(hidden.destroy_returned(&waiter));
    Ok(())
}

#[test]
fn a_removed_screen_removes_its_keyboard_only_once_the_keyboard_was_reported()
-> Result<(), TestError> {
    let mut never_focused = shown()?;
    never_focused.handle(HostMessage::ScreenRemoved(MAIN_SCREEN))?;
    let sent = never_focused.sent()?;
    assert!(
        !sent.contains(&Sent::Device(DeviceEvent::KeyboardRemoved(KEYBOARD))),
        "{sent:?}"
    );

    let mut unfocused = focused()?;
    unfocused.focus_input(false)?;
    assert_eq!(unfocused.sent()?, [keyboard_focus(None)]);
    unfocused.handle(HostMessage::ScreenRemoved(MAIN_SCREEN))?;
    let sent = unfocused.sent()?;
    assert_eq!(
        sent.first(),
        Some(&Sent::Device(DeviceEvent::KeyboardRemoved(KEYBOARD)))
    );

    let mut host = focused()?;
    host.handle(HostMessage::ScreenRemoved(MAIN_SCREEN))?;
    let removal = [
        Sent::Device(DeviceEvent::KeyboardRemoved(KEYBOARD)),
        Sent::Output(OutputEvent::Left(MAIN_SCREEN, first_surface()?)),
        Sent::Surface(first_surface()?, SurfaceEvent::Closed),
        Sent::Output(OutputEvent::Removed(MAIN_SCREEN)),
    ];
    assert_eq!(host.sent()?, removal);
    Ok(())
}

fn is_keyboard_event(sent: &Sent) -> bool {
    matches!(
        sent,
        Sent::Device(
            DeviceEvent::Key { .. }
                | DeviceEvent::Modifiers { .. }
                | DeviceEvent::KeyboardFocus { .. }
                | DeviceEvent::KeyboardRemoved(_)
        )
    )
}

#[test]
fn a_served_host_screen_reports_its_keys_and_removes_its_keyboard_when_dropped()
-> Result<(), TestError> {
    let (host, screen) = host_with(configuration(ColorScheme::Light))?;
    screen.surface_created(window(&DisplaySurface::new(SIDE, SIDE)));
    let (requests, received) = mailbox();
    requests.deliver(PlatformRequest::Surface(create(first_surface()?)))?;
    let (sender, sent) = mailbox();
    let reports = reports_sent_to(&sender, &KeptReports::default());
    drop(sender);
    let keyboard_events = thread::scope(|scope| {
        let serving = scope.spawn(move || {
            let links = PlatformLinks {
                reports,
                requests: received,
            };
            host.serve(|link| link.serve(links, None))
        });
        let mut taken = take_until(
            &sent,
            &Sent::Attach(first_surface()?, SwapchainImageAccess::SampledSrgb),
        )?;
        screen.input_focus_changed(true);
        screen.key(key_with(KeyPhase::Pressed, CONTROL));
        drop(screen);
        taken.extend(take_until(
            &sent,
            &Sent::Output(OutputEvent::Removed(MAIN_SCREEN)),
        )?);
        drop(requests);
        let served = (serving.join()).unwrap_or_else(|panicked| panic::resume_unwind(panicked));
        served??;
        Ok::<_, TestError>(
            taken
                .into_iter()
                .filter(is_keyboard_event)
                .collect::<Vec<_>>(),
        )
    })?;
    let focus = keyboard_focus(Some(first_surface()?));
    let removed = Sent::Device(DeviceEvent::KeyboardRemoved(KEYBOARD));
    assert!(
        matches!(
            &keyboard_events[..],
            [
                focused,
                modifiers,
                Sent::Device(DeviceEvent::Key {
                    action: KeyAction::Pressed(_),
                    ..
                }),
                last,
            ] if *focused == focus && *modifiers == reported_modifiers(CONTROL) && *last == removed
        ),
        "{keyboard_events:?}"
    );
    Ok(())
}
