// SPDX-License-Identifier: GPL-3.0-only
use crate::geometry::Rect;
use crate::reactive::{Phase, Scope, ScopeKey};
use crate::scene::{DrawCommand, DrawContext, Drawing};
use crate::ui::{NodeId, NodeKind};
use crate::view::View;
use lavashell_enum_values::FlagSet;
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::rc::Rc;
use std::sync::Arc;

type DrawCallback = Rc<dyn Fn(&mut Drawing<'_>)>;

#[derive(Clone, Copy)]
pub(super) struct PaintedCanvas {
    pub id: NodeId,
    pub index: usize,
    pub has_leaf: bool,
}

struct RetainedCanvas {
    scope: Scope,
    rect: Rect,
    draw: DrawCallback,
    draw_context: DrawContext,
    commands: Arc<[DrawCommand]>,
    culled: bool,
}

#[derive(Default)]
pub(in crate::view) struct RetainedCanvases {
    entries: BTreeMap<NodeId, RetainedCanvas>,
    scope_nodes: HashMap<ScopeKey, NodeId>,
}

impl RetainedCanvases {
    pub fn commands(&self, id: NodeId) -> Option<&Arc<[DrawCommand]>> {
        self.entries.get(&id).map(|canvas| &canvas.commands)
    }

    pub fn node_of_scope(&self, scope: ScopeKey) -> Option<NodeId> {
        self.scope_nodes.get(&scope).copied()
    }

    pub fn contains(&self, id: NodeId) -> bool {
        self.entries.contains_key(&id)
    }

    pub fn needs_refresh(&self, id: NodeId) -> bool {
        self.entries
            .get(&id)
            .is_some_and(|canvas| canvas.culled || canvas.scope.dirty().contains(Phase::Paint))
    }

    pub fn cull(&mut self, id: NodeId) {
        if let Some(canvas) = self.entries.get_mut(&id)
            && (canvas.scope.has_read(Phase::Paint) || canvas.scope.dirty().contains(Phase::Paint))
        {
            canvas.scope.forget(Phase::Paint);
            canvas.culled = true;
        }
    }

    pub fn has_dirty(&self) -> bool {
        self.entries
            .values()
            .any(|canvas| canvas.scope.dirty().contains(Phase::Paint))
    }

    pub fn dirty_ids(&self) -> Vec<NodeId> {
        self.entries
            .iter()
            .filter(|(_, canvas)| canvas.scope.dirty().contains(Phase::Paint))
            .map(|(&id, _)| id)
            .collect()
    }

    pub fn all_dirty_updatable(&self, shown: impl Fn(NodeId) -> bool) -> bool {
        self.entries
            .iter()
            .filter(|(_, canvas)| canvas.scope.dirty().contains(Phase::Paint))
            .all(|(&id, _)| shown(id))
    }

    pub fn forget(&mut self, id: NodeId) {
        if let Some(canvas) = self.entries.remove(&id) {
            let key = canvas.scope.key();
            self.scope_nodes
                .retain(|scope_key, node| *scope_key != key && *node != id);
            canvas.scope.forget(Phase::Paint);
        }
    }

    pub fn remove(&mut self, ids: &BTreeSet<NodeId>) {
        if self.entries.is_empty() || ids.is_empty() {
            return;
        }
        if ids.len() < self.entries.len() {
            for &id in ids {
                self.forget(id);
            }
        } else {
            let removed: Vec<NodeId> = self
                .entries
                .keys()
                .copied()
                .filter(|id| ids.contains(id))
                .collect();
            for id in removed {
                self.forget(id);
            }
        }
    }

    pub fn clear(&mut self) {
        self.scope_nodes.clear();
        for (_, canvas) in std::mem::take(&mut self.entries) {
            canvas.scope.forget(Phase::Paint);
        }
    }

    pub fn paint(
        &mut self,
        id: NodeId,
        rect: Rect,
        draw: &DrawCallback,
        draw_context: &DrawContext,
    ) -> Arc<[DrawCommand]> {
        if let Some(cached) = self.entries.get(&id)
            && !cached.culled
            && !cached.scope.dirty().contains(Phase::Paint)
            && cached.rect == rect
            && Rc::ptr_eq(&cached.draw, draw)
            && cached.draw_context == *draw_context
        {
            return Arc::clone(&cached.commands);
        }
        let scope = self
            .entries
            .get(&id)
            .map_or_else(Scope::default, |cached| cached.scope.clone());
        let mut commands = Vec::new();
        scope.track(Phase::Paint, || {
            draw(&mut Drawing::new(&mut commands, rect, draw_context));
        });
        let commands: Arc<[DrawCommand]> = commands.into();
        self.scope_nodes.extend([(scope.key(), id)]);
        self.entries.extend([(
            id,
            RetainedCanvas {
                scope,
                rect,
                draw: Rc::clone(draw),
                draw_context: draw_context.clone(),
                commands: Arc::clone(&commands),
                culled: false,
            },
        )]);
        commands
    }

    pub fn refresh_dirty(
        &mut self,
        id: NodeId,
        draw: &DrawCallback,
        draw_context: &DrawContext,
    ) -> bool {
        let Some(entry) = self.entries.get_mut(&id) else {
            return false;
        };
        if !entry.culled
            && !entry.scope.dirty().contains(Phase::Paint)
            && Rc::ptr_eq(&entry.draw, draw)
            && entry.draw_context == *draw_context
        {
            return false;
        }
        let rect = entry.rect;
        let mut commands = Vec::new();
        entry.scope.track(Phase::Paint, || {
            draw(&mut Drawing::new(&mut commands, rect, draw_context));
        });
        entry.draw = Rc::clone(draw);
        entry.draw_context = draw_context.clone();
        entry.commands = commands.into();
        entry.culled = false;
        true
    }
}

impl View {
    pub(in crate::view) fn refresh_canvas_node(&mut self, id: NodeId, hint: Option<usize>) -> bool {
        let Some(index) = hint
            .and_then(|hint| self.resolve_node_index(hint, id))
            .or_else(|| self.tree_index.index_of(id))
        else {
            return false;
        };
        let NodeKind::Canvas {
            draw, draw_context, ..
        } = &self.nodes[index].kind
        else {
            return false;
        };
        let (draw, draw_context) = (Rc::clone(draw), draw_context.clone());
        self.retained
            .canvases
            .refresh_dirty(id, &draw, &draw_context)
    }
}
