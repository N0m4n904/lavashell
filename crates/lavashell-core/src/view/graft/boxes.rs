// SPDX-License-Identifier: GPL-3.0-only
use crate::geometry::{Point, Size};
use crate::ui::NodeId;
use crate::view::moving::Moving;
use crate::view::{HitArea, PaintedHit, View};

#[derive(Clone)]
pub(in crate::view) struct GraftBox {
    id: NodeId,
    area: HitArea,
    laid_out: Size,
}

impl GraftBox {
    pub fn new(id: NodeId, area: HitArea, laid_out: Size) -> Self {
        Self { id, area, laid_out }
    }

    pub fn placed_in(&self, area: HitArea) -> Self {
        Self {
            area,
            ..self.clone()
        }
    }

    pub fn id(&self) -> NodeId {
        self.id
    }

    pub fn area(&self) -> &HitArea {
        &self.area
    }

    pub fn laid_out(&self) -> Size {
        self.laid_out
    }

    pub fn point(&self, at: Point, moving: &Moving) -> Point {
        self.area.laid_out_point(at, moving, self.laid_out)
    }

    pub fn delta(&self, at: Point, delta: Point, moving: &Moving) -> Point {
        let (from, to) = (
            self.point(at, moving),
            self.point(at.offset(delta.x, delta.y), moving),
        );
        Point::new(to.x - from.x, to.y - from.y)
    }
}

impl View {
    pub(in crate::view) fn graft_boxes_after_paint(&mut self) -> Vec<GraftBox> {
        if self.tree_index.grafts().is_empty() {
            return Vec::new();
        }
        let painted: Vec<GraftBox> = (self.routing.painted_hits.iter())
            .filter_map(|hit| match hit {
                PaintedHit::Graft(graft) => Some(graft.clone()),
                _ => None,
            })
            .collect();
        let earlier = std::mem::take(&mut self.routing.graft_boxes);
        let held = earlier.into_iter().filter(|graft| {
            !painted.iter().any(|shown| shown.id == graft.id)
                && self.tree_index.index_of(graft.id).is_some()
                && self.routing.is_captured(graft.id)
        });
        let held: Vec<GraftBox> = held.collect();
        painted.into_iter().chain(held).collect()
    }
}
