// SPDX-License-Identifier: GPL-3.0-only
use crate::surface_records::SurfaceRecords;
use crate::window_control::begin_window_grab;
use lavashell_core::geometry::Point;
use lavashell_core::keyboard::KeyStroke;
use lavashell_core::surface::SurfaceId;
use lavashell_core::ui::{InputModifiers, PointerButton};
use lavashell_core::view::{Cursor, InputEvent, InputTime};
use lavashell_core::window::WindowRegionPress;
use lavashell_platform::{
    DeviceEvent, InputPress, InputRequest, InputSerial, KeyAction, KeyPress, KeyboardDevice,
    PlatformRequest, PointerDevice, PointerPress, PressState, TouchMotion,
};
pub(crate) use shown_cursors::ShownCursors;
use std::collections::BTreeMap;
use touch::TouchPoints;

mod shown_cursors;
mod touch;

pub type InputFilter = Box<dyn FnMut(SurfaceId, InputEvent) -> Option<InputEvent>>;

#[derive(Debug, PartialEq)]
pub(crate) enum RoutedInput {
    Input {
        surface: SurfaceId,
        input: InputEvent,
        pointer: Option<PointerDevice>,
    },
    Press {
        surface: SurfaceId,
        press: PointerPress,
        button: PointerButton,
        at: Point,
        time: InputTime,
    },
    Cancel {
        surface: SurfaceId,
        pointer: PointerDevice,
    },
}

impl RoutedInput {
    pub fn deliver(
        self,
        records: &mut SurfaceRecords,
        cursors: &mut ShownCursors,
    ) -> Option<PlatformRequest> {
        match self {
            Self::Input {
                surface,
                input,
                pointer,
            } => deliver_input(records, cursors, surface, input, pointer),
            Self::Press {
                surface,
                press,
                button,
                at,
                time,
            } => match records.press_window_region(surface, at, button, time) {
                Some(WindowRegionPress::Grab(grab)) => {
                    cancel_pointer(records, surface);
                    let request = begin_window_grab(surface, press, grab);
                    Some(PlatformRequest::WindowControl(request))
                }
                Some(
                    WindowRegionPress::HeldForMove
                    | WindowRegionPress::Requested
                    | WindowRegionPress::Intercepted,
                ) => None,
                None => (InputEvent::pressed_by(button, at)).and_then(|input| {
                    deliver_input(records, cursors, surface, input, Some(press.pointer))
                }),
            },
            Self::Cancel { surface, .. } => {
                cancel_pointer(records, surface);
                None
            }
        }
    }
}

fn deliver_input(
    records: &mut SurfaceRecords,
    cursors: &mut ShownCursors,
    surface: SurfaceId,
    input: InputEvent,
    pointer: Option<PointerDevice>,
) -> Option<PlatformRequest> {
    records.open_view_mut(surface)?.input(input);
    records.deliver_to_guests();
    let cursor = records.cursor(surface)?;
    pointer
        .map(|pointer| cursors.show(pointer, cursor))
        .map(PlatformRequest::Input)
}

fn cancel_pointer(records: &mut SurfaceRecords, surface: SurfaceId) {
    if let Some(view) = records.open_view_mut(surface) {
        view.input(InputEvent::CancelPointer);
    }
}

#[derive(Clone, Copy)]
enum Interaction {
    TakesOver,
    OnlyInteracting,
}

#[derive(Default)]
struct KeyboardState {
    focus: Option<SurfaceId>,
    modifiers: InputModifiers,
}

pub(crate) struct InputRouter {
    pointers: BTreeMap<PointerDevice, SurfaceId>,
    interactions: BTreeMap<SurfaceId, PointerDevice>,
    last_presses: BTreeMap<SurfaceId, InputPress>,
    keyboards: BTreeMap<KeyboardDevice, KeyboardState>,
    touches: TouchPoints,
    cursors: ShownCursors,
    filter: Option<InputFilter>,
}

impl InputRouter {
    #[must_use]
    pub fn new(filter: Option<InputFilter>) -> Self {
        Self {
            pointers: BTreeMap::new(),
            interactions: BTreeMap::new(),
            last_presses: BTreeMap::new(),
            keyboards: BTreeMap::new(),
            touches: TouchPoints::default(),
            cursors: ShownCursors::default(),
            filter,
        }
    }

