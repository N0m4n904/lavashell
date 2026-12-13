// SPDX-License-Identifier: GPL-3.0-only
mod actions;
mod snapshot;
#[cfg(test)]
mod tests;
mod text;

use super::moving::Moving;
use super::output::GroupId;
use super::paint::graft::grafted_namespace;
use super::{GraftNode, HitClip, View};
use crate::accessibility::{AccessibilityTree, Relations, Semantics};
use crate::geometry::{Rect, Scale};
use crate::reactive::{Phase, Scope};
use crate::scene::Transform;
use crate::ui::NodeId;
use crate::view::component::collect_descendants;
use snapshot::InheritedSemantics;
use std::collections::{BTreeMap, BTreeSet};

pub(super) struct AccessibilityExport {
    pub active: bool,
    pub tree: AccessibilityTree,
    pub grafts: BTreeMap<NodeId, GraftNode>,
    pub geometry: BTreeMap<NodeId, SemanticGeometry>,
    pub text_geometry: bool,
    pub scope: Scope,
    pub metadata: BTreeMap<NodeId, Semantics>,
}

impl Default for AccessibilityExport {
    fn default() -> Self {
        Self {
            active: true,
            tree: AccessibilityTree::default(),
            grafts: BTreeMap::new(),
            geometry: BTreeMap::new(),
            text_geometry: false,
            scope: Scope::default(),
            metadata: BTreeMap::new(),
        }
    }
}

#[derive(Clone, Copy)]
pub(super) struct GroupedClip {
    rect: Rect,
    group: Option<GroupId>,
}

#[derive(Clone, Default)]
pub(super) struct SemanticGeometry {
    pub bounds: Rect,
    visible_in_group: Option<Rect>,
    pub outer_clips: Option<Box<[GroupedClip]>>,
    pub content: Rect,
    pub scale: Scale,
    pub group: Option<GroupId>,
}

impl SemanticGeometry {
    pub fn new(
        bounds: Rect,
        content: Rect,
        scale: Scale,
        clips: &[HitClip],
        group: Option<GroupId>,
        defer_clips: bool,
    ) -> Self {
        let visible_in_group = clips
            .iter()
            .filter(|clip| !defer_clips || clip.group == group)
            .try_fold(bounds, |visible, clip| {
                visible.intersection(clip.shape.rect())
            });
        let outer_clips = if defer_clips {
            visible_in_group.and_then(|_| {
                collect_outer_clips(clips.iter().filter(|clip| clip.group != group).map(|clip| {
                    GroupedClip {
                        rect: clip.shape.rect(),
                        group: clip.group,
                    }
                }))
            })
        } else {
            None
        };
        Self {
            bounds,
            visible_in_group,
            outer_clips,
            content,
            scale,
            group,
        }
    }

    pub fn placed(
        &self,
        by: Transform,
        outer_clips: &[HitClip],
        around: Option<GroupId>,
        defer_clips: bool,
    ) -> Self {
        let group = self.group.or(around);
        let visible_in_group =
            self.visible_in_group
                .map(|rect| by.rect(rect))
                .and_then(|visible| {
                    outer_clips
                        .iter()
                        .filter(|clip| !defer_clips || clip.group == group)
                        .try_fold(visible, |visible, clip| {
                            visible.intersection(clip.shape.rect())
                        })
                });
        let clips = if defer_clips {
            visible_in_group.and_then(|_| {
                let outer = outer_clips
                    .iter()
                    .filter(|clip| clip.group != group)
                    .map(|clip| GroupedClip {
                        rect: clip.shape.rect(),
                        group: clip.group,
                    });
                let inner = self
                    .outer_clips
                    .iter()
                    .flat_map(|clips| clips.iter())
                    .map(|clip| GroupedClip {
                        rect: by.rect(clip.rect),
                        group: clip.group.or(around),
                    });
                collect_outer_clips(outer.chain(inner))
            })
        } else {
            None
        };
        Self {
            bounds: by.rect(self.bounds),
            visible_in_group,
            outer_clips: clips,
            content: by.rect(self.content),
            scale: Scale {
                x: self.scale.x * by.scale.x,
                y: self.scale.y * by.scale.y,
            },
            group,
        }
    }

