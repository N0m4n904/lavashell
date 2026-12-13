// SPDX-License-Identifier: GPL-3.0-only
use super::View;
use super::failure::LayoutRetry;
use crate::reactive::ScopeKey;
use std::time::Duration;

impl View {
    #[must_use]
    pub fn needs_frame(&self) -> bool {
        self.needs_visual_frame() || self.needs_accessibility_update()
    }

    #[must_use]
    pub fn needs_visual_frame(&self) -> bool {
        self.has_slot_or_canvas_updates()
            || self.has_non_canvas_unframed_changes()
            || self.motion.rest_due()
            || self.followers.needs_repaint()
    }

    #[must_use]
    pub fn needs_compose(&self) -> bool {
        self.has_non_canvas_unframed_changes()
            || self.motion.rest_due()
            || self.followers.needs_repaint()
            || (self.has_slot_or_canvas_updates() && !self.slot_and_canvas_update_fits(&[]))
    }

    #[must_use]
    pub fn needs_slot_update(&self) -> bool {
        self.has_slot_or_canvas_updates() && !self.needs_compose()
    }

    #[must_use]
    pub fn needs_immediate_visual_frame(&self) -> bool {
        self.has_unframed_changes() || self.followers.has_pending_changes()
    }

    #[must_use]
    pub fn next_deadline(&self) -> Option<Duration> {
        let rest = self.motion.next_rest();
        self.motion.next_deadline().into_iter().chain(rest).min()
    }

    pub(in crate::view) fn has_pending_slot_or_canvas_changes(&self) -> bool {
        self.followers.needs_frame() || self.retained.canvases.has_dirty()
    }

    pub(in crate::view) fn can_update_slots_and_canvases(&self) -> bool {
        self.can_update_slots_and_canvases_with(&[])
    }

    pub(in crate::view) fn can_update_slots_and_canvases_with(
        &self,
        unchanged_scopes: &[ScopeKey],
    ) -> bool {
        !self.followers.needs_repaint()
            && self.can_continue_slot_and_canvas_update(unchanged_scopes)
    }

    pub(in crate::view) fn can_continue_slot_and_canvas_update(
        &self,
        unchanged_scopes: &[ScopeKey],
    ) -> bool {
        !self.has_non_canvas_unframed_changes()
            && !self.motion.rest_due()
            && self.slot_and_canvas_update_fits(unchanged_scopes)
    }

    fn slot_and_canvas_update_fits(&self, unchanged_scopes: &[ScopeKey]) -> bool {
        !self.followers.shows_culled_children()
            && !self.has_non_canvas_read_motion(unchanged_scopes)
            && self.routing.shown_tooltip().is_none()
            && self.can_update_dirty_canvases()
    }

    fn has_slot_or_canvas_updates(&self) -> bool {
        self.has_pending_slot_or_canvas_changes() || self.motion.moves_read_values()
    }

    fn has_non_canvas_read_motion(&self, unchanged_scopes: &[ScopeKey]) -> bool {
        self.motion.moves_read_values()
            && self.motion.moves_values_outside(|scope| {
                self.is_updatable_canvas_scope(scope) || unchanged_scopes.contains(&scope)
            })
    }

    fn can_update_dirty_canvases(&self) -> bool {
        !self.retained.canvases.has_dirty()
            || (self.can_refresh_canvases_in_place()
                && self.retained.canvases.all_dirty_updatable(|id| {
                    self.painting.shown.has_canvas(id) && self.tree_index.index_of(id).is_some()
                }))
    }

    fn can_refresh_canvases_in_place(&self) -> bool {
        !self.transitions.has_departures()
            && self.crossings.is_empty()
            && self.painting.shared.is_empty()
            && self.painting.presented.is_empty()
            && !self.needs_accessibility_update()
    }

    fn is_updatable_canvas_scope(&self, scope: ScopeKey) -> bool {
        self.can_refresh_canvases_in_place()
            && self
                .retained
                .canvases
                .node_of_scope(scope)
                .is_some_and(|id| {
                    self.painting.shown.has_canvas(id) && self.tree_index.index_of(id).is_some()
                })
    }

    fn has_non_canvas_unframed_changes(&self) -> bool {
        self.nodes.is_empty()
            || self.redraw
            || self.relayout
            || self.motion_scope.is_dirty()
            || self.scope.is_dirty()
            || self.failures.layout_retries.iter().any(LayoutRetry::is_due)
            || self.motion.timer_due()
            || !self.editing.sender.is_empty()
            || self.focus_requests.is_pending()
            || self.transitions.exits_ended()
            || self.moving_scroll_holds_shared()
            || self
                .tree_index
                .components()
                .iter()
                .any(|&index| self.nodes[index].component_is_dirty())
    }

    fn has_unframed_changes(&self) -> bool {
        self.has_non_canvas_unframed_changes() || self.retained.canvases.has_dirty()
    }

    fn moving_scroll_holds_shared(&self) -> bool {
        !self.painting.shared.is_empty()
            && self.followers.changed_groups().any(|group| {
                self.painting
                    .shared
                    .iter()
                    .any(|shared| self.routing.moving.is_within(shared.anchor_group(), group))
            })
    }
}
