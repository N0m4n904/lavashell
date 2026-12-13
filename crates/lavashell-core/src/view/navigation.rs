// SPDX-License-Identifier: GPL-3.0-only
use super::hover_followers::HoverFollowerHit;
use super::laid_out::LaidOutTree;
use super::scroll::ScrollStyle;
use super::{CursorHit, Hit, PaintedHit, PassiveHit, View, WindowRegionHit};
use crate::geometry::Axis;
use crate::keyboard::{Key, Shortcut};
use crate::scroll::page_length;
use crate::ui::NodeId;
use crate::units::Dp;
use crate::view::component::index_of;
use crate::view::layout::Visibility;
use std::collections::BTreeSet;

#[derive(Clone, Copy)]
pub(super) enum FocusDirection {
    Forward,
    Backward,
}

pub(super) struct InputFilterMasks {
    disabled: Vec<bool>,
    modal: Option<Vec<bool>>,
    beneath_pointer_stops: Option<Vec<bool>>,
}

impl InputFilterMasks {
    fn allows(&self, index: usize, hit: &PaintedHit) -> bool {
        if self.disabled[index] {
            return false;
        }
        if hit.shut_off_by_modal() && self.modal.as_ref().is_some_and(|inside| !inside[index]) {
            return false;
        }
        if hit.found_by_position_alone()
            && self
                .beneath_pointer_stops
                .as_ref()
                .is_some_and(|beneath| beneath[index])
        {
            return false;
        }
        true
    }
}

impl View {
    pub(super) fn recover_focus(&mut self, previous: &LaidOutTree) {
        let recovered = self.routing.focus.node().and_then(|id| {
            let mut index = index_of(previous.nodes(), id)?;
            loop {
                let id = previous.nodes()[index].id;
                if self.tree_index.index_of(id).is_some() {
                    return Some(id);
                }
                index = previous.parents().node_of(index)?;
            }
        });
        self.routing.focus.move_to(recovered);
    }

    pub(super) fn normalize_focus(&mut self) {
        if self
            .routing
            .focus
            .node()
            .is_none_or(|id| self.routing.hits.iter().any(|hit| hit.id == id))
        {
            return;
        }
        let normalized = self.routing.focus.node().and_then(|id| {
            let mut index = self.tree_index.index_of(id)?;
            loop {
                let id = self.nodes[index].id;
                if self.routing.takes_focus(id) {
                    return Some(id);
                }
                index = self.parents.node_of(index)?;
            }
        });
        self.routing.focus.move_to(normalized);
    }

    pub(super) fn cycle_focus(
        &mut self,
        direction: FocusDirection,
        eligible: impl Fn(&Self, &Hit) -> bool,
    ) {
        if let Some(next) = self.next_focus(direction, eligible) {
            self.cycle_focus_to(next);
        }
    }

    pub(super) fn cycle_focus_to(&mut self, next: NodeId) {
        self.routing.focus.move_to(Some(next));
        self.redraw = true;
    }

    pub(super) fn next_focus(
        &self,
        direction: FocusDirection,
        eligible: impl Fn(&Self, &Hit) -> bool,
    ) -> Option<NodeId> {
        let mut ids: Vec<_> = (self.routing.hits.iter())
            .filter(|hit| hit.focusable && eligible(self, hit))
            .map(|hit| hit.id)
            .collect();
        ids.dedup();
        let count = ids.len();
        if count == 0 {
            return None;
        }
        let focused =
            (self.routing.focus.node()).and_then(|focus| ids.iter().position(|id| *id == focus));
        let next = match (focused, direction) {
            (None, FocusDirection::Forward) => 0,
            (None, FocusDirection::Backward) => count - 1,
            (Some(index), FocusDirection::Forward) => (index + 1) % count,
            (Some(index), FocusDirection::Backward) => (index + count - 1) % count,
        };
        Some(ids[next])
    }

    fn disabled_mask(&self) -> Vec<bool> {
        let mut disabled = vec![false; self.nodes.len()];
        if !self.nodes.is_empty() {
            self.mark_disabled(0, false, &mut disabled);
        }
        disabled
    }

    fn mark_disabled(&self, index: usize, inherited: bool, disabled: &mut [bool]) {
        let inherited = inherited || self.blocks_input(index);
        if inherited {
            disabled[index] = true;
        }
        for &child in &self.nodes[index].children {
            self.mark_disabled(child, inherited, disabled);
        }
    }

    pub(super) fn blocks_input(&self, index: usize) -> bool {
        !self.nodes[index].enabled
            || self.layout[index].visibility == Visibility::Hidden
            || self.accessibility_semantics(index).state.disabled
    }

    pub(super) fn is_modal(&self, index: usize) -> bool {
        self.nodes[index].modal && self.layout[index].visibility == Visibility::Shown
    }

    pub(super) fn topmost_modal(&self) -> Option<usize> {
        self.tree_index
            .modals()
            .iter()
            .rev()
            .copied()
            .find(|&index| self.is_modal(index))
    }

