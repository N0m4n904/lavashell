// SPDX-License-Identifier: GPL-3.0-only
mod event;

use super::focus::KeyboardFocus;
use super::graft::{ForwardedKeys, FromWindow, GraftBox, GraftFollowers, Reply};
use super::hover_followers::{FollowedHovers, HoverFollowerHit};
use super::modal_focus::ModalFocusReturns;
use super::moving::Moving;
use super::navigation::{FocusDirection, InputFilterMasks};
use super::pointers::Pointer;
use super::pointers::PointerSample;
use super::propagation::{Bubble, Delivery};
use super::window_menu_key::WindowMenuKey;
use super::window_presses::DragRegionPresses;
use super::{CursorHit, Hit, InputEvent, PaintedHit, PassiveHit, View, WindowRegionHit};
use crate::geometry::Point;
use crate::input_method::TextAction;
use crate::keyboard::{Key, Shortcut};
use crate::ui::{
    Action, ComposedShortcut, ContextRequest, Gestures, InputKind, InputModifiers, Lines, NodeId,
    NodeKind, PointerId,
};
use event::KeyboardKind;
use std::borrow::Cow;
use std::collections::BTreeMap;

#[derive(Default)]
pub(super) struct InputRouting {
    pub pointers: BTreeMap<PointerId, Pointer>,
    pub modifiers: InputModifiers,
    pub focus: KeyboardFocus,
    pub modal_root: Option<NodeId>,
    pub modal_focus: ModalFocusReturns,
    pub shortcuts: Vec<(Shortcut, Action)>,
    pub root_shortcuts: Vec<ComposedShortcut>,
    pub hits: Vec<Hit>,
    pub tooltips: Vec<PassiveHit>,
    pub hover_targets: Vec<PassiveHit>,
    pub hover_followers: Vec<HoverFollowerHit>,
    pub followed_hovers: FollowedHovers,
    pub cursor_hits: Vec<CursorHit>,
    pub window_regions: Vec<WindowRegionHit>,
    pub painted_hits: Vec<PaintedHit>,
    pub input_filter_masks: Option<InputFilterMasks>,
    pub moving: Moving,
    pub drag_region_presses: DragRegionPresses,
    pub window_menu_key: WindowMenuKey,
    pub graft_boxes: Vec<GraftBox>,
    pub forwarded_keys: ForwardedKeys,
    pub graft_followers: GraftFollowers,
}

impl InputRouting {
    pub(super) fn invalidate_input_filter_masks(&mut self) {
        self.input_filter_masks = None;
    }

    pub(super) fn shut_off_hits_below_modal(&mut self) {
        self.painted_hits.retain(|hit| !hit.shut_off_by_modal());
    }

    pub(super) fn takes_focus(&self, node: NodeId) -> bool {
        self.hits.iter().any(|hit| hit.focusable && hit.id == node)
    }
}

struct KeyboardReach {
    kind: KeyboardKind,
    key: Option<Bubble>,
    text: Option<Bubble>,
}

impl KeyboardReach {
    fn of(&self, kind: KeyboardKind) -> Option<&Bubble> {
        match kind {
            KeyboardKind::Key => self.key.as_ref(),
            KeyboardKind::Text => self.text.as_ref(),
        }
    }

    fn delivered(&self) -> Option<&Bubble> {
        self.of(self.kind)
    }

    fn targets(&self, kind: KeyboardKind, index: usize) -> bool {
        self.of(kind).is_some_and(|bubble| bubble.target() == index)
    }

    fn contains(&self, kind: KeyboardKind, index: usize) -> bool {
        self.of(kind).is_some_and(|bubble| bubble.contains(index))
    }
}

enum KeyOnNode {
    Taken,
    LeftToActivation,
    Passed,
}

#[derive(Clone, Copy)]
pub(super) struct FocusedText {
    pub index: usize,
    pub takes_line_breaks: bool,
}

impl View {
    pub fn input(&mut self, input: InputEvent) {
        self.handle(input, None, &mut FromWindow);
        self.finish_handling();
    }

