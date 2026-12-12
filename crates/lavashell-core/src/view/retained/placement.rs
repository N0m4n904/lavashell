// SPDX-License-Identifier: GPL-3.0-only
use super::canvas::PaintedCanvas;
use super::slots::push_placed_hits;
use super::{
    ChildSlot, HitSegment, Painting, PaintingPlace, PlacementInput, RetainedHits, SlotCulling,
};
use crate::geometry::{Point, Scale};
use crate::scene::Transform;
use crate::ui::NodeId;
use crate::view::accessibility::AccessibilityExport;
use crate::view::input::InputRouting;
use crate::view::layout::ShownBounds;
use crate::view::output::{GroupId, Painted, PlacedComponent, placed_at};
use crate::view::paint::{Above, Culling, Detached, Inherited, PaintOutput, Reprojected, Source};
use crate::view::parents::ROOT;
use crate::view::scroll_followers::ScrollFollowers;
use crate::view::{HitClip, PaintedHit, TextMeasurer, TextTarget, View};
use std::borrow::Cow;
use std::sync::Arc;

impl View {
    pub(super) fn reproject_painting(
        &mut self,
        id: NodeId,
        place: &PaintingPlace,
    ) -> Option<Reprojected> {
        if let Some(painting) = self.retained.paintings.get(&id)
            && painting.shared.is_empty()
        {
            if painting.holds_leaving_shared && painting.place != *place {
                return None;
            }
            let painting_move = painting.place.moved_to(place);
            let mut moving = self.routing.moving.inside();
            moving.place(&painting.moving, painting_move.moved);
            return Some(Reprojected::simple(moving, &painting_move));
        }
        let painting = self.retained.paintings.remove(&id)?;
        let painting_move = painting.place.moved_to(place);
        let leaving_shared_unmoved = !painting.holds_leaving_shared || painting.place == *place;
        let reprojected = leaving_shared_unmoved
            .then(|| self.reproject_shared(&painting.shared, &painting.moving, &painting_move))
            .flatten();
        self.retained.paintings.extend([(id, painting)]);
        reprojected
    }

    pub(super) fn restore_painting(&mut self, id: NodeId, placement: &Reprojected) {
        let Some(painting) = self.retained.paintings.get(&id) else {
            return;
        };
        let around_moving = self.routing.moving.current;
        let around_follower = self.routing.moving.current_follower;
        let moved = placement.moved;
        if placement.has_frames() {
            let geometry: Vec<_> = (painting.geometry.iter())
                .filter_map(|&entry| {
                    let index = self.resolve_node_index(entry.index, entry.node)?;
                    let shown = entry.shown_bounds.map(|bounds| ShownBounds {
                        rect: moved.rect(bounds.rect),
                        group: bounds.group.or(around_moving),
                    });
                    Some((
                        index,
                        placement.inside(self, entry.node).rect(entry.rect),
                        entry.painted_group.or(around_follower),
                        shown,
                    ))
                })
                .collect();
            for (index, rect, group, shown) in geometry {
                self.layout[index].rect = rect;
                self.layout[index].painted_group = group;
                self.layout[index].shown_bounds = shown;
            }
        } else {
            for &entry in &painting.geometry {
                if let Some(index) = self.resolve_node_index(entry.index, entry.node) {
                    self.layout[index].rect = moved.rect(entry.rect);
                    self.layout[index].painted_group = entry.painted_group.or(around_follower);
                    self.layout[index].shown_bounds =
                        entry.shown_bounds.map(|bounds| ShownBounds {
                            rect: moved.rect(bounds.rect),
                            group: bounds.group.or(around_moving),
                        });
                }
            }
        }
        let needs_hit_refresh = painting.tree_revision != self.tree_index.revision()
            || painting.composition_revision != self.composition_revision();
        let moved = placement.moved.scale;
        for (node, scale) in &painting.fields {
            if let Some(field) = self.editing.positions.get_mut(node) {
                field.scale = Scale {
                    x: scale.x * moved.x,
                    y: scale.y * moved.y,
                };
            }
        }
        if needs_hit_refresh {
            self.restore_input_hits(id);
        }
    }

    fn restore_input_hits(&mut self, id: NodeId) {
        let Some(painting) = self.retained.paintings.get_mut(&id) else {
            return;
        };
        let refresh = |hits: &mut [PaintedHit]| {
            for hit in hits {
                let PaintedHit::Input(hit) = hit else {
                    continue;
                };
                let index = self.tree_index.index_of(hit.id);
                if let Some(target) = hit.input {
                    hit.input = index.map(|index| TextTarget { index, ..target });
                } else if let Some(index) = index {
                    hit.use_gestures_of(&self.nodes[index]);
                }
            }
        };
        match &mut painting.hits {
            RetainedHits::Flat(hits) => refresh(hits),
            RetainedHits::Segmented(segments) => {
                for segment in segments {
                    if let HitSegment::Hits(hits) = segment {
                        refresh(hits);
                    }
                }
            }
        }
    }