    pub(super) fn shown_modals(&self) -> BTreeSet<NodeId> {
        self.tree_index
            .modals()
            .iter()
            .copied()
            .filter(|&index| self.is_modal(index))
            .map(|index| self.nodes[index].id)
            .collect()
    }

    fn modal_mask(&self) -> Option<Vec<bool>> {
        let root = self.topmost_modal()?;
        let mut inside = vec![false; self.nodes.len()];
        let mut stack = vec![root];
        while let Some(index) = stack.pop() {
            inside[index] = true;
            stack.extend(self.nodes[index].children.iter().copied());
        }
        Some(inside)
    }

    fn build_input_filter_masks(&self) -> InputFilterMasks {
        InputFilterMasks {
            disabled: self.disabled_mask(),
            modal: self.modal_mask(),
            beneath_pointer_stops: self.beneath_pointer_stops_mask(),
        }
    }

    pub(super) fn filter_input_hits(&mut self) {
        self.routing.hits.clear();
        self.routing.tooltips.clear();
        self.routing.hover_targets.clear();
        self.routing.hover_followers.clear();
        self.routing.cursor_hits.clear();
        self.routing.window_regions.clear();
        self.routing.graft_boxes = self.graft_boxes_after_paint();
        if self.routing.painted_hits.is_empty() {
            return;
        }
        let masks = self
            .routing
            .input_filter_masks
            .take()
            .unwrap_or_else(|| self.build_input_filter_masks());
        let shown = self.routing.painted_hits.iter().filter(|hit| {
            let Some(index) = self.tree_index.index_of(hit.id()) else {
                return false;
            };
            if !masks.allows(index, hit) {
                return false;
            }
            let area = hit.area();
            area.clips.iter().all(|clip| {
                let clip_rect = clip.shape.rect();
                if clip.group == area.group {
                    area.rect.intersection(clip_rect).is_some()
                } else {
                    (self.routing.moving.shown(area.group, area.rect))
                        .intersection(self.routing.moving.shown(clip.group, clip_rect))
                        .is_some()
                        || (self.routing.moving.rested(area.group, area.rect))
                            .intersection(self.routing.moving.rested(clip.group, clip_rect))
                            .is_some()
                }
            })
        });
        for hit in shown {
            match hit {
                PaintedHit::Input(hit) => self.routing.hits.push(hit.clone()),
                PaintedHit::Tooltip { id, area } => {
                    let tooltip = PassiveHit::new(*id, area, &self.routing.hits);
                    self.routing.tooltips.push(tooltip);
                }
                PaintedHit::HoverTarget { id, area } => {
                    let target = PassiveHit::new(*id, area, &self.routing.hits);
                    self.routing.hover_targets.push(target);
                }
                PaintedHit::HoverFollower { id, area, laid_out } => {
                    let passive = PassiveHit::new(*id, area, &self.routing.hits);
                    (self.routing.hover_followers).push(HoverFollowerHit {
                        passive,
                        laid_out: *laid_out,
                    });
                }
                PaintedHit::CursorArea { id, area, cursor } => {
                    let passive = PassiveHit::new(*id, area, &self.routing.hits);
                    (self.routing.cursor_hits).push(CursorHit {
                        passive,
                        cursor: *cursor,
                    });
                }
                PaintedHit::WindowRegion {
                    id,
                    area,
                    content,
                    region,
                } => {
                    self.routing.window_regions.push(WindowRegionHit {
                        id: *id,
                        area: area.clone(),
                        content: *content,
                        region: *region,
                        input_hits_below: self.routing.hits.len(),
                    });
                }
                PaintedHit::Graft(_) => {}
            }
        }
        self.routing.input_filter_masks = Some(masks);
    }

    pub(super) fn scroll_key(&mut self, index: usize, shortcut: Shortcut) -> bool {
        let Some(axis) = self.nodes[index].scroll_axis() else {
            return false;
        };
        if shortcut.control || shortcut.alt {
            return false;
        }
        let line = self.layout[index].line_step;
        let page = page_length(self.scroll_viewport(index).unwrap_or(Dp::ZERO), line);
        let offset = self.scroll_offset(index);
        let (delta, style) = match (axis, shortcut.key) {
            (Axis::Vertical, Key::Up) | (Axis::Horizontal, Key::Left) => {
                (-line, ScrollStyle::Animated)
            }
            (Axis::Vertical, Key::Down) | (Axis::Horizontal, Key::Right) => {
                (line, ScrollStyle::Animated)
            }
            (Axis::Vertical, Key::PageUp) => (-page, ScrollStyle::Animated),
            (Axis::Vertical, Key::PageDown) => (page, ScrollStyle::Animated),
            (Axis::Vertical, Key::Space) => (
                if shortcut.shift { -page } else { page },
                ScrollStyle::Animated,
            ),
            (_, Key::Home) => (-offset, ScrollStyle::Jump),
            (_, Key::End) => (
                self.scroll_maximum(index).unwrap_or_default() - offset,
                ScrollStyle::Jump,
            ),
            _ => return false,
        };
        self.scroll_node_by(index, delta, style);
        true
    }
}
