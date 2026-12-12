// SPDX-License-Identifier: GPL-3.0-only
use super::Surfaces;
use super::culling::Culling;
use super::scale;
use crate::effects::blur_reach;
use crate::geometry::{Point, Rect};
use crate::output::finest_step;
use crate::reactive::{Phase, untracked};
use crate::scene::Transform;
use crate::scroll::ScrollState;
use crate::ui::{FieldContent, Identity, ModifierElement, NodeKind};
use crate::units::Dp;
use crate::view::layout::{Layout, ShownBounds, shown_children};
use crate::view::scroll::ScrollGeometry;
use crate::view::{HitClip, View, accessibility};
use lavashell_enum_values::FlagSet;

pub(super) struct Offscreen(Vec<Placed>, Rect);

struct Placed {
    index: usize,
    rect: Rect,
    content: Rect,
    clip: SubtreeClip,
}

#[derive(Clone, Copy)]
enum SubtreeClip {
    Unclipped,
    Clipped(Option<Rect>),
}

impl SubtreeClip {
    fn intersect(self, rect: Rect) -> Self {
        match self {
            Self::Unclipped => Self::Clipped(Some(rect)),
            Self::Clipped(current) => {
                Self::Clipped(current.and_then(|current| current.intersection(rect)))
            }
        }
    }

    fn intersect_clip(self, clip: Option<Rect>) -> Self {
        match clip {
            Some(rect) => self.intersect(rect),
            None => Self::Clipped(None),
        }
    }

    fn is_clipped(self) -> bool {
        matches!(self, Self::Clipped(_))
    }
}

#[derive(Clone, Copy)]
struct NodeClips {
    first_step: usize,
    clipped: Option<Rect>,
}

enum ClipScan {
    Unclipped,
    Clipped(NodeClips),
    MissingLayout,
}

enum Reach {
    Paints,
    Spans(Rect),
}

struct NodeGeometry {
    index: usize,
    at: Point,
    rect: Rect,
    laid_out: Rect,
    content: Rect,
    inner: Point,
    node_clip: SubtreeClip,
}

impl NodeGeometry {
    fn placed(&self) -> Placed {
        Placed {
            index: self.index,
            rect: self.rect,
            content: self.content,
            clip: self.node_clip,
        }
    }
}

impl View {
    pub(super) fn offscreen(
        &self,
        index: usize,
        pos: Point,
        origin: Point,
        culling: Culling,
    ) -> Option<Offscreen> {
        if culling == Culling::Off {
            return None;
        }
        let mut placed = Vec::new();
        match self.reach(
            index,
            pos,
            origin,
            SubtreeClip::Unclipped,
            culling,
            &mut placed,
        ) {
            Reach::Spans(extent) if culling.culls(extent) => Some(Offscreen(placed, extent)),
            Reach::Spans(_) | Reach::Paints => None,
        }
    }

    pub(super) fn place_offscreen(
        &mut self,
        offscreen: Offscreen,
        transform: Transform,
        clips: &[HitClip],
    ) {
        let track_accessibility = self.accessibility.active;
        for Placed {
            index,
            rect,
            content,
            clip,
        } in offscreen.0
        {
            let bounds = transform.rect(rect);
            let group = self.routing.moving.current;
            self.layout[index].rect = bounds;
            self.layout[index].painted_group = self.routing.moving.current_follower;
            self.layout[index].shown_bounds = Some(ShownBounds {
                rect: bounds,
                group,
            });
            let transformed_content = transform.rect(content);
            if self.nodes[index].scroll_axis().is_some() {
                let scroll_geometry = ScrollGeometry {
                    content: transformed_content,
                    scale: transform.scale,
                    group,
                };
                self.painting
                    .scroll_geometry
                    .extend([(self.nodes[index].id, scroll_geometry)]);
            }
            if track_accessibility {
                let defer_clips = self
                    .routing
                    .moving
                    .defers_clips(group, self.accessibility.text_geometry);
                let mut geometry = accessibility::SemanticGeometry::new(
                    bounds,
                    transformed_content,
                    transform.scale,
                    clips,
                    group,
                    defer_clips,
                );
                match clip {
                    SubtreeClip::Unclipped => {}
                    SubtreeClip::Clipped(Some(clip)) => {
                        geometry = geometry.clip_in_group(transform.rect(clip));
                    }
                    SubtreeClip::Clipped(None) => geometry = geometry.clipped_out(),
                }
                let id = self.nodes[index].id;
                self.accessibility.geometry.extend([(id, geometry)]);
            }
            let node = &self.nodes[index];
            if let Some(component) = &node.component
                && component.scope.dirty().contains(Phase::Paint)
            {
                component.scope.forget(Phase::Paint);
                self.retained.forget_painting(node.id);
            }
            if matches!(node.kind, NodeKind::Canvas { .. }) {
                self.retained.canvases.cull(node.id);
            }
        }
        self.painting.culled |= offscreen.1.width > Dp::ZERO && offscreen.1.height > Dp::ZERO;
    }

