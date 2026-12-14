// SPDX-License-Identifier: GPL-3.0-only
use super::component::Refresh;
use super::frame_error::{FrameError, NodeName};
use super::frame_result::Failures;
use super::paint::PaintOutput;
use super::parents::ROOT;
use super::scroll_followers::Presentation;
use super::{TextMeasurer, View, output, paint};
use crate::frame::FrameTime;
use crate::geometry::{Constraints, Point, VIEWPORT, Viewport};
use crate::keyboard::Shortcut;
use crate::local::{LocalReader, LocalScope};
use crate::reactive::{Phase, ScopeKey};
use crate::scene::{ChangeSink, Transform};
use crate::ui::{Action, NodeId, Ui, ViewHandles};
use crate::view::layout::{Layout, Visibility};
use crate::view::moving::Moving;
use lavashell_enum_values::FlagSet;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SlotUpdate {
    Updated,
    NeedsCompose,
}

#[derive(Default)]
struct EarlyRefresh {
    frame_started: bool,
    unchanged_scopes: Vec<ScopeKey>,
}

pub fn frame_into<S: ChangeSink>(
    view: &mut View,
    viewport: Viewport,
    text: &mut impl TextMeasurer,
    sink: &mut S,
) -> Result<Failures, FrameError<S::Error>> {
    view.stream(sink, |view, sink| {
        view.sync_motion(viewport);
        view.frame_presenting(viewport, text, Presentation::New, sink)
    })
}

pub fn frame_into_at<S: ChangeSink>(
    view: &mut View,
    viewport: Viewport,
    text: &mut impl TextMeasurer,
    timing: FrameTime,
    sink: &mut S,
) -> Result<Failures, FrameError<S::Error>> {
    view.stream(sink, |view, sink| {
        view.timed_frame(viewport, text, timing, sink)
    })
}

pub fn update_slots_into_at<S: ChangeSink>(
    view: &mut View,
    viewport: Viewport,
    timing: FrameTime,
    sink: &mut S,
) -> Result<SlotUpdate, FrameError<S::Error>> {
    view.update_slots_at(viewport, timing, sink)
}

impl View {
    pub fn record_presentation(&mut self, presentation: std::time::Duration) {
        self.motion.record_presentation(presentation);
        self.routing.moving.present(presentation);
    }

    fn stream<S: ChangeSink>(
        &mut self,
        sink: &mut S,
        frame: impl FnOnce(&mut Self, &mut S) -> Result<Failures, FrameError<S::Error>>,
    ) -> Result<Failures, FrameError<S::Error>> {
        if !self.painting.shown.is_shown_to(sink.id()) {
            self.painting.restart_sink(sink)?;
            self.redraw = true;
        }
        frame(self, sink).or_else(|error| {
            self.invalidate();
            self.painting.restart_sink(sink)?;
            Err(error)
        })
    }

    fn update_slots_at<S: ChangeSink>(
        &mut self,
        viewport: Viewport,
        timing: FrameTime,
        sink: &mut S,
    ) -> Result<SlotUpdate, FrameError<S::Error>> {
        if !self.painting.shown.is_shown_to(sink.id()) {
            return Ok(SlotUpdate::NeedsCompose);
        }
        self.sync_motion(viewport);
        self.provide(&VIEWPORT, viewport);
        self.motion.advance(timing.presentation);
        self.finish_input();
        let presentation = self.followers.peek_presentation(timing.presentation);
        if !self.can_update_slots_and_canvases() || self.followers.has_settling(presentation) {
            return Ok(SlotUpdate::NeedsCompose);
        }
        match self.refresh_slots_and_canvases(&[], sink) {
            Ok(SlotUpdate::Updated) => {
                self.followers.record_presentation(timing.presentation);
                Ok(SlotUpdate::Updated)
            }
            Ok(SlotUpdate::NeedsCompose) => Ok(SlotUpdate::NeedsCompose),
            Err(error) => {
                self.invalidate();
                self.painting.restart_sink(sink)?;
                Err(error)
            }
        }
    }

