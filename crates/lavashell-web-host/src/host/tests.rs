// SPDX-License-Identifier: GPL-3.0-only
use super::*;
use crate::aria::{AriaActionKind, AriaMutation};
use crate::display::UnusableLayout;
use crate::key::{KeyPhase, KeyboardModifier, KeyboardModifiers};
use crate::pointer::{PointerPhase, PointerType};
use crate::preferences::MediaQuery;
use crate::test_error::TestResult;
use crate::text_input::{SelectionDirection, TextareaCommand, TextareaState};
use crate::wheel::DeltaMode;
use accesskit::{Action, ActionRequest, Node, NodeId, TreeId, TreeInfo, TreeUpdate};
use lavashell_core::geometry::{PixelScale, PixelSize, Point, Size};
use lavashell_core::input_method::{
    FieldPresses, FieldText, SessionId, SurroundingText, TextCommand, TextHints, TextSession,
};
use lavashell_core::keyboard::{Key, KeyStroke};
use lavashell_core::output::OutputRequest;
use lavashell_core::ui::{InputModifiers, PointerButton};
use lavashell_core::units::{Density, Dp};
use lavashell_core::view::Cursor;
use lavashell_platform::{
    DeviceEvent, FocusGrabRequest, InputSerial, KeyAction, PressState, SurfaceAppearance,
    WindowPlacement, WindowRole,
};
use lavashell_test_fixtures::{input_time_at_millis, issued_surface_id};
use std::time::Duration;

const OUTPUT: OutputId = OutputId(3);
const MOUSE: PointerDevice = PointerDevice(3);
const KEYBOARD: KeyboardDevice = KeyboardDevice(3);

#[derive(Debug, PartialEq)]
enum Seen {
    Surface(SurfaceId, SurfaceEvent),
    Refused(SurfaceId, CreateRefusal),
    Output(OutputEvent),
    Device(DeviceEvent),
    Local,
    Accessibility(AccessibilityEvent),
    DisplayReady(SurfaceId),
    TimedBy(SurfaceId, FrameTimer),
    Browser(BrowserCommand),
    Unexpected(String),
}

fn seen(outputs: Vec<HostOutput>) -> Vec<Seen> {
    outputs
        .into_iter()
        .map(|output| match output {
            HostOutput::View(PlatformEvent::Surface(surface, event)) => {
                Seen::Surface(surface, event)
            }
            HostOutput::View(PlatformEvent::CreateRefused(surface, refusal)) => {
                Seen::Refused(surface, refusal)
            }
            HostOutput::View(PlatformEvent::Output(event)) => Seen::Output(event),
            HostOutput::View(PlatformEvent::Device(event)) => Seen::Device(event),
            HostOutput::View(PlatformEvent::Local(_)) => Seen::Local,
            HostOutput::View(PlatformEvent::Accessibility(event)) => Seen::Accessibility(event),
            HostOutput::Timing(TimingEvent::DisplayReady(surface)) => Seen::DisplayReady(surface),
            HostOutput::Timing(TimingEvent::TimedBy { surface, timer }) => {
                Seen::TimedBy(surface, timer)
            }
            HostOutput::Browser(command) => Seen::Browser(command),
            unexpected => Seen::Unexpected(format!("{unexpected:?}")),
        })
        .collect()
}

fn layout(css_width: f64, css_height: f64, device_pixel_ratio: f64) -> CanvasLayout {
    CanvasLayout {
        css_width,
        css_height,
        device_pixel_ratio,
        device_pixels: None,
        css_line_height: 20.0,
    }
}

fn density(scale: f64) -> TestResult<Density> {
    Ok(Density::from_scale(scale).ok_or(UnusableLayout::DevicePixelRatio(scale))?)
}

fn monitor(width: f64, height: f64) -> Seen {
    Seen::Output(OutputEvent::Updated(
        OUTPUT,
        MonitorInfo {
            name: None,
            description: None,
            size: Size::new(Dp::new(width), Dp::new(height)),
            physical_size: None,
        },
    ))
}

fn spec(role: Role) -> Box<SurfaceSpec> {
    Box::new(SurfaceSpec {
        size: Size::new(Dp::new(320.0), Dp::new(240.0)),
        appearance: SurfaceAppearance {
            transparent: false,
            output: OutputRequest::default(),
            hdr_metadata: None,
            background_blur: false,
        },
        role,
    })
}

fn window_role(placement: WindowPlacement) -> Role {
    Role::Window(WindowRole {
        title: "Notes".to_owned(),
        app_id: "test.notes".to_owned(),
        min_size: None,
        placement,
        draws_decorations: false,
    })
}

fn create(surface: SurfaceId, role: Role) -> PlatformRequest {
    PlatformRequest::Surface(SurfaceRequest::Create {
        surface,
        spec: spec(role),
    })
}

