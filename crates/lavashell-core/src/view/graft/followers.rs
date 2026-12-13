// SPDX-License-Identifier: GPL-3.0-only
use super::GraftInput;
use crate::ui::{InputKind, InputModifiers, NodeId, NodeKind};
use crate::view::{InputEvent, View};
use std::collections::BTreeMap;
use std::rc::Rc;

#[derive(Default)]
pub(in crate::view) struct GraftFollowers(BTreeMap<NodeId, Told>);

struct Told {
    input: Rc<dyn GraftInput>,
    focused: bool,
    modifiers: InputModifiers,
}

impl View {
    pub(in crate::view) fn follow_grafts(&mut self) {
        if self.tree_index.grafts().is_empty() && self.routing.graft_followers.0.is_empty() {
            return;
        }
        let focused = self.focused_graft_node();
        let mut earlier = std::mem::take(&mut self.routing.graft_followers.0);
        let mut events = Vec::new();
        for &index in self.tree_index.grafts() {
            let node = &self.nodes[index];
            let NodeKind::Graft { input, .. } = &node.kind else {
                continue;
            };
            let previous = earlier.remove(&node.id);
            let told_focus = previous.as_ref().map(|told| told.focused);
            let told_modifiers = previous
                .as_ref()
                .map_or_else(InputModifiers::default, |told| told.modifiers);
            let focus = focused == Some(node.id);
            let modifiers =
                if self.reaches(index, InputKind::Key) || self.reaches(index, InputKind::Pointer) {
                    self.routing.modifiers
                } else {
                    told_modifiers
                };
            if told_focus != Some(focus) {
                events.push((Rc::clone(input), InputEvent::WindowFocus(focus)));
            }
            if told_modifiers != modifiers {
                events.push((Rc::clone(input), InputEvent::Modifiers(modifiers)));
            }
            if told_focus == Some(true) && !focus {
                self.routing.forwarded_keys.forget_graft(node.id);
            }
            let told = Told {
                input: Rc::clone(input),
                focused: focus,
                modifiers,
            };
            self.routing.graft_followers.0.extend([(node.id, told)]);
        }
        for (gone, told) in earlier {
            self.routing.forwarded_keys.forget_graft(gone);
            if told.focused {
                events.push((told.input, InputEvent::WindowFocus(false)));
            }
        }
        for (input, event) in events {
            input.forward(event);
        }
    }

    pub(in crate::view) fn focused_graft_node(&self) -> Option<NodeId> {
        let focused = self.routing.focus.node().filter(|_| self.window_focused)?;
        let index = self.tree_index.index_of(focused)?;
        let reached = self.graft_input(index).is_some() && self.reaches(index, InputKind::Key);
        reached.then_some(focused)
    }
}