    fn refresh_slots_and_canvases<S: ChangeSink>(
        &mut self,
        unchanged_scopes: &[ScopeKey],
        sink: &mut S,
    ) -> Result<SlotUpdate, FrameError<S::Error>> {
        let incoming_focus = self.routing.focus.node();
        let followers_updated = self.followers.needs_frame();
        if followers_updated {
            self.followers.refresh(&mut self.routing.moving);
        }
        if followers_updated || self.routing.moving.has_active_motion() {
            self.routing.moving.present(self.motion.now());
            self.filter_input_hits();
            self.follow_modal_focus(incoming_focus);
            self.normalize_focus();
            self.sanitize_interactions();
            self.withdraw_challengers();
            if self.routing.shown_tooltip().is_some() {
                self.redraw = true;
                return Ok(SlotUpdate::NeedsCompose);
            }
            self.follow_hover();
            self.follow_grafts();
            self.refresh_text_session();
            let focus = self.routing.focus.node();
            if focus != incoming_focus {
                let affects = |node: Option<NodeId>| {
                    node.and_then(|id| self.tree_index.index_of(id))
                        .is_some_and(|index| self.focus_affects_paint(index))
                };
                self.redraw |= affects(incoming_focus) || affects(focus);
                self.sync_accessibility_focus();
            }
            if !self.can_continue_slot_and_canvas_update(unchanged_scopes) {
                if followers_updated {
                    self.redraw = true;
                }
                return Ok(SlotUpdate::NeedsCompose);
            }
            if self.accessibility.active && self.accessibility.text_geometry {
                self.build_accessibility_tree();
            }
        }
        let updated_canvases = self.refresh_dirty_canvases();
        let followed = followers_updated.then(|| self.followers.slots());
        self.painting.shown.update_slots_and_canvases(
            followed,
            &updated_canvases,
            &self.retained.canvases,
            sink,
        )?;
        Ok(SlotUpdate::Updated)
    }

    fn timed_frame<S: ChangeSink>(
        &mut self,
        viewport: Viewport,
        text: &mut impl TextMeasurer,
        timing: FrameTime,
        sink: &mut S,
    ) -> Result<Failures, FrameError<S::Error>> {
        self.sync_motion(viewport);
        self.motion.advance(timing.presentation);
        let presentation = self.followers.advance_presentation(timing.presentation);
        self.frame_presenting(viewport, text, presentation, sink)
    }

    fn sync_motion(&mut self, viewport: Viewport) {
        self.follow_motion_preference();
        self.motion.set_device_pixel(viewport.pixel());
    }