    pub(super) fn place_painting(
        &mut self,
        target: PlacementInput<'_>,
        mut placement: Reprojected,
        text: &mut impl TextMeasurer,
    ) {
        let needs_take = self.retained.paintings.get(&target.id).is_some_and(|p| {
            !p.child_slots.is_empty()
                || matches!(p.hits, RetainedHits::Segmented(_))
                || p.canvases
                    .iter()
                    .any(|canvas| self.retained.canvases.needs_refresh(canvas.id))
        });
        if needs_take {
            let Some(painting) = self.retained.paintings.remove(&target.id) else {
                return;
            };
            self.place_taken_painting(&painting, &target, placement, text);
            self.retained.paintings.extend([(target.id, painting)]);
            return;
        }
        let Some(painting) = self.retained.paintings.get(&target.id) else {
            return;
        };
        let around = self.routing.moving.current;
        let moved = placement.moved;
        let detached = self.move_detached(painting, &placement);
        apply_painting_fields(
            painting,
            target.clips,
            &mut placement,
            around,
            detached.flown,
            &mut PlacementTargets {
                painting: &mut self.painting,
                routing: &mut self.routing,
                followers: &mut self.followers,
                accessibility: &mut self.accessibility,
            },
        );
        self.painting.above.extend(detached.above);
        if let RetainedHits::Flat(hits) = &painting.hits {
            push_placed_hits(
                &mut self.routing.painted_hits,
                hits,
                moved,
                target.clips,
                around,
            );
        }
        if !target.target_slot
            && let Some(parent_capture) = self.painting.captures.last_mut()
        {
            parent_capture
                .canvases
                .extend_from_slice(&painting.canvases);
        }
        let items = Arc::clone(&painting.items);
        self.emit_component_items(target.id, target.position, items, target.target_slot);
    }

    fn place_taken_painting(
        &mut self,
        painting: &Painting,
        target: &PlacementInput<'_>,
        mut placement: Reprojected,
        text: &mut impl TextMeasurer,
    ) {
        let around = self.routing.moving.current;
        let around_follower = self.routing.moving.current_follower;
        let detached = self.move_detached(painting, &placement);
        apply_painting_fields(
            painting,
            target.clips,
            &mut placement,
            around,
            detached.flown,
            &mut PlacementTargets {
                painting: &mut self.painting,
                routing: &mut self.routing,
                followers: &mut self.followers,
                accessibility: &mut self.accessibility,
            },
        );
        let moved = placement.moved;
        let child_context = ChildPlacementContext {
            target,
            placement: &placement,
            around,
            around_follower,
        };
        let mut above = detached.above.into_iter();
        let mut emitted_above = 0;
        match &painting.hits {
            RetainedHits::Flat(hits) => {
                push_placed_hits(
                    &mut self.routing.painted_hits,
                    hits,
                    moved,
                    target.clips,
                    around,
                );
            }
            RetainedHits::Segmented(segments) => {
                for segment in segments {
                    match segment {
                        HitSegment::Hits(hits) => {
                            push_placed_hits(
                                &mut self.routing.painted_hits,
                                hits,
                                moved,
                                target.clips,
                                around,
                            );
                        }
                        HitSegment::ModalCutoff => self.shut_off_hits_below_modal(),
                        HitSegment::Child(slot_index) => {
                            if let Some(slot) = painting.child_slots.get(*slot_index) {
                                let count = slot.above_index.saturating_sub(emitted_above);
                                self.painting.above.extend(above.by_ref().take(count));
                                emitted_above = slot.above_index;
                                self.paint_child_slot(slot, &child_context, text);
                            }
                        }
                    }
                }
            }
        }
        self.painting.above.extend(above);
        self.refresh_painting_canvases(&painting.canvases);
        if !target.target_slot
            && let Some(parent_capture) = self.painting.captures.last_mut()
        {
            parent_capture
                .canvases
                .extend_from_slice(&painting.canvases);
        }
        self.emit_component_items(
            target.id,
            target.position,
            Arc::clone(&painting.items),
            target.target_slot,
        );
    }

    fn move_detached(&self, painting: &Painting, placement: &Reprojected) -> MovedDetached {
        let above = (painting.above.iter())
            .map(|above| above.moved_by(placement.around(self, above.node())))
            .collect();
        let flown = (painting.flown.iter())
            .map(|(node, flown)| (*node, flown.moved_by(placement.around(self, *node))))
            .collect();
        MovedDetached { above, flown }
    }

    fn refresh_painting_canvases(&mut self, canvases: &[PaintedCanvas]) {
        for &canvas in canvases {
            if self.retained.canvases.needs_refresh(canvas.id)
                && self.refresh_canvas_node(canvas.id, Some(canvas.index))
            {
                self.painting.dirty_canvases.push(canvas.id);
            }
        }
    }

