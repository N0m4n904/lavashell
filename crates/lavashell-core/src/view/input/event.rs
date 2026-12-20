// SPDX-License-Identifier: GPL-3.0-only
use crate::geometry::Point;
use crate::keyboard::{Key, Shortcut};
use crate::ui::{InputKind, PointerButton};
use crate::view::InputEvent;
use crate::view::focus::FocusSource;

#[derive(Clone, Copy)]
pub(super) enum KeyboardKind {
    Key,
    Text,
}

impl KeyboardKind {
    pub(super) const fn input_kind(self) -> InputKind {
        match self {
            Self::Key => InputKind::Key,
            Self::Text => InputKind::Text,
        }
    }
}

impl InputEvent {
    #[must_use]
    pub fn pressed_by(button: PointerButton, at: Point) -> Option<Self> {
        match button {
            PointerButton::Primary => Some(Self::Press(at)),
            PointerButton::Secondary => Some(Self::Context(at)),
            PointerButton::Tertiary | PointerButton::Other => None,
        }
    }

    pub(super) fn focus_source(&self) -> Option<FocusSource> {
        match self {
            Self::Key { .. } | Self::Shortcut(_) | Self::Text(_) => Some(FocusSource::Key),
            Self::Press(_) | Self::TouchDown(_) | Self::Context(_) => Some(FocusSource::Pointer),
            Self::Leave
            | Self::CancelPointer
            | Self::TouchCancel(_)
            | Self::WindowFocus(_)
            | Self::KeyRelease(_)
            | Self::Modifiers(_)
            | Self::CapsLock(_)
            | Self::Move(_)
            | Self::TouchMove(_)
            | Self::Release(_)
            | Self::TouchUp(_)
            | Self::Scroll { .. } => None,
        }
    }

    pub(super) fn shortcut(&self) -> Option<Shortcut> {
        match self {
            Self::Shortcut(shortcut) => Some(*shortcut),
            Self::Key { key, shift } => Some(Shortcut {
                shift: *shift,
                ..Shortcut::key(*key)
            }),
            Self::Text(text) => {
                let mut characters = text.chars();
                let character = characters.next()?;
                characters
                    .next()
                    .is_none()
                    .then(|| Shortcut::key(Key::Character(character)))
            }
            _ => None,
        }
    }

    pub(super) fn keyboard_kind(&self) -> Option<KeyboardKind> {
        match self {
            Self::Key { .. } | Self::Shortcut(_) => Some(KeyboardKind::Key),
            Self::Text(_) => Some(KeyboardKind::Text),
            Self::Leave
            | Self::CancelPointer
            | Self::WindowFocus(_)
            | Self::KeyRelease(_)
            | Self::Modifiers(_)
            | Self::CapsLock(_)
            | Self::Context(_)
            | Self::Move(_)
            | Self::Press(_)
            | Self::Release(_)
            | Self::TouchDown(_)
            | Self::TouchMove(_)
            | Self::TouchUp(_)
            | Self::TouchCancel(_)
            | Self::Scroll { .. } => None,
        }
    }

    pub(super) fn typed_text(&self) -> Option<&str> {
        match self {
            Self::Text(text) => Some(text),
            Self::Key {
                key: Key::Space, ..
            } => Some(" "),
            _ => None,
        }
    }
}