    pub fn route(&mut self, event: DeviceEvent) -> Vec<RoutedInput> {
        match event {
            DeviceEvent::PointerEnter {
                pointer,
                surface,
                at,
            } => {
                let _earlier_surface_of_pointer = self.pointers.insert(pointer, surface);
                self.route_pointer_input(pointer, Interaction::TakesOver, InputEvent::Move(at))
            }
            DeviceEvent::PointerMotion { pointer, at } => {
                self.route_pointer_input(pointer, Interaction::TakesOver, InputEvent::Move(at))
            }
            DeviceEvent::PointerLeave { pointer } => {
                let left = self.route_pointer_input(
                    pointer,
                    Interaction::OnlyInteracting,
                    InputEvent::Leave,
                );
                let _surface_left_by_pointer = self.pointers.remove(&pointer);
                self.cursors.forget(pointer);
                left
            }
            DeviceEvent::Button {
                pointer,
                button,
                state,
                at,
                time,
                serial,
            } => self.route_button(pointer, button, state, at, time, serial),
            DeviceEvent::Axis { pointer, at, delta } => {
                let scroll = InputEvent::Scroll { at, delta };
                self.route_pointer_input(pointer, Interaction::TakesOver, scroll)
            }
            DeviceEvent::Key {
                keyboard,
                stroke,
                action,
                ..
            } => self
                .route_key(keyboard, stroke, action)
                .into_iter()
                .collect(),
            DeviceEvent::Modifiers {
                keyboard,
                modifiers,
            } => {
                let keyboard_state = self.keyboards.entry(keyboard).or_default();
                keyboard_state.modifiers = modifiers;
                let changed = InputEvent::Modifiers(modifiers);
                (keyboard_state.focus)
                    .map(|surface| input_without_pointer(surface, changed))
                    .into_iter()
                    .collect()
            }
            DeviceEvent::CapsLock { keyboard, engaged } => {
                let focus = self.keyboards.get(&keyboard).and_then(|state| state.focus);
                (focus.and_then(|surface| {
                    let input = self.filtered(surface, InputEvent::CapsLock(engaged))?;
                    Some(input_without_pointer(surface, input))
                }))
                .into_iter()
                .collect()
            }
            DeviceEvent::KeyboardFocus { keyboard, surface } => {
                self.focus_keyboard(keyboard, surface)
            }
            DeviceEvent::PointerRemoved(pointer) => self.remove_pointer(pointer),
            DeviceEvent::KeyboardRemoved(keyboard) => {
                let left = self.focus_keyboard(keyboard, None);
                let _state_of_removed_keyboard = self.keyboards.remove(&keyboard);
                self.last_presses
                    .retain(|_, press| !press.made_by_keyboard(keyboard));
                left
            }
            DeviceEvent::TouchDown { surface, sample } => vec![self.touches.down(surface, sample)],
            DeviceEvent::TouchMotion(motions) => (motions.iter().flat_map(TouchMotion::moves))
                .filter_map(|moved| self.touches.motion(moved))
                .collect(),
            DeviceEvent::TouchUp(sample) => self.touches.up(sample).into_iter().collect(),
            DeviceEvent::TouchCancel(touch) => self.touches.cancel(touch).into_iter().collect(),
        }
    }

    #[must_use]
    pub fn keyboard_focus(&self, keyboard: KeyboardDevice) -> Option<SurfaceId> {
        self.keyboards.get(&keyboard)?.focus
    }

    #[must_use]
    pub fn is_keyboard_focused(&self, surface: SurfaceId) -> bool {
        (self.keyboards.values()).any(|keyboard| keyboard.focus == Some(surface))
    }

    #[must_use]
    pub fn pointer_surface(&self, pointer: PointerDevice) -> Option<SurfaceId> {
        self.pointers.get(&pointer).copied()
    }

    pub fn shown_cursors_mut(&mut self) -> &mut ShownCursors {
        &mut self.cursors
    }

    pub fn changed_cursors(&mut self, surface: SurfaceId, cursor: Cursor) -> Vec<InputRequest> {
        (self.pointers.iter())
            .filter(|&(_, &under)| under == surface)
            .filter_map(|(&pointer, _)| self.cursors.show_changed(pointer, cursor))
            .collect()
    }

    #[must_use]
    pub fn interacting_pointer(&self, surface: SurfaceId) -> Option<PointerDevice> {
        self.interactions.get(&surface).copied()
    }

    #[must_use]
    pub fn last_press(&self, surface: SurfaceId) -> Option<InputPress> {
        self.last_presses.get(&surface).copied()
    }

    pub fn forget_surface(&mut self, surface: SurfaceId) {
        let _pointer_of_ended_interaction = self.interactions.remove(&surface);
        let _press_on_forgotten_surface = self.last_presses.remove(&surface);
        self.pointers.retain(|_, &mut under| under != surface);
        self.touches.forget_surface(surface);
    }

