// SPDX-License-Identifier: GPL-3.0-only
use lavashell_actor::{Merge, MergeEffect};
use lavashell_core::geometry::Point;
use lavashell_core::keyboard::KeyStroke;
use lavashell_core::surface::SurfaceId;
use lavashell_core::ui::{InputModifiers, PointerButton, PointerKind, TouchId};
use lavashell_core::view::{Cursor, InputTime, TouchSample};

mod serials;

pub use serials::InputSerials;

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct PointerDevice(pub u64);

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct KeyboardDevice(pub u64);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct InputSerial(pub u64);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PointerPress {
    pub pointer: PointerDevice,
    pub serial: InputSerial,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct KeyPress {
    pub keyboard: KeyboardDevice,
    pub serial: InputSerial,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum InputPress {
    Pointer(PointerPress),
    Key(KeyPress),
}

impl InputPress {
    #[must_use]
    pub const fn serial(self) -> InputSerial {
        match self {
            Self::Pointer(press) => press.serial,
            Self::Key(press) => press.serial,
        }
    }

    #[must_use]
    pub fn made_by_pointer(self, pointer: PointerDevice) -> bool {
        matches!(self, Self::Pointer(press) if press.pointer == pointer)
    }

    #[must_use]
    pub fn made_by_keyboard(self, keyboard: KeyboardDevice) -> bool {
        matches!(self, Self::Key(press) if press.keyboard == keyboard)
    }
}

impl From<PointerPress> for InputPress {
    fn from(press: PointerPress) -> Self {
        Self::Pointer(press)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PressState {
    Pressed,
    Released,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum KeyAction {
    Pressed(InputSerial),
    Repeated,
    Released,
}

impl KeyAction {
    #[must_use]
    pub fn press_state(self) -> PressState {
        match self {
            Self::Pressed(_) | Self::Repeated => PressState::Pressed,
            Self::Released => PressState::Released,
        }
    }
}

#[derive(Debug, PartialEq)]
pub enum DeviceEvent {
    PointerEnter {
        pointer: PointerDevice,
        surface: SurfaceId,
        at: Point,
    },
    PointerLeave {
        pointer: PointerDevice,
    },
    PointerMotion {
        pointer: PointerDevice,
        at: Point,
    },
    Button {
        pointer: PointerDevice,
        button: PointerButton,
        state: PressState,
        at: Point,
        time: InputTime,
        serial: InputSerial,
    },
    Axis {
        pointer: PointerDevice,
        at: Point,
        delta: Point,
    },
    Key {
        keyboard: KeyboardDevice,
        code: u32,
        stroke: KeyStroke,
        action: KeyAction,
    },
    Modifiers {
        keyboard: KeyboardDevice,
        modifiers: InputModifiers,
    },
    CapsLock {
        keyboard: KeyboardDevice,
        engaged: bool,
    },
    KeyboardFocus {
        keyboard: KeyboardDevice,
        surface: Option<SurfaceId>,
    },
    PointerRemoved(PointerDevice),
    KeyboardRemoved(KeyboardDevice),
    TouchDown {
        surface: SurfaceId,
        sample: TouchSample,
    },
    TouchMotion(Vec<TouchMotion>),
    TouchUp(TouchSample),
    TouchCancel(TouchId),
}

#[derive(Debug, PartialEq)]
pub struct TouchMotion {
    pub touches: Vec<MovingTouch>,
    pub earlier: Vec<TouchFrame>,
    pub latest: TouchFrame,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct MovingTouch {
    pub id: TouchId,
    pub kind: PointerKind,
}

#[derive(Debug, PartialEq)]
pub struct TouchFrame {
    pub time: InputTime,
    pub positions: Vec<Point>,
}

impl TouchMotion {
    pub fn moves(&self) -> impl Iterator<Item = TouchSample> + '_ {
        (self.earlier.iter().chain([&self.latest])).flat_map(|frame| {
            (self.touches.iter().zip(&frame.positions)).map(|(touch, &at)| TouchSample {
                id: touch.id,
                at,
                kind: touch.kind,
                time: frame.time,
            })
        })
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum DeviceEventKey {
    PointerPosition(PointerDevice),
    Scroll(PointerDevice),
    TouchPositions,
}

impl Merge for DeviceEvent {
    type Key = DeviceEventKey;

    fn effect(&self) -> MergeEffect<DeviceEventKey> {
        match self {
            Self::PointerMotion { pointer, .. } => MergeEffect::OverwritesAndFences {
                key: DeviceEventKey::PointerPosition(*pointer),
                fenced: DeviceEventKey::Scroll(*pointer),
            },
            Self::Axis { pointer, .. } => MergeEffect::OverwritesAndFences {
                key: DeviceEventKey::Scroll(*pointer),
                fenced: DeviceEventKey::PointerPosition(*pointer),
            },
            Self::TouchMotion(_) => MergeEffect::Overwrites(DeviceEventKey::TouchPositions),
            _ => MergeEffect::Appends,
        }
    }

    fn absorb(&mut self, later: Self) {
        match (self, later) {
            (
                Self::Axis { at, delta, .. },
                Self::Axis {
                    at: later_at,
                    delta: later_delta,
                    ..
                },
            ) => {
                *at = later_at;
                *delta = delta.offset(later_delta.x, later_delta.y);
            }
            (Self::TouchMotion(motions), Self::TouchMotion(later)) => motions.extend(later),
            (earlier, later) => *earlier = later,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum InputRequest {
    SetCursor(PointerDevice, Cursor),
}

impl Merge for InputRequest {
    type Key = PointerDevice;

    fn effect(&self) -> MergeEffect<PointerDevice> {
        match *self {
            Self::SetCursor(pointer, _) => MergeEffect::Overwrites(pointer),
        }
    }
}