    fn reach(
        &self,
        index: usize,
        pos: Point,
        origin: Point,
        ancestor_clip: SubtreeClip,
        culling: Culling,
        placed: &mut Vec<Placed>,
    ) -> Reach {
        let (Some(moved), Some(shift)) = (self.resting_offset(index), self.resting_shift(index))
        else {
            return Reach::Paints;
        };
        let layout = &self.layout[index];
        let at = pos.offset(moved.x, moved.y);
        let rect = Rect::new(
            at.x + layout.offset.x,
            at.y + layout.offset.y,
            layout.size.width,
            layout.size.height,
        );
        let laid_out = rect.translated(Point::new(-origin.x, -origin.y));
        if self.must_paint_for_side_effects(index, laid_out) {
            return Reach::Paints;
        }
        let start = at.offset(layout.content_start().x, layout.content_start().y);
        let content = Rect::from_size(layout.innermost_layer()).translated(start);
        let rotated = self.is_rotated(index);
        let own_clips = match self.unrotated_clips(index, pos) {
            ClipScan::MissingLayout => return Reach::Paints,
            ClipScan::Unclipped => None,
            ClipScan::Clipped(clips) => Some(clips),
        };
        let scroll_clip = (!rotated && self.scroll_state(index).is_some()).then_some(content);
        let mut node_clip = ancestor_clip;
        if let Some(clips) = own_clips {
            node_clip = node_clip.intersect_clip(clips.clipped);
        }
        if let Some(clip) = scroll_clip {
            node_clip = node_clip.intersect(clip);
        }
        let geometry = NodeGeometry {
            index,
            at,
            rect,
            laid_out,
            content,
            inner: start.offset(shift.x, shift.y),
            node_clip,
        };
        if ancestor_clip.is_clipped() {
            return self.reach_inside_clip(&geometry, placed);
        }
        self.reach_unclipped(&geometry, rotated, own_clips, scroll_clip, culling, placed)
    }

    fn reach_inside_clip(&self, geometry: &NodeGeometry, placed: &mut Vec<Placed>) -> Reach {
        if !self.interaction_is_still(geometry.index) {
            return Reach::Paints;
        }
        placed.push(geometry.placed());
        if self.place_clipped_children(geometry.index, geometry.inner, geometry.node_clip, placed) {
            Reach::Spans(geometry.rect)
        } else {
            Reach::Paints
        }
    }

    fn reach_unclipped(
        &self,
        geometry: &NodeGeometry,
        rotated: bool,
        own_clips: Option<NodeClips>,
        scroll_clip: Option<Rect>,
        culling: Culling,
        placed: &mut Vec<Placed>,
    ) -> Reach {
        let index = geometry.index;
        if scale::about(geometry.laid_out, self.nodes[index].visual_scale.get()).is_some() {
            return Reach::Paints;
        }
        let step = finest_step();
        let Some(interaction) = self.still_interaction_reach(index, step) else {
            return Reach::Paints;
        };

        if let Some(clips) = own_clips {
            let before = &self.nodes[index].modifier[..clips.first_step];
            let overflow = modifier_overflow(before, interaction, step);
            let content_overflow = content_overflow(before, step);
            let base = geometry.rect.outset(overflow);
            let extent = match clips.clipped {
                Some(clip) if clip.width > Dp::ZERO && clip.height > Dp::ZERO => base.union(clip),
                _ => base,
            }
            .outset(content_overflow);
            if !culling.culls(extent) {
                return Reach::Paints;
            }
            placed.push(geometry.placed());
            if !self.place_clipped_children(index, geometry.inner, geometry.node_clip, placed) {
                return Reach::Paints;
            }
            return Reach::Spans(extent);
        }

        if matches!(self.nodes[index].kind, NodeKind::Canvas { .. }) {
            return Reach::Paints;
        }
        let modifiers = &self.nodes[index].modifier;
        let overflow = modifier_overflow(modifiers, interaction, step);
        let content_overflow = content_overflow(modifiers, step);
        let mut children = shown_children(&self.nodes, &self.layout, index).peekable();
        if rotated {
            if children.peek().is_some() || self.has_non_zero_animated_offset(index) {
                return Reach::Paints;
            }
            let base = geometry.rect.outset(overflow + content_overflow);
            let Some(extent) = self.rotated_extent(index, geometry.at, base) else {
                return Reach::Paints;
            };
            if !culling.culls(extent) {
                return Reach::Paints;
            }
            placed.push(geometry.placed());
            return Reach::Spans(extent);
        }

        if scroll_clip.is_some() {
            let extent = geometry.rect.outset(overflow).outset(content_overflow);
            if !culling.culls(extent) {
                return Reach::Paints;
            }
            placed.push(geometry.placed());
            return if self.place_clipped_children(index, geometry.inner, geometry.node_clip, placed)
            {
                Reach::Spans(extent)
            } else {
                Reach::Paints
            };
        }
        let layout = &self.layout[index];
        let mut extent = geometry.rect.outset(overflow);
        if !culling.culls(extent.outset(content_overflow)) {
            return Reach::Paints;
        }
        placed.push(geometry.placed());
        for (position, child) in children {
            let offset = layout.children[position];
            let child_pos = geometry.inner.offset(offset.x, offset.y);
            match self.reach(
                child,
                child_pos,
                geometry.inner,
                geometry.node_clip,
                culling,
                placed,
            ) {
                Reach::Paints => return Reach::Paints,
                Reach::Spans(child_extent) => {
                    extent = extent.union(child_extent);
                    if !culling.culls(extent.outset(content_overflow)) {
                        return Reach::Paints;
                    }
                }
            }
        }
        Reach::Spans(extent.outset(content_overflow))
    }