    fn frame_presenting<S: ChangeSink>(
        &mut self,
        viewport: Viewport,
        text: &mut impl TextMeasurer,
        presentation: Presentation,
        sink: &mut S,
    ) -> Result<Failures, FrameError<S::Error>> {
        self.provide(&VIEWPORT, viewport);
        self.finish_input();
        if self.transitions.exits_ended() {
            self.redraw = true;
        }
        self.retire_exits();
        let rested = self.transitions.settle_arrivals();
        self.retained.forget_paintings_around(&rested);
        let may_use_fast_path = rested.is_empty() && self.painting.shown.is_shown_to(sink.id());
        let early = if may_use_fast_path {
            self.refresh_early_components()
        } else {
            EarlyRefresh::default()
        };
        self.settle_followers(presentation);
        if may_use_fast_path
            && (self.has_pending_slot_or_canvas_changes() || !early.unchanged_scopes.is_empty())
            && self.can_update_slots_and_canvases_with(&early.unchanged_scopes)
            && self.refresh_slots_and_canvases(&early.unchanged_scopes, sink)?
                == SlotUpdate::Updated
        {
            return Ok(self.failures.take());
        }
        let incoming_focus = self.routing.focus.node();
        if !early.frame_started {
            self.failures.start_frame();
        }
        let painted_focus = loop {
            self.compose_and_lay_out(text);
            self.stats.paints += 1;
            self.routing.modal_root = self.topmost_modal().map(|index| self.nodes[index].id);
            self.sanitize_interactions();
            let painted_focus = self.routing.focus.node();
            self.routing.shortcuts = self.shown_shortcuts();
            self.painting.canvas = output::Canvas::default();
            self.refresh_hovered_within();
            self.routing.painted_hits.clear();
            self.routing.moving = Moving::default();
            self.followers.clear();
            self.accessibility.geometry.clear();
            self.painting.scroll_geometry.clear();
            self.painting.shared.clear();
            self.painting.holds_leaving_shared = false;
            self.painting.computed_shared.clear();
            self.painting.presented.clear();
            self.painting.component_slots.clear();
            self.painting.captures.clear();
            self.painting.scroll_cullings.clear();
            self.painting.inline_depth = 0;
            self.painting.capturing_slot = None;
            self.painting.dirty_canvases.clear();
            self.painting.graft_showing = paint::graft::GraftShowing::of(self);
            let scope = self.scope.clone();
            scope.track(Phase::Paint, || {
                self.crossings = self.crossings_in_flight();
                self.paint(
                    0,
                    Point::default(),
                    Point::default(),
                    Transform::IDENTITY,
                    paint::Inherited::default(),
                    text,
                );
            });
            self.paint_above();
            if !self.fail_paint_failures() {
                break painted_focus;
            }
        };
        self.transitions.end_first_frame();
        self.followers.refresh(&mut self.routing.moving);
        self.routing.moving.present(self.motion.now());
        self.sample_accessibility_metadata();
        self.filter_input_hits();
        self.follow_modal_focus(incoming_focus);
        self.apply_focus_request();
        self.normalize_focus();
        self.sanitize_interactions();
        self.withdraw_challengers();
        self.follow_hover();
        self.follow_grafts();
        self.refresh_text_session();
        self.paint_tooltip(text);
        self.redraw = self.routing.focus.node() != painted_focus;
        if self.accessibility.active {
            self.build_accessibility_tree();
        }
        let items = std::mem::take(&mut self.painting.canvas).finish();
        let frame = output::ShownFrame {
            items: &items,
            followed: self.followers.slots(),
            presented: &self.painting.presented,
            component_slots: &self.painting.component_slots,
            canvases: &self.retained.canvases,
            dirty_canvases: &self.painting.dirty_canvases,
        };
        self.painting.shown.update(frame, sink)?;
        Ok(self.failures.take())
    }

    fn refresh_early_components(&mut self) -> EarlyRefresh {
        if self.redraw
            || self.relayout
            || self.scope.is_dirty()
            || !self.failures.layout_retries.is_empty()
            || !self.has_dirty_component_compositions()
        {
            return EarlyRefresh::default();
        }
        self.failures.start_frame();
        let unchanged_scopes = match self.refresh_components() {
            Refresh::Unchanged(scopes) => scopes,
            Refresh::LayoutUnchanged => {
                self.redraw = true;
                Vec::new()
            }
            Refresh::LayoutChanged => {
                self.relayout = true;
                self.redraw = true;
                Vec::new()
            }
        };
        EarlyRefresh {
            frame_started: true,
            unchanged_scopes,
        }
    }

    fn has_dirty_component_compositions(&self) -> bool {
        self.tree_index.components().iter().any(|&index| {
            self.nodes[index]
                .component
                .as_ref()
                .is_some_and(|component| component.scope.dirty().contains(Phase::Composition))
        })
    }

    fn refresh_dirty_canvases(&mut self) -> Vec<NodeId> {
        let dirty = self.retained.canvases.dirty_ids();
        let mut updated = Vec::with_capacity(dirty.len());
        for id in dirty {
            if self.refresh_canvas_node(id, None) {
                updated.push(id);
            }
        }
        updated
    }

    fn compose_and_lay_out(&mut self, text: &mut impl TextMeasurer) {
        let mut laid_out: Vec<(Vec<NodeId>, Vec<Layout>)> = Vec::new();
        loop {
            self.compose_and_lay_out_once(text);
            let Some(dirty) = self.dirty_composition() else {
                self.settle_cycles();
                return;
            };
            let layout = (
                self.nodes.iter().map(|node| node.id).collect(),
                self.layout.clone(),
            );
            if laid_out.contains(&layout) {
                self.fail_cycle(dirty);
            } else {
                laid_out.push(layout);
            }
        }
    }