fn configured(surface: SurfaceId, width: f64, height: f64, window: Option<WindowState>) -> Seen {
    Seen::Surface(
        surface,
        SurfaceEvent::Configured {
            width: Some(Dp::new(width)),
            height: Some(Dp::new(height)),
            token: None,
            window,
        },
    )
}

fn tiled_window() -> WindowState {
    WindowState {
        tiled: Edges::all(),
        ..WindowState::default()
    }
}

struct Hosting {
    host: WebHost,
    surface: SurfaceId,
}

impl Hosting {
    fn laid_out() -> TestResult<Self> {
        Self::laid_out_with(ShortcutModifier::Control)
    }

    fn laid_out_with(shortcut: ShortcutModifier) -> TestResult<Self> {
        let mut host = WebHost::new(OUTPUT, shortcut);
        assert_eq!(
            seen(host.change_layout(layout(400.0, 300.0, 2.0))?).len(),
            3
        );
        Ok(Self {
            host,
            surface: issued_surface_id(0)?,
        })
    }

    fn shown() -> TestResult<Self> {
        Self::shown_with(ShortcutModifier::Control)
    }

    fn shown_with(shortcut: ShortcutModifier) -> TestResult<Self> {
        let mut hosting = Self::laid_out_with(shortcut)?;
        let surface = hosting.surface;
        assert_eq!(
            seen(
                hosting
                    .host
                    .request(create(surface, window_role(WindowPlacement::Windowed)))?
            )
            .len(),
            7
        );
        Ok(hosting)
    }

    fn focused() -> TestResult<Self> {
        Self::focused_with(ShortcutModifier::Control)
    }

    fn focused_with(shortcut: ShortcutModifier) -> TestResult<Self> {
        let mut hosting = Self::shown_with(shortcut)?;
        assert_eq!(seen(hosting.host.change_focus(true)).len(), 1);
        Ok(hosting)
    }

    fn request(&mut self, request: PlatformRequest) -> TestResult<Vec<Seen>> {
        Ok(seen(self.host.request(request)?))
    }

    fn key(
        &mut self,
        code: &str,
        key: &str,
        phase: KeyPhase,
    ) -> TestResult<(Vec<Seen>, DefaultAction)> {
        self.key_with(code, key, KeyboardModifiers::default(), phase)
    }

    fn key_with(
        &mut self,
        code: &str,
        key: &str,
        modifiers: KeyboardModifiers,
        phase: KeyPhase,
    ) -> TestResult<(Vec<Seen>, DefaultAction)> {
        self.key_input(&KeyboardInput {
            code: code.to_owned(),
            key: key.to_owned(),
            modifiers,
            phase,
            composing: false,
        })
    }

    fn key_input(&mut self, input: &KeyboardInput) -> TestResult<(Vec<Seen>, DefaultAction)> {
        let handling = self.host.key(input)?;
        Ok((seen(handling.outputs), handling.default_action))
    }

    fn open_text_session(&mut self) -> TestResult<Vec<Seen>> {
        let text = SurroundingText::new("ab".into(), 2, 2)?;
        self.request(PlatformRequest::TextInput(TextInputRequest {
            surface: self.surface,
            session: Some(TextSession {
                id: SessionId(1),
                presses: FieldPresses(0),
                hints: TextHints::default(),
                multiline: false,
                text: FieldText::Surrounding(text),
                caret_rect: None,
            }),
        }))
    }

    fn mouse(&mut self, phase: PointerPhase, buttons: u16) -> TestResult<Vec<Seen>> {
        Ok(seen(self.host.pointer(&PointerInput {
            id: 1,
            device: PointerType::Mouse,
            phase,
            buttons,
            x: 10.0,
            y: 20.0,
            time: DomTimestamp(5.0),
        })?))
    }
}

fn pressed_key(code: u32, key: Key, text: Option<&str>, serial: u64) -> Seen {
    Seen::Device(DeviceEvent::Key {
        keyboard: KEYBOARD,
        code,
        stroke: KeyStroke {
            key: Some(key),
            text: text.map(str::to_owned),
        },
        action: KeyAction::Pressed(InputSerial(serial)),
    })
}

fn released_key(code: u32, key: Option<Key>, text: Option<&str>) -> Seen {
    Seen::Device(DeviceEvent::Key {
        keyboard: KEYBOARD,
        code,
        stroke: KeyStroke {
            key,
            text: text.map(str::to_owned),
        },
        action: KeyAction::Released,
    })
}

fn modifiers_now(modifiers: InputModifiers) -> Seen {
    Seen::Device(DeviceEvent::Modifiers {
        keyboard: KEYBOARD,
        modifiers,
    })
}

fn at() -> Point {
    Point::new(Dp::new(10.0), Dp::new(20.0))
}

mod accessibility;
mod animation_frames;
mod describing_the_host;
mod hosting_a_surface;
mod keyboard;
mod laying_out_the_canvas;
mod pointing;
mod text_input;