    pub(super) fn handle(
        &mut self,
        mut input: InputEvent,
        action: Option<TextAction>,
        reply: &mut dyn Reply,
    ) {
        self.sanitize_interactions();
        if self.interaction_input(&input) {
            return;
        }
        if let Some(source) = input.focus_source() {
            self.end_composition();
            self.redraw |= self.routing.focus.record_source(source);
        }
        if self.key_consumed_by_text_drag(&input) {
            return;
        }
        self.refresh_stale_accessibility();
        match input.keyboard_kind() {
            Some(kind) => {
                let delivered = match self.deliver_to_focus(&input, kind.input_kind()) {
                    Delivery::Intercepted => return,
                    Delivery::Unreached => None,
                    Delivery::Bubbling(bubble) => Some(bubble),
                };
                if let Some(bubble) = &delivered
                    && self.offer_keyboard_to_graft(bubble.target(), &input, reply)
                {
                    return;
                }
                let reach = self.keyboard_reach(kind, delivered);
                if !self.reached_key_input(&mut input, &reach, action)
                    && !self.navigation_key(&input, &reach)
                {
                    reply.leave_unhandled();
                }
            }
            None => self.pointer_input(&input, reply),
        }
        self.sanitize_interactions();
    }

    pub(super) fn resume_keyboard_input(&mut self, graft: usize, input: &InputEvent) -> bool {
        let Some(kind) = input.keyboard_kind() else {
            return false;
        };
        let reach = KeyboardReach {
            kind,
            key: self.bubble_above(graft, InputKind::Key),
            text: self.bubble_above(graft, InputKind::Text),
        };
        self.key_input(input, &reach, None, None) || self.navigation_key(input, &reach)
    }

    fn keyboard_reach(&self, kind: KeyboardKind, delivered: Option<Bubble>) -> KeyboardReach {
        let (key, text) = match kind {
            KeyboardKind::Key => (delivered, self.focus_bubble(InputKind::Text)),
            KeyboardKind::Text => (self.focus_bubble(InputKind::Key), delivered),
        };
        KeyboardReach { kind, key, text }
    }

    fn reached_key_input(
        &mut self,
        input: &mut InputEvent,
        reach: &KeyboardReach,
        action: Option<TextAction>,
    ) -> bool {
        let focused =
            (self.focused_text()).filter(|focused| reach.targets(reach.kind, focused.index));
        if let Some(focused) = focused
            && (input.typed_text().is_none() || reach.targets(KeyboardKind::Text, focused.index))
            && (self.protected_input(input) || self.edit_input(input, focused))
        {
            return true;
        }
        self.key_input(input, reach, focused, action)
    }

    pub(super) fn focused_text(&self) -> Option<FocusedText> {
        let index = (self.routing.hits.iter())
            .filter(|hit| Some(hit.id) == self.routing.focus.node())
            .find_map(|hit| hit.input)?
            .index;
        let takes_line_breaks = match &self.nodes[index].kind {
            NodeKind::TextInput { content, .. } => content.lines() == Lines::Several,
            NodeKind::Text(..) => true,
            _ => false,
        };
        Some(FocusedText {
            index,
            takes_line_breaks,
        })
    }

    fn key_consumed_by_text_drag(&mut self, input: &InputEvent) -> bool {
        if !matches!(
            input,
            InputEvent::Key { .. } | InputEvent::Shortcut(_) | InputEvent::Text(_)
        ) {
            return false;
        }
        let escape = input
            .shortcut()
            .is_some_and(|shortcut| shortcut.key == Key::Escape);
        let dragging = self.editing.text_drag_in_progress();
        self.cancel_text_drag();
        dragging && escape
    }