    fn compose_and_lay_out_once(&mut self, text: &mut impl TextMeasurer) {
        self.retry_changed_layouts();
        let recompose = self.root_composes();
        if recompose {
            self.compose_root();
        }
        let scoped_layout_changed =
            !recompose && self.refresh_components() == Refresh::LayoutChanged;
        let scoped_layout = self.tree_index.components().iter().any(|&index| {
            self.nodes[index]
                .component
                .as_ref()
                .is_some_and(|c| c.scope.dirty().contains(Phase::Layout))
        });
        if recompose
            || scoped_layout_changed
            || scoped_layout
            || self.relayout
            || self.scope.dirty().contains(Phase::Layout)
        {
            self.lay_out_tree(text);
            self.relayout = false;
        }
    }

    fn lay_out_tree(&mut self, text: &mut impl TextMeasurer) {
        loop {
            self.stats.layouts += 1;
            let scope = self.scope.clone();
            let viewport_size = self.viewport_size.clone();
            let failed = scope.track(Phase::Layout, || {
                self.lay_out(Constraints::tight(viewport_size.get()), text)
            });
            if !self.fail(failed) {
                return;
            }
        }
    }

    fn root_composes(&self) -> bool {
        self.nodes.is_empty()
            || (self.scope.dirty().contains(Phase::Composition)
                && !self.failures.failed_in_frame(self.nodes[ROOT].id))
    }

    fn dirty_composition(&self) -> Option<usize> {
        if self.root_composes() {
            return Some(ROOT);
        }
        self.tree_index.components().iter().copied().find(|&index| {
            let node = &self.nodes[index];
            (node.component.as_ref())
                .is_some_and(|component| component.scope.dirty().contains(Phase::Composition))
                && !self.failures.failed_in_frame(node.id)
        })
    }

    pub(super) fn handles(&self) -> ViewHandles {
        ViewHandles {
            key: self.key.clone(),
            memory: self.memory.clone(),
            motion: self.motion.clone(),
            text_sender: self.editing.sender.clone(),
            focus_requests: self.focus_requests.clone(),
        }
    }

    pub(super) fn compose_root(&mut self) {
        self.stats.root_compositions += 1;
        self.retained.record_composition();
        self.retained.clear();
        self.failures.layout_retries.clear();
        let handles = self.handles();
        let compose = &mut self.compose;
        let locals = LocalReader::new(LocalScope::root(self.root_values.handle()));
        let mut ui = self.scope.track(Phase::Composition, || {
            let mut ui = Ui::composing(handles, locals);
            compose(&mut ui);
            ui
        });
        let root = NodeName::of(&ui.nodes[ROOT]);
        ui.record_failure(root);
        self.failures.extend(ui.failures);
        self.routing.root_shortcuts = ui.shortcuts;
        self.replace_tree(ui.nodes);
    }

    pub(super) fn shown_shortcuts(&self) -> Vec<(Shortcut, Action)> {
        let has_component_shortcuts = self.tree_index.components().iter().any(|&index| {
            self.nodes[index]
                .component
                .as_ref()
                .is_some_and(|component| !component.shortcuts.borrow().is_empty())
        });
        if self.routing.root_shortcuts.is_empty() && !has_component_shortcuts {
            return Vec::new();
        }
        let is_hidden = |node: NodeId| {
            self.tree_index
                .index_of(node)
                .is_some_and(|index| self.layout[index].visibility == Visibility::Hidden)
        };
        let composed = self
            .tree_index
            .components()
            .iter()
            .filter_map(|&index| self.nodes[index].component.as_ref())
            .flat_map(|component| component.shortcuts.borrow().clone());
        (self.routing.root_shortcuts.iter().cloned())
            .chain(composed)
            .filter(|shortcut| !is_hidden(shortcut.node))
            .map(|shortcut| (shortcut.shortcut, shortcut.action))
            .collect()
    }
}

impl PaintOutput {
    fn restart_sink<S: ChangeSink>(&mut self, sink: &mut S) -> Result<(), FrameError<S::Error>> {
        self.shown.retarget(None);
        sink.restart().map_err(FrameError::Sink)?;
        self.shown.retarget(Some(sink.id()));
        Ok(())
    }
}