    fn place_clipped_children(
        &self,
        index: usize,
        inner: Point,
        clip: SubtreeClip,
        placed: &mut Vec<Placed>,
    ) -> bool {
        let layout = &self.layout[index];
        for (position, child) in shown_children(&self.nodes, &self.layout, index) {
            let offset = layout.children[position];
            let child_pos = inner.offset(offset.x, offset.y);
            if matches!(
                self.reach(child, child_pos, inner, clip, Culling::Everything, placed),
                Reach::Paints
            ) {
                return false;
            }
        }
        true
    }

    fn must_paint_for_side_effects(&self, index: usize, laid_out: Rect) -> bool {
        let node = &self.nodes[index];
        matches!(node.identity, Identity::Shared { .. })
            || node.modal
            || self.crossings.crossed(index).is_some()
            || self.routing.focus.node() == Some(node.id)
            || !self.rests_at(index, laid_out)
            || self.painting.hover_effects.show_on(node.id)
            || self.shaped_text_is_stale(index)
    }

    fn is_rotated(&self, index: usize) -> bool {
        (self.nodes[index].modifier.iter()).any(is_active_rotation)
    }

    fn has_non_zero_animated_offset(&self, index: usize) -> bool {
        self.nodes[index].modifier.iter().any(|element| {
            matches!(
                element,
                ModifierElement::AnimatedOffset(animation) if animation.peek() != Point::default()
            )
        })
    }

    fn unrotated_clips(&self, index: usize, pos: Point) -> ClipScan {
        let layout = &self.layout[index];
        let mut moved = Point::default();
        let mut found: Option<NodeClips> = None;
        for (step, element) in self.nodes[index].modifier.iter().enumerate() {
            match element {
                ModifierElement::AnimatedOffset(animation) => {
                    let offset = animation.peek();
                    moved = moved.offset(offset.x, offset.y);
                }
                element if is_active_rotation(element) => break,
                ModifierElement::Clip(_) | ModifierElement::ClipRect(..) => {
                    let Some(rect) =
                        clip_rect_at(element, layout, step, pos.offset(moved.x, moved.y))
                    else {
                        return ClipScan::MissingLayout;
                    };
                    found = Some(intersect_node_clip(found, step, rect));
                }
                _ => {}
            }
        }
        found.map_or(ClipScan::Unclipped, ClipScan::Clipped)
    }

    fn rotated_extent(&self, index: usize, at: Point, base: Rect) -> Option<Rect> {
        let layout = &self.layout[index];
        self.nodes[index]
            .modifier
            .iter()
            .enumerate()
            .rev()
            .try_fold(base, |extent, (step, element)| {
                if is_active_rotation(element) {
                    Some(rotated_bounds(extent, layer_center(layout, step, at)?))
                } else {
                    Some(extent)
                }
            })
    }

    fn resting_offset(&self, index: usize) -> Option<Point> {
        (self.nodes[index].modifier.iter()).try_fold(Point::default(), |moved, element| {
            match element {
                ModifierElement::AnimatedOffset(animation) if !animation.is_running() => {
                    let at = animation.peek();
                    Some(moved.offset(at.x, at.y))
                }
                ModifierElement::AnimatedOffset(_) | ModifierElement::FollowScroll { .. } => None,
                _ => Some(moved),
            }
        })
    }