    fn edit_input(&mut self, input: &InputEvent, focused: FocusedText) -> bool {
        if let Some(text) = input.typed_text() {
            let text = self.normalize_for_field(focused.index, text);
            self.edit(|edit, value| edit.replace(value, &text));
            return true;
        }
        match input {
            InputEvent::Key { key, shift }
                if matches!(
                    key,
                    Key::Left | Key::Right | Key::Home | Key::End | Key::Backspace | Key::Delete
                ) || focused.takes_line_breaks && matches!(key, Key::Up | Key::Down) =>
            {
                let id = self.nodes[focused.index].id;
                let before = self.text_value(focused.index).map(Cow::into_owned);
                let geometry = (self.editing.positions.get(&id))
                    .filter(|p| before.as_deref() == Some(p.value.as_str()))
                    .map(|p| p.geometry.clone());
                self.edit(|edit, value| match &geometry {
                    Some(geometry) => edit.shaped_key(value, *key, *shift, geometry),
                    None => edit.key(value, *key, *shift),
                });
                let removed = self.text_value(focused.index).as_deref() != before.as_deref();
                return removed || !matches!(key, Key::Backspace | Key::Delete);
            }
            InputEvent::Key {
                key: Key::Enter,
                shift: true,
            } if focused.takes_line_breaks => self.edit(|edit, value| edit.replace(value, "\n")),
            InputEvent::Shortcut(Shortcut {
                key: key @ (Key::Home | Key::End),
                control: true,
                shift,
                ..
            }) => {
                let end = *key == Key::End;
                self.edit(|edit, value| edit.move_to(if end { value.len() } else { 0 }, *shift));
            }
            InputEvent::Shortcut(Shortcut {
                key: Key::Character('a'),
                control: true,
                ..
            }) => self.edit(|edit, value| edit.select_all(value)),
            _ => return false,
        }
        true
    }

    fn key_input(
        &mut self,
        input: &InputEvent,
        reach: &KeyboardReach,
        focused: Option<FocusedText>,
        action: Option<TextAction>,
    ) -> bool {
        let shortcut = input.shortcut();
        let text = input.typed_text().filter(|text| !text.is_empty());
        if (text.is_some() || shortcut.is_some())
            && self.bubble_keyboard_input(reach, text, shortcut)
        {
            self.redraw = true;
            return true;
        }
        if let Some(focused) = focused
            && matches!(
                input,
                InputEvent::Key {
                    key: Key::Enter,
                    ..
                }
            )
        {
            let field_action = || {
                (!focused.takes_line_breaks)
                    .then(|| self.focused_hints().and_then(|hints| hints.action))
                    .flatten()
            };
            if let Some(action) = action.or_else(field_action) {
                self.finish_text_action(action);
                return true;
            }
            if focused.takes_line_breaks {
                self.edit(|edit, value| edit.replace(value, "\n"));
                return true;
            }
        }
        if let Some(shortcut) = shortcut
            && (focused.is_none() || shortcut.key == Key::Escape)
            && let Some((_, action)) =
                (self.routing.shortcuts.iter().rev()).find(|(bound, _)| *bound == shortcut)
        {
            action.borrow_mut()();
            self.redraw = true;
            return true;
        }
        shortcut.is_some_and(|shortcut| self.request_window_menu_from_key(shortcut))
    }

    fn navigation_key(&mut self, input: &InputEvent, reach: &KeyboardReach) -> bool {
        match *input {
            InputEvent::Key {
                key: Key::Tab,
                shift,
            } => {
                let direction = if shift {
                    FocusDirection::Backward
                } else {
                    FocusDirection::Forward
                };
                let next = self.next_focus(direction, |_, _| true);
                next.map(|next| self.cycle_focus_to(next)).is_some()
            }
            InputEvent::Key {
                key: key @ (Key::Enter | Key::Space),
                ..
            } => {
                let focus = self.routing.focus.node();
                let focus_reached = (reach.of(KeyboardKind::Key))
                    .is_some_and(|bubble| Some(self.nodes[bubble.target()].id) == focus);
                let activates = focus_reached && self.begin_keyboard_activation(key);
                if activates && let Some(focus) = focus {
                    self.activate_node(focus, None);
                }
                activates
            }
            _ => false,
        }
    }

