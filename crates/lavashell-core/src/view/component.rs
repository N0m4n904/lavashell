// SPDX-License-Identifier: GPL-3.0-only
use super::View;
use super::parents::ROOT;
use super::tree_index::{NodeIndexFingerprint, TreeIndex};
use crate::reactive::{Phase, ScopeKey};
use crate::ui::{Node, NodeId};
use lavashell_enum_values::FlagSet;
use std::collections::{BTreeMap, BTreeSet};

#[derive(PartialEq, Eq)]
pub(super) enum Refresh {
    Unchanged(Vec<ScopeKey>),
    LayoutUnchanged,
    LayoutChanged,
}

impl View {
    pub(super) fn refresh_components(&mut self) -> Refresh {
        let mut replacements = BTreeMap::new();
        let mut covered = BTreeSet::new();
        let mut stale = BTreeSet::new();
        let mut failures = Vec::new();
        let mut unchanged_scopes = Vec::new();
        let mut refresh_shortcuts = false;
        for component_slot in 0..self.tree_index.components().len() {
            let index = self.tree_index.components()[component_slot];
            if covered.contains(&index) {
                continue;
            }
            let node = &self.nodes[index];
            let Some(component) = &node.component else {
                continue;
            };
            if !component.scope.dirty().contains(Phase::Composition)
                || self.failures.failed_in_frame(node.id)
            {
                continue;
            }
            let earlier_shortcuts = !component.shortcuts.borrow().is_empty();
            let scope_key = component.scope.key();
            let lays_out_and_paints_from_its_nodes = component.lays_out_and_paints_from_its_nodes();
            let mut ui = component.build(node, self.handles());
            self.stats.component_compositions += 1;
            let node = &self.nodes[index];
            let rebuilt_shortcuts = node
                .component
                .as_ref()
                .is_some_and(|component| !component.shortcuts.borrow().is_empty());
            let empty_unchanged = ui.failures.is_empty()
                && self.failures.layout_retries.is_empty()
                && node.children.is_empty()
                && ui.nodes[0].children.is_empty()
                && node.on_exit.is_empty()
                && ui.nodes[0].on_exit.is_empty()
                && node.crossings.is_empty()
                && ui.nodes[0].crossings.is_empty()
                && lays_out_and_paints_from_its_nodes;
            if empty_unchanged {
                refresh_shortcuts |= earlier_shortcuts || rebuilt_shortcuts;
                unchanged_scopes.push(scope_key);
                continue;
            }
            failures.append(&mut ui.failures);
            let mut root = node.clone();
            root.take_contents(&mut ui.nodes[0]);
            ui.nodes[0] = root;
            let _no_other_replacement_at_the_index = replacements.insert(index, ui.nodes);
            let _always_new_as_ids_are_unique = stale.insert(node.id);
            collect_descendants(&self.nodes, index, &mut covered);
        }
        if replacements.is_empty() {
            if refresh_shortcuts {
                self.routing.shortcuts = self.shown_shortcuts();
            }
            return Refresh::Unchanged(unchanged_scopes);
        }
        let had_failures = !failures.is_empty();
        self.failures.extend(failures);
        self.retained.record_composition();
        self.failures.drop_layout_retries(&stale);
        stale.extend(self.ids_of_changed_nodes(&covered, &replacements));
        stale.extend(self.ids_of_components_reading_values(&covered));
        let layout_unchanged = !had_failures
            && self.failures.layout_retries.is_empty()
            && self.layout.len() == self.nodes.len()
            && (replacements.iter())
                .all(|(&index, tree)| subtree_has_same_layout(tree, 0, &self.nodes, index, true));
        if layout_unchanged {
            self.retained.forget_paintings_around(&stale);
            let mut index_changed = false;
            for (index, mut tree) in replacements {
                index_changed |= replace_subtree_in_place(&mut self.nodes, index, &mut tree, 0);
            }
            if index_changed {
                let revision = self.next_tree_revision();
                self.tree_index.rebuild(&self.nodes, revision);
            }
            self.routing.invalidate_input_filter_masks();
            return Refresh::LayoutUnchanged;
        }
        self.retained.remove(&stale);
        let mut nodes = Vec::with_capacity(self.nodes.len());
        append(&self.nodes, ROOT, &mut replacements, &mut nodes);
        self.replace_tree(nodes);
        Refresh::LayoutChanged
    }