    pub fn clip_in_group(mut self, clip: Rect) -> Self {
        self.visible_in_group = self
            .visible_in_group
            .and_then(|visible| visible.intersection(clip));
        if self.visible_in_group.is_none() {
            self.outer_clips = None;
        }
        self
    }

    pub fn clipped_out(mut self) -> Self {
        self.visible_in_group = None;
        self.outer_clips = None;
        self
    }

    pub fn shown_bounds(&self, moving: &Moving) -> Rect {
        moving.shown(self.group, self.bounds)
    }

    pub fn visible_bounds(&self, moving: &Moving) -> Option<Rect> {
        let shown = moving.shown(self.group, self.visible_in_group?);
        let Some(clips) = &self.outer_clips else {
            return Some(shown);
        };
        clips.iter().try_fold(shown, |visible, clip| {
            visible.intersection(moving.shown(clip.group, clip.rect))
        })
    }
}

fn collect_outer_clips(mut clips: impl Iterator<Item = GroupedClip>) -> Option<Box<[GroupedClip]>> {
    let first = clips.next()?;
    let mut collected = Vec::with_capacity(clips.size_hint().0 + 1);
    collected.push(first);
    collected.extend(clips);
    Some(collected.into_boxed_slice())
}

impl View {
    #[must_use]
    pub fn accessibility(&self) -> &AccessibilityTree {
        &self.accessibility.tree
    }

    #[must_use]
    pub fn needs_accessibility_update(&self) -> bool {
        self.accessibility.scope.is_dirty()
    }

    pub fn update_accessibility(&mut self) {
        self.refresh_accessibility();
    }

    pub fn set_accessibility_active(&mut self, active: bool) {
        if self.accessibility.active == active {
            return;
        }
        self.accessibility.active = active;
        if active {
            self.retained.clear_paintings();
            self.redraw = true;
        } else {
            self.accessibility.geometry.clear();
            self.accessibility.tree.nodes.clear();
            self.accessibility.tree.focus = None;
            self.accessibility.tree.revision += 1;
            self.accessibility.grafts.clear();
            if self.tree_index.semantics_providers().is_empty() {
                if !self.accessibility.metadata.is_empty() {
                    self.accessibility.metadata.clear();
                    self.routing.invalidate_input_filter_masks();
                }
                self.accessibility.scope.forget(Phase::Paint);
            }
        }
    }

    pub(super) fn accessibility_semantics(&self, index: usize) -> &Semantics {
        let node = &self.nodes[index];
        self.accessibility
            .metadata
            .get(&node.id)
            .unwrap_or(&node.semantics)
    }

    pub fn set_accessibility_text_geometry(&mut self, enabled: bool) {
        if self.accessibility.text_geometry != enabled {
            self.accessibility.text_geometry = enabled;
            self.retained.clear();
            self.redraw = true;
            if !enabled {
                let fields = self
                    .nodes
                    .iter()
                    .enumerate()
                    .filter_map(|(index, node)| self.text_selectable(index).then_some(node.id))
                    .collect::<BTreeSet<_>>();
                self.editing.positions.retain(|id, _| fields.contains(id));
            }
        }
    }

    pub(super) fn sync_accessibility_focus(&mut self) {
        if !self.accessibility.active {
            return;
        }
        let focus =
            (self.routing.focus.node()).filter(|id| self.accessibility.tree.nodes.contains_key(id));
        if self.accessibility.tree.focus != focus {
            self.accessibility.tree.revision += 1;
            self.accessibility.tree.focus = focus;
        }
    }

    pub(super) fn refresh_stale_accessibility(&mut self) {
        if self.needs_accessibility_update() {
            self.refresh_accessibility();
        }
    }