    fn pointer_input(&mut self, input: &InputEvent, reply: &mut dyn Reply) {
        match *input {
            InputEvent::Modifiers(modifiers) => self.routing.modifiers = modifiers,
            InputEvent::Context(p) => {
                let handled = match self.deliver_at(p, input, InputKind::Pointer) {
                    Delivery::Intercepted => true,
                    Delivery::Unreached => false,
                    Delivery::Bubbling(bubble) => self.request_context(bubble.target(), p, reply),
                };
                if !handled {
                    reply.leave_unhandled();
                }
                self.redraw = true;
            }
            InputEvent::Leave => {
                self.routing.drag_region_presses.release();
                self.cancel_text_drag();
                if let Some(primary) = self.routing.pointers.get_mut(&PointerId::Primary) {
                    primary.hover = None;
                }
                self.redraw = true;
            }
            InputEvent::Move(p) => {
                if !self.moved_window_from_drag_region_press(p) {
                    self.move_pointer(PointerSample::Primary(p));
                }
            }
            InputEvent::TouchMove(sample) => self.move_pointer(PointerSample::Touch(sample)),
            InputEvent::Press(p) => self.press(PointerSample::Primary(p), input),
            InputEvent::TouchDown(sample) => self.press(PointerSample::Touch(sample), input),
            InputEvent::Release(p) => {
                self.routing.drag_region_presses.release();
                self.release(PointerSample::Primary(p));
            }
            InputEvent::TouchUp(sample) => self.release(PointerSample::Touch(sample)),
            InputEvent::Scroll { at, delta } => self.wheel(at, delta, input, reply),
            InputEvent::CancelPointer
            | InputEvent::TouchCancel(_)
            | InputEvent::WindowFocus(_)
            | InputEvent::CapsLock(_)
            | InputEvent::KeyRelease(_)
            | InputEvent::Text(_)
            | InputEvent::Key { .. }
            | InputEvent::Shortcut(_) => {}
        }
    }

    fn request_context(&mut self, target: usize, position: Point, reply: &mut dyn Reply) -> bool {
        let id = self.nodes[target].id;
        if self.routing.takes_focus(id) {
            self.routing.focus.move_to(Some(id));
        }
        self.offer_context_to_graft(target, position, reply)
            || self.run_context_handler(id, position)
    }

    pub(super) fn resume_context(&mut self, graft: usize, position: Point) -> bool {
        let bubble = self.bubble_above(graft, InputKind::Pointer);
        let handling = (bubble.iter().flat_map(Bubble::nodes))
            .map(|index| self.nodes[index].id)
            .find(|&id| self.gesture(id, Gestures::context).is_some());
        handling.is_some_and(|id| self.run_context_handler(id, position))
    }

    fn run_context_handler(&mut self, node: NodeId, position: Point) -> bool {
        let Some(action) = self.gesture(node, Gestures::context) else {
            return false;
        };
        action.borrow_mut()(ContextRequest {
            position,
            modifiers: self.routing.modifiers,
        });
        true
    }

    fn bubble_keyboard_input(
        &mut self,
        reach: &KeyboardReach,
        text: Option<&str>,
        shortcut: Option<Shortcut>,
    ) -> bool {
        let Some(delivered) = reach.delivered() else {
            return false;
        };
        for index in delivered.nodes() {
            let text = text.filter(|_| reach.contains(KeyboardKind::Text, index));
            if text.is_some_and(|text| self.take_typed_text(index, text)) {
                return true;
            }
            let shortcut = shortcut.filter(|_| reach.contains(KeyboardKind::Key, index));
            match shortcut.map(|shortcut| self.press_key_on(index, shortcut)) {
                Some(KeyOnNode::Taken) => return true,
                Some(KeyOnNode::LeftToActivation) => return false,
                Some(KeyOnNode::Passed) | None => {}
            }
        }
        false
    }

    fn take_typed_text(&self, index: usize, text: &str) -> bool {
        (self.nodes[index].typed_text_action.clone())
            .is_some_and(|action| action.borrow_mut()(text))
    }

    fn press_key_on(&mut self, index: usize, shortcut: Shortcut) -> KeyOnNode {
        if let Some(action) = self.nodes[index].key_action.clone()
            && action.borrow_mut()(shortcut)
        {
            return KeyOnNode::Taken;
        }
        if Some(self.nodes[index].id) == self.routing.focus.node()
            && matches!(shortcut.key, Key::Enter | Key::Space)
            && !shortcut.control
            && !shortcut.alt
            && self.routing.node_activates(self.nodes[index].id)
        {
            return KeyOnNode::LeftToActivation;
        }
        if self.scroll_key(index, shortcut) {
            return KeyOnNode::Taken;
        }
        KeyOnNode::Passed
    }
}