    fn route_pointer_input(
        &mut self,
        pointer: PointerDevice,
        interaction: Interaction,
        input: InputEvent,
    ) -> Vec<RoutedInput> {
        self.route_pointer(pointer, interaction, |surface| {
            Some(input_with_pointer(surface, input, pointer))
        })
    }

    fn route_pointer(
        &mut self,
        pointer: PointerDevice,
        interaction: Interaction,
        routed: impl FnOnce(SurfaceId) -> Option<RoutedInput>,
    ) -> Vec<RoutedInput> {
        let Some(&surface) = self.pointers.get(&pointer) else {
            return Vec::new();
        };
        let cancel = match interaction {
            Interaction::OnlyInteracting if self.interacting_pointer(surface) != Some(pointer) => {
                return Vec::new();
            }
            Interaction::OnlyInteracting => None,
            Interaction::TakesOver => (self.interactions.insert(surface, pointer))
                .filter(|&previous| previous != pointer)
                .map(|previous| RoutedInput::Cancel {
                    surface,
                    pointer: previous,
                }),
        };
        cancel.into_iter().chain(routed(surface)).collect()
    }

    fn route_button(
        &mut self,
        pointer: PointerDevice,
        button: PointerButton,
        state: PressState,
        at: Point,
        time: InputTime,
        serial: InputSerial,
    ) -> Vec<RoutedInput> {
        let interaction = match state {
            PressState::Pressed => Interaction::TakesOver,
            PressState::Released => Interaction::OnlyInteracting,
        };
        let press = PointerPress { pointer, serial };
        if let (PressState::Pressed, Some(&surface)) = (state, self.pointers.get(&pointer)) {
            let _earlier_press_on_surface = self.last_presses.insert(surface, press.into());
        }
        self.route_pointer(pointer, interaction, |surface| match state {
            PressState::Pressed => Some(RoutedInput::Press {
                surface,
                press,
                button,
                at,
                time,
            }),
            PressState::Released => (button == PointerButton::Primary)
                .then(|| input_with_pointer(surface, InputEvent::Release(at), pointer)),
        })
    }

    fn focus_keyboard(
        &mut self,
        keyboard: KeyboardDevice,
        surface: Option<SurfaceId>,
    ) -> Vec<RoutedInput> {
        let before: Vec<_> = (self.keyboard_focus(keyboard).into_iter().chain(surface))
            .map(|known| (known, self.is_keyboard_focused(known)))
            .collect();
        self.keyboards.entry(keyboard).or_default().focus = surface;
        (before.into_iter())
            .filter(|&(known, focused)| self.is_keyboard_focused(known) != focused)
            .map(|(known, lost)| input_without_pointer(known, InputEvent::WindowFocus(!lost)))
            .collect()
    }

    fn route_key(
        &mut self,
        keyboard: KeyboardDevice,
        stroke: KeyStroke,
        action: KeyAction,
    ) -> Option<RoutedInput> {
        let &KeyboardState { focus, modifiers } = self.keyboards.get(&keyboard)?;
        let surface = focus?;
        if let KeyAction::Pressed(serial) = action {
            let press = InputPress::Key(KeyPress { keyboard, serial });
            let _earlier_press_on_surface = self.last_presses.insert(surface, press);
        }
        let input = match action.press_state() {
            PressState::Pressed => {
                self.filtered(surface, InputEvent::from_key_press(stroke, modifiers)?)?
            }
            PressState::Released => InputEvent::from_key_release(&stroke)?,
        };
        Some(input_without_pointer(surface, input))
    }

    fn filtered(&mut self, surface: SurfaceId, input: InputEvent) -> Option<InputEvent> {
        match &mut self.filter {
            Some(filter) => filter(surface, input),
            None => Some(input),
        }
    }

    fn remove_pointer(&mut self, pointer: PointerDevice) -> Vec<RoutedInput> {
        let _surface_under_removed_pointer = self.pointers.remove(&pointer);
        self.cursors.forget(pointer);
        let cancels = (self.interactions.iter())
            .filter(|&(_, &interacting)| interacting == pointer)
            .map(|(&surface, _)| RoutedInput::Cancel { surface, pointer })
            .collect();
        self.interactions
            .retain(|_, &mut interacting| interacting != pointer);
        self.last_presses
            .retain(|_, press| !press.made_by_pointer(pointer));
        cancels
    }
}

fn input_with_pointer(
    surface: SurfaceId,
    input: InputEvent,
    pointer: PointerDevice,
) -> RoutedInput {
    RoutedInput::Input {
        surface,
        input,
        pointer: Some(pointer),
    }
}

fn input_without_pointer(surface: SurfaceId, input: InputEvent) -> RoutedInput {
    RoutedInput::Input {
        surface,
        input,
        pointer: None,
    }
}

#[cfg(test)]
mod tests;