    pub(super) fn refresh_accessibility(&mut self) {
        self.sample_accessibility_metadata();
        self.filter_input_hits();
        if self.accessibility.active {
            self.build_accessibility_tree();
        }
    }

    pub(super) fn sample_accessibility_metadata(&mut self) {
        if self.nodes.is_empty() {
            return;
        }
        if self.tree_index.semantics_providers().is_empty() {
            if !self.accessibility.metadata.is_empty() {
                self.accessibility.metadata.clear();
                self.routing.invalidate_input_filter_masks();
            }
            self.accessibility.scope.forget(Phase::Paint);
            return;
        }
        self.routing.invalidate_input_filter_masks();
        let scope = self.accessibility.scope.clone();
        self.accessibility.metadata.clear();
        let nodes = &self.nodes;
        let providers = self.tree_index.semantics_providers();
        let metadata = &mut self.accessibility.metadata;
        scope.track(Phase::Paint, || {
            metadata.extend(providers.iter().filter_map(|&index| {
                let node = &nodes[index];
                let provider = node.semantics_provider.as_ref()?;
                let mut semantics = node.semantics.clone();
                provider(&mut semantics);
                Some((node.id, semantics))
            }));
        });
    }

    pub(super) fn build_accessibility_tree(&mut self) {
        if !self.accessibility.active || self.nodes.is_empty() {
            return;
        }
        self.stats.accessibility_builds += 1;
        let mut nodes = BTreeMap::new();
        let root = self.nodes[0].id;
        let mut top_level = Vec::new();
        self.accessibility_subtree(0, InheritedSemantics::default(), &mut nodes, &mut top_level);
        debug_assert_eq!(top_level, [root]);
        if let Some(modal) = self.routing.modal_root {
            let mut keep = BTreeSet::from([root]);
            if let Some(index) = self.tree_index.index_of(modal) {
                let mut indices = BTreeSet::new();
                collect_descendants(&self.nodes, index, &mut indices);
                keep.extend(indices.iter().map(|i| self.nodes[*i].id));
            }
            nodes.retain(|id, _| keep.contains(id));
            let child = nodes.contains_key(&modal).then_some(modal);
            if let Some(root) = nodes.get_mut(&root) {
                root.children = child.into_iter().collect();
            }
        }
        let empty_relations = Relations::default();
        let needs_pruning = self.routing.modal_root.is_some()
            || nodes.values().any(|node| node.relations != empty_relations);
        if needs_pruning {
            let ids: Vec<NodeId> = nodes.keys().copied().collect();
            let kept = |id: &NodeId| ids.binary_search(id).is_ok();
            for node in nodes.values_mut() {
                node.children.retain(kept);
                let relations = &mut node.relations;
                relations.labelled_by.retain(kept);
                relations.described_by.retain(kept);
                relations.controls.retain(kept);
                relations.error_message.retain(kept);
                relations.member_of = relations.member_of.filter(kept);
            }
        }
        let grafts: BTreeMap<NodeId, GraftNode> = self
            .tree_index
            .grafts()
            .iter()
            .filter_map(|&index| {
                let node = &self.nodes[index];
                let namespace = grafted_namespace(node)?;
                if !nodes.contains_key(&node.id) {
                    return None;
                }
                let (scale_x, scale_y) = self
                    .accessibility
                    .geometry
                    .get(&node.id)
                    .map_or((1.0, 1.0), |geometry| (geometry.scale.x, geometry.scale.y));
                Some((
                    node.id,
                    GraftNode {
                        namespace,
                        scale_x,
                        scale_y,
                    },
                ))
            })
            .collect();
        let focus = self
            .routing
            .focus
            .node()
            .filter(|id| nodes.contains_key(id));
        if self.accessibility.tree.nodes != nodes
            || self.accessibility.tree.focus != focus
            || self.accessibility.grafts != grafts
        {
            self.accessibility.tree.revision += 1;
            self.accessibility.tree.nodes = nodes;
            self.accessibility.tree.focus = focus;
            self.accessibility.tree.root = root;
            self.accessibility.grafts = grafts;
        }
    }
}