    fn resting_shift(&self, index: usize) -> Option<Point> {
        let moving = (self.scroll_state(index))
            .and_then(ScrollState::moving_animation)
            .is_some_and(|animation| animation.is_running());
        (!moving).then(|| {
            untracked(|| (self.scrolls).content_shift(&self.nodes[index], &self.layout[index]))
        })
    }

    fn shaped_text_is_stale(&self, index: usize) -> bool {
        let node = &self.nodes[index];
        let value = match &node.kind {
            NodeKind::Text(value, _)
                if self.accessibility.text_geometry || self.text_selectable(index) =>
            {
                value
            }
            NodeKind::TextInput {
                content: FieldContent::Plain { value, .. },
                ..
            } => value,
            _ => return false,
        };
        (self.editing.positions.get(&node.id)).is_none_or(|shaped| shaped.value != *value)
    }
}

fn clip_rect_at(
    element: &ModifierElement,
    layout: &Layout,
    step: usize,
    base: Point,
) -> Option<Rect> {
    let start = *layout.starts.get(step)?;
    let size = *layout.layers.get(step)?;
    let layer_pos = base.offset(start.x, start.y);
    let laid_out = Rect::new(layer_pos.x, layer_pos.y, size.width, size.height);
    match element {
        ModifierElement::Clip(_) => Some(laid_out),
        ModifierElement::ClipRect(bounds, _) => {
            let placed = Rect::new(
                layer_pos.x + bounds.x,
                layer_pos.y + bounds.y,
                bounds.width.max(Dp::ZERO),
                bounds.height.max(Dp::ZERO),
            );
            Some(Surfaces::STILL.placed(placed, laid_out))
        }
        _ => None,
    }
}

fn intersect_node_clip(existing: Option<NodeClips>, step: usize, rect: Rect) -> NodeClips {
    match existing {
        None => NodeClips {
            first_step: step,
            clipped: Some(rect),
        },
        Some(clips) => NodeClips {
            clipped: clips.clipped.and_then(|current| current.intersection(rect)),
            ..clips
        },
    }
}

fn modifier_overflow(modifiers: &[ModifierElement], interaction: Dp, step: f64) -> Dp {
    modifiers
        .iter()
        .map(|element| match element {
            ModifierElement::Shadow { shadow, .. } if !shadow.inset => shadow.reach(step),
            ModifierElement::Outline { stroke, offset, .. } => *offset + stroke.reach(),
            ModifierElement::Border { stroke, .. } => stroke.reach(),
            ModifierElement::Material(shaped) => shaped.material.reach(step),
            _ => Dp::ZERO,
        })
        .fold(interaction, Dp::max)
}

fn content_overflow(modifiers: &[ModifierElement], step: f64) -> Dp {
    modifiers
        .iter()
        .map(|element| match element {
            ModifierElement::Effect { blur, filter } => {
                let filtered = filter
                    .as_ref()
                    .map_or(Dp::ZERO, |filter| filter.outset.get());
                blur.get() * blur_reach(step) + filtered
            }
            ModifierElement::MaterialGroup { material, spacing } => {
                spacing.get() + material.reach(step)
            }
            _ => Dp::ZERO,
        })
        .fold(Dp::ZERO, |total, reach| total + reach)
}

fn is_active_rotation(element: &ModifierElement) -> bool {
    match element {
        ModifierElement::Rotation(angle) => !angle.get().is_full_turn(),
        ModifierElement::AnimatedRotation(angle) => {
            angle.is_running() || !angle.peek().is_full_turn()
        }
        _ => false,
    }
}

fn layer_center(layout: &Layout, step: usize, at: Point) -> Option<Point> {
    let start = *layout.starts.get(step)?;
    let size = *layout.layers.get(step)?;
    Some(Rect::new(at.x + start.x, at.y + start.y, size.width, size.height).center())
}

fn rotated_bounds(extent: Rect, pivot: Point) -> Rect {
    let dx = (pivot.x - extent.x)
        .abs()
        .max((extent.x + extent.width - pivot.x).abs());
    let dy = (pivot.y - extent.y)
        .abs()
        .max((extent.y + extent.height - pivot.y).abs());
    let radius = Dp::new(dx.get().hypot(dy.get()));
    Rect::new(
        pivot.x - radius,
        pivot.y - radius,
        radius * 2.0,
        radius * 2.0,
    )
}