    fn paint_child_slot(
        &mut self,
        slot: &ChildSlot,
        context: &ChildPlacementContext<'_>,
        text: &mut impl TextMeasurer,
    ) {
        let Some(child_index) = self.resolve_node_index(slot.index, slot.id) else {
            return;
        };
        let composed_parent = self
            .resolve_node_index(slot.composed_parent_index, slot.composed_parent)
            .unwrap_or(ROOT);
        let child_moved = if context.placement.has_frames() {
            context.placement.inside(self, slot.id)
        } else {
            context.placement.moved
        };
        let child_transform = child_moved.then(slot.transform);
        let child_culling = match slot.culling {
            SlotCulling::Inherited => context.target.culling,
            SlotCulling::Off => Culling::Off,
            SlotCulling::Scoped(culling) => culling.shown_from(child_moved),
        };
        let child_laid_out = slot
            .laid_out
            .offset(context.placement.shift.x, context.placement.shift.y);
        let saved_moving = self.routing.moving.current;
        let saved_follower = self.routing.moving.current_follower;
        self.routing.moving.current = slot.moving_group.or(context.around);
        self.routing.moving.current_follower = slot.follower_group.or(context.around_follower);
        let outside_culled = std::mem::take(&mut self.painting.culled);
        let previous_slot = self.painting.capturing_slot.replace(slot.id);
        let identity_clips = context.target.clips.is_empty()
            && child_moved == Transform::IDENTITY
            && context.around.is_none();
        let child_clips: Cow<'_, [HitClip]> = if identity_clips {
            Cow::Borrowed(&slot.clips)
        } else {
            Cow::Owned(
                context
                    .target
                    .clips
                    .iter()
                    .copied()
                    .chain(slot.clips.iter().map(|clip| {
                        let clip = clip.mapped(child_moved);
                        clip.in_group(clip.group.or(context.around))
                    }))
                    .collect(),
            )
        };
        let inherited = Inherited {
            clips: &child_clips,
            content_colors: &slot.content_colors,
            source: Source::Composition,
            composed_parent,
            laid_out: child_laid_out,
            culling: child_culling,
        };
        self.paint(
            child_index,
            slot.position,
            slot.origin,
            child_transform,
            inherited,
            text,
        );
        self.painting.capturing_slot = previous_slot;
        let child_culled = std::mem::replace(&mut self.painting.culled, outside_culled);
        self.painting.culled |= child_culled;
        if child_culled {
            for &(group, covers) in &slot.scroll_covers {
                self.followers.record_culling(group, covers);
            }
        }
        self.routing.moving.current = saved_moving;
        self.routing.moving.current_follower = saved_follower;
    }

    fn emit_component_items(
        &mut self,
        id: NodeId,
        position: Point,
        items: Arc<[Painted]>,
        target_slot: bool,
    ) {
        let group = placed_at(position);
        if target_slot {
            self.painting
                .component_slots
                .insert(id, PlacedComponent { group, items });
        } else {
            self.painting.canvas.nest(Painted::Group {
                id: GroupId::Component(id),
                group,
                items,
            });
        }
    }
}

struct MovedDetached {
    above: Vec<Above>,
    flown: Vec<(NodeId, Detached)>,
}

struct PlacementTargets<'a> {
    painting: &'a mut PaintOutput,
    routing: &'a mut InputRouting,
    followers: &'a mut ScrollFollowers,
    accessibility: &'a mut AccessibilityExport,
}

fn apply_painting_fields(
    painting: &Painting,
    clips: &[HitClip],
    placement: &mut Reprojected,
    around: Option<GroupId>,
    flown: Vec<(NodeId, Detached)>,
    targets: &mut PlacementTargets<'_>,
) {
    let moved = placement.moved;
    targets.painting.culled |= painting.culled_outside.is_some();
    targets
        .routing
        .moving
        .adopt(std::mem::take(&mut placement.moving));
    let accessibility = if targets.accessibility.active {
        let text_geometry = targets.accessibility.text_geometry;
        (painting.accessibility_geometry.iter())
            .map(|(node, geometry)| {
                let defer_clips = targets
                    .routing
                    .moving
                    .defers_clips(geometry.group.or(around), text_geometry);
                (*node, geometry.placed(moved, clips, around, defer_clips))
            })
            .collect()
    } else {
        Vec::new()
    };
    for &(node, geometry) in &painting.scroll_geometry {
        targets
            .painting
            .scroll_geometry
            .extend([(node, geometry.placed(moved, around))]);
    }
    targets.followers.extend(painting.followers.iter().cloned());
    targets.painting.flown.extend(flown);
    (targets.painting.shared).extend(
        (std::mem::take(&mut placement.shared).into_iter()).map(|shared| shared.inside(around)),
    );
    targets.painting.holds_leaving_shared |= painting.holds_leaving_shared;
    targets
        .painting
        .presented
        .extend(std::mem::take(&mut placement.presented));
    for (node, geometry) in accessibility {
        targets.accessibility.geometry.extend([(node, geometry)]);
    }
}

struct ChildPlacementContext<'a> {
    target: &'a PlacementInput<'a>,
    placement: &'a Reprojected,
    around: Option<GroupId>,
    around_follower: Option<GroupId>,
}
