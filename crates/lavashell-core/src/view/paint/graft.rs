// SPDX-License-Identifier: GPL-3.0-only
use super::Inherited;
use crate::geometry::{Point, Rect};
use crate::scene::tree::{GroupValues, NamespaceId};
use crate::scene::{Affine, Transform};
use crate::shape::{Corners, RoundedRect};
use crate::ui::{Node, NodeId, NodeKind};
use crate::view::graft::GraftBox;
use crate::view::output::{Painted, PaintedLeaf};
use crate::view::{Hit, PaintedHit, View};
use std::collections::{BTreeMap, BTreeSet};

#[derive(Default)]
pub(in crate::view) struct GraftShowing(BTreeMap<NamespaceId, NodeId>);

impl GraftShowing {
    pub fn of(view: &View) -> Self {
        let earlier = &view.painting.graft_showing.0;
        if view.tree_index.grafts().is_empty() && earlier.is_empty() {
            return Self::default();
        }
        let departing: BTreeSet<NodeId> = if earlier.is_empty() {
            BTreeSet::new()
        } else {
            (view.transitions.departures())
                .flat_map(|departure| departure.tree().nodes())
                .filter(|node| grafted_namespace(node).is_some())
                .map(|node| node.id)
                .collect()
        };
        let kept = (earlier.iter()).filter(|(_, node)| departing.contains(node));
        let live = (view.tree_index.grafts().iter()).filter_map(|&index| {
            let node = &view.nodes[index];
            Some((grafted_namespace(node)?, node.id))
        });
        Self(
            kept.map(|(namespace, node)| (*namespace, *node))
                .chain(live)
                .collect(),
        )
    }

    pub fn namespaces(&self) -> impl Iterator<Item = NamespaceId> + '_ {
        self.0.keys().copied()
    }

    pub fn shows(&self, namespace: NamespaceId, node: NodeId) -> bool {
        self.0.get(&namespace) == Some(&node)
    }
}

pub(in crate::view) fn grafted_namespace(node: &Node) -> Option<NamespaceId> {
    match node.kind {
        NodeKind::Graft { namespace, .. } => Some(namespace),
        _ => None,
    }
}

impl View {
    pub(super) fn paint_graft(
        &mut self,
        index: usize,
        namespace: NamespaceId,
        rect: Rect,
        transform: Transform,
        inside: &Inherited,
    ) {
        let node = &self.nodes[index];
        let (id, laid_out) = (node.id, rect.size());
        let area = self.hit_area(transform.rect(rect), inside.clips);
        if node.enabled {
            (self.routing.painted_hits).extend([
                PaintedHit::Input(Hit::new(node, node.focusable, area.clone())),
                PaintedHit::HoverFollower {
                    id,
                    area: area.clone(),
                    laid_out,
                },
            ]);
        }
        (self.routing.painted_hits).push(PaintedHit::Graft(GraftBox::new(id, area, laid_out)));
        if !self.painting.graft_showing.shows(namespace, id) {
            return;
        }
        let placed = GroupValues {
            transform: Affine::translate(Point::new(rect.x, rect.y)),
            clip: Some(RoundedRect::new(
                Rect::from_size(laid_out),
                Corners::default(),
            )),
            ..GroupValues::default()
        };
        self.painting.canvas.nest(Painted::Scope {
            owner: Some(id),
            values: placed,
            items: vec![Painted::Leaf(PaintedLeaf::Graft(namespace))],
        });
    }
}