    fn ids_of_changed_nodes(
        &self,
        covered: &BTreeSet<usize>,
        replacements: &BTreeMap<usize, Vec<Node>>,
    ) -> Vec<NodeId> {
        let rebuilt: BTreeMap<_, _> = (replacements.values())
            .flat_map(|tree| {
                tree.iter()
                    .map(move |node| (node.id, (node, tree.as_slice())))
            })
            .collect();
        (covered.iter().map(|index| &self.nodes[*index]))
            .filter(|&earlier| {
                !rebuilt
                    .get(&earlier.id)
                    .is_some_and(|(node, tree)| node.is_built_like(tree, earlier, &self.nodes))
            })
            .map(|earlier| earlier.id)
            .collect()
    }

    fn ids_of_components_reading_values(&self, covered: &BTreeSet<usize>) -> Vec<NodeId> {
        (covered.iter().map(|index| &self.nodes[*index]))
            .filter(|earlier| {
                (earlier.component.as_ref())
                    .is_some_and(|component| !component.lays_out_and_paints_from_its_nodes())
            })
            .map(|earlier| earlier.id)
            .collect()
    }
}

pub(super) fn index_of(nodes: &[Node], id: NodeId) -> Option<usize> {
    nodes.iter().position(|node| node.id == id)
}

pub(super) fn collect_descendants(nodes: &[Node], index: usize, result: &mut BTreeSet<usize>) {
    let _already_covered_by_an_outer_component = result.insert(index);
    for child in &nodes[index].children {
        collect_descendants(nodes, *child, result);
    }
}

pub(super) fn collect_descendants_vec(nodes: &[Node], index: usize, result: &mut Vec<usize>) {
    result.push(index);
    for &child in &nodes[index].children {
        collect_descendants_vec(nodes, child, result);
    }
}

pub(super) fn append(
    source: &[Node],
    index: usize,
    replacements: &mut BTreeMap<usize, Vec<Node>>,
    target: &mut Vec<Node>,
) {
    if let Some(replacement) = replacements.remove(&index) {
        append(&replacement, 0, &mut BTreeMap::new(), target);
        return;
    }
    let result = target.len();
    let mut node = source[index].clone();
    node.children.clear();
    target.push(node);
    for child in &source[index].children {
        let appended = target.len();
        append(source, *child, replacements, target);
        target[result].children.push(appended);
    }
}

fn subtree_has_same_layout(
    replacement: &[Node],
    replacement_index: usize,
    earlier: &[Node],
    earlier_index: usize,
    is_root: bool,
) -> bool {
    let (node, old) = (&replacement[replacement_index], &earlier[earlier_index]);
    node.children.len() == old.children.len()
        && node.has_same_layout(old, is_root)
        && (node.children.iter().zip(&old.children)).all(|(&new_child, &old_child)| {
            subtree_has_same_layout(replacement, new_child, earlier, old_child, false)
        })
}

fn replace_subtree_in_place(
    nodes: &mut [Node],
    earlier_index: usize,
    replacement: &mut [Node],
    replacement_index: usize,
) -> bool {
    let before: NodeIndexFingerprint = TreeIndex::node_fingerprint(&nodes[earlier_index]);
    let new_children = std::mem::take(&mut replacement[replacement_index].children);
    let old_children = std::mem::take(&mut nodes[earlier_index].children);
    let mut changed = false;
    for (new_child, &old_child) in new_children.into_iter().zip(&old_children) {
        changed |= replace_subtree_in_place(nodes, old_child, replacement, new_child);
    }
    std::mem::swap(
        &mut nodes[earlier_index],
        &mut replacement[replacement_index],
    );
    nodes[earlier_index].children = old_children;
    changed || TreeIndex::node_fingerprint(&nodes[earlier_index]) != before
}
