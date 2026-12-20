// SPDX-License-Identifier: GPL-3.0-only
use super::group::Unwind;
use super::scroll::Scrolled;
use super::{Playback, Surfaces, material, opacity};
use crate::animation::{Animation, Playing, Vector};
use crate::effects::{Material, ShaderFill, ShapedMaterial};
use crate::geometry::{Point, Rect};
use crate::scene::tree::{Slot, TransformMotion};
use crate::scene::{Affine, Brush, DrawCommand, Transform};
use crate::scroll::ScrollState;
use crate::shape::{Corners, Radius, RoundedRect};
use crate::ui::{ModifierElement, NodeId};
use crate::units::{Dp, FiniteRadians, Fraction, Radians};
use crate::view::output::{GroupId, Scope};
use crate::view::transition::{AnimatedVisual, GroupStep};
use crate::view::{HitClip, View};
use std::borrow::Cow;

pub(super) struct ModifierInput<'v, 'c> {
    pub transform: Transform,
    pub radius_scale: Transform,
    pub surfaces: Surfaces,
    pub visual: Option<&'v AnimatedVisual>,
    pub clips: &'c [HitClip],
    pub offsets: Playback,
}

pub(super) struct PaintedModifiers<'c> {
    pub pos: Point,
    pub transform: Transform,
    pub offset_at_rest: Point,
    pub clips: Cow<'c, [HitClip]>,
    pub groups: Vec<material::Group>,
}

impl View {
    pub(super) fn paint_modifiers<'c>(
        &mut self,
        index: usize,
        slot: Point,
        input: &ModifierInput<'_, 'c>,
        unwind: &mut Unwind,
    ) -> PaintedModifiers<'c> {
        let id = self.nodes[index].id;
        let end = self.nodes[index].modifier.len();
        let departing = Departing::of(input.visual, end);
        let mut painter = ModifierPainter {
            view: self,
            index,
            id,
            slot,
            input,
            unwind,
            painted: PaintedModifiers {
                pos: slot,
                transform: input.transform,
                offset_at_rest: Point::default(),
                clips: Cow::Borrowed(input.clips),
                groups: Vec::new(),
            },
        };
        for step in 0..end {
            painter.move_to_layer(step);
            painter.departing(&departing, step);
            painter.element(step);
        }
        painter.move_to_layer(end);
        painter.departing(&departing, end);
        painter.painted
    }
}

struct ModifierPainter<'a, 'v, 'c> {
    view: &'a mut View,
    index: usize,
    id: NodeId,
    slot: Point,
    input: &'a ModifierInput<'v, 'c>,
    unwind: &'a mut Unwind,
    painted: PaintedModifiers<'c>,
}

impl<'v> ModifierPainter<'_, 'v, '_> {
    fn move_to_layer(&mut self, step: usize) {
        let start = self.view.layout[self.index].starts[step];
        self.painted.pos = self.slot.offset(start.x, start.y);
    }

    fn laid_out_at_position(&self, step: usize) -> Rect {
        let (pos, size) = (self.painted.pos, self.view.layout[self.index].layers[step]);
        Rect::new(pos.x, pos.y, size.width, size.height)
    }

    fn animated(
        &self,
        steps: fn(&AnimatedVisual) -> Option<usize>,
        step: usize,
    ) -> Option<&'v AnimatedVisual> {
        self.input
            .visual
            .filter(|visual| steps(visual) == Some(step))
    }

    fn draw(&mut self, command: DrawCommand) {
        self.view.painting.canvas.push(command);
    }

    fn material(&mut self, rect: Rect, step: usize) {
        let ModifierElement::Material(material) = &self.view.nodes[self.index].modifier[step]
        else {
            return;
        };
        let material = (self.animated(|v| v.steps.present.material, step))
            .and_then(AnimatedVisual::material)
            .unwrap_or(material);
        let commands = self.view.painting.canvas.commands();
        material::paint(
            rect,
            material,
            self.input.surfaces.stretch,
            commands,
            self.unwind,
        );
    }

    fn departing(&mut self, departing: &Departing, step: usize) {
        if let Some(material) = departing.material(step) {
            let rect = self.input.surfaces.rect(self.laid_out_at_position(step));
            let commands = self.view.painting.canvas.commands();
            material::paint(
                rect,
                material,
                self.input.surfaces.stretch,
                commands,
                self.unwind,
            );
        }
        let group = departing.group(step, self.painted.pos);
        self.painted.groups.extend(group);
    }

    fn element(&mut self, step: usize) {
        let laid_out = self.laid_out_at_position(step);
        let rect = self.input.surfaces.rect(laid_out);
        match &self.view.nodes[self.index].modifier[step] {
            ModifierElement::AnimatedOffset(animation) => {
                let animation = animation.clone();
                self.animated_offset(&animation, step);
            }
            ModifierElement::FollowScroll { scroll, travel } => {
                let (scroll, travel) = (scroll.clone(), *travel);
                self.follow_scroll(&scroll, travel, step);
            }
            ModifierElement::AnimatedOpacity(animation) => {
                let animation = animation.clone();
                self.animated_opacity(&animation, step);
            }
            ModifierElement::Rotation(angle) => self.rotation(*angle, rect, step),
            ModifierElement::AnimatedRotation(animation) => {
                let animation = animation.clone();
                self.animated_rotation(&animation, rect, step);
            }
            ModifierElement::AnimatedShrink(animation) => {
                let animation = animation.clone();
                self.animated_shrink(&animation, rect, step);
            }
            ModifierElement::Material(_) => self.material(rect, step),
            ModifierElement::MaterialGroup { material, spacing } => {
                let material = (self.animated(|v| v.steps.present.group.map(|g| g.step), step))
                    .and_then(AnimatedVisual::group_material)
                    .unwrap_or(material);
                self.painted.groups.push(material::Group {
                    material: material.clone(),
                    spacing: *spacing,
                    origin: self.painted.pos,
                });
            }
            ModifierElement::Effect { blur, filter } => {
                let effect = Scope::effect(laid_out.union(rect), *blur, filter.clone());
                self.unwind.scope(&mut self.view.painting.canvas, effect);
            }
            ModifierElement::Clip(corners) => self.clip(*corners, rect, step),
            ModifierElement::ClipRect(bounds, corners) => {
                self.clip_rect(*bounds, *corners, laid_out);
            }
            ModifierElement::Opacity(alpha) => self.opacity(*alpha, step),
            ModifierElement::AnimatedBackground(color) => {
                let brush = color.color().into();
                self.draw(DrawCommand::Fill {
                    shape: rect.into(),
                    brush,
                });
            }
            ModifierElement::Background(brush) => {
                let brush = self.background(brush, step);
                self.draw(DrawCommand::Fill {
                    shape: rect.into(),
                    brush,
                });
            }
            ModifierElement::ShaderFill { fill, corners } => {
                self.shader_fill(fill.clone(), *corners, rect);
            }
            ModifierElement::Border { stroke, corners } => {
                let shape = RoundedRect::new(rect, *corners).into();
                let stroke = stroke.clone().translated(self.painted.pos);
                self.draw(DrawCommand::Stroke { shape, stroke });
            }
            ModifierElement::Backdrop { effect, corners } => {
                let shape = RoundedRect::new(rect, *corners).into();
                let effect = *effect;
                self.draw(DrawCommand::Backdrop { shape, effect });
            }
            ModifierElement::Shadow { shadow, corners } => {
                self.shadow(*shadow, *corners, rect);
            }
            ModifierElement::Outline {
                stroke,
                corners,
                offset,
            } => self.unwind.push(DrawCommand::Stroke {
                shape: RoundedRect::new(rect, *corners).outset(*offset).into(),
                stroke: stroke.clone().translated(self.painted.pos),
            }),
            ModifierElement::Padding(_)
            | ModifierElement::Width(_)
            | ModifierElement::Height(_)
            | ModifierElement::MinSize(_)
            | ModifierElement::MaxSize(_)
            | ModifierElement::MeasurementLimit(_)
            | ModifierElement::FillWidth
            | ModifierElement::FillHeight
            | ModifierElement::Island(_)
            | ModifierElement::Offset(_)
            | ModifierElement::Position(_)
            | ModifierElement::ShownWhen(_)
            | ModifierElement::Invalid { .. } => {}
        }
    }

    fn shadow(&mut self, shadow: crate::effects::Shadow, corners: Corners, rect: Rect) {
        let shape = RoundedRect::new(rect, corners).into();
        let command = DrawCommand::Shadow { shape, shadow };
        if shadow.inset {
            self.unwind.push(command);
        } else {
            self.draw(command);
        }
    }

    fn shader_fill(&mut self, fill: ShaderFill, corners: Corners, rect: Rect) {
        let shape = RoundedRect::new(rect, corners);
        self.draw(DrawCommand::ShaderFill { shape, fill });
    }

    fn animated_opacity(&mut self, animation: &Animation<f64>, step: usize) {
        let opacity = Playback::InSlot.slot(animation, |alpha| *alpha, Playing::clone);
        self.open_group(step, Slot::Value(Affine::IDENTITY), opacity);
    }

    fn rotation(&mut self, angle: FiniteRadians, rect: Rect, step: usize) {
        let transform = Slot::Value(rotation_transform(rect.center(), angle.get()));
        self.open_unapplied_group(step, transform, Slot::Value(1.0));
    }

    fn animated_rotation(&mut self, animation: &Animation<Radians>, rect: Rect, step: usize) {
        let pivot = rect.center();
        let slot = Playback::InSlot.slot(
            animation,
            |angle| rotation_transform(pivot, *angle),
            |playing| TransformMotion::Rotate {
                angle: playing.clone(),
                pivot,
            },
        );
        self.open_unapplied_group(step, slot, Slot::Value(1.0));
    }

    fn animated_shrink(&mut self, animation: &Animation<f64>, rect: Rect, step: usize) {
        let pivot = rect.center();
        let slot = Playback::InSlot.slot(
            animation,
            |factor| Affine::shrink_about(pivot, *factor),
            |playing| TransformMotion::Shrink {
                factor: playing.clone(),
                pivot,
            },
        );
        self.open_unapplied_group(step, slot, Slot::Value(1.0));
    }

    fn open_group(&mut self, step: usize, transform: Slot<Affine>, opacity: Slot<f64>) {
        let group = GroupId::Animated {
            node: self.id,
            step,
        };
        let outer = self.painted.transform;
        let open = self.view.open_group(group, transform, opacity, outer);
        self.unwind.close(open);
    }

    fn open_unapplied_group(&mut self, step: usize, transform: Slot<Affine>, opacity: Slot<f64>) {
        let group = GroupId::Animated {
            node: self.id,
            step,
        };
        let outer = self.painted.transform;
        let open = self
            .view
            .open_unapplied_group(group, transform, opacity, outer);
        self.unwind.close(open);
    }

    fn animated_offset(&mut self, animation: &Animation<Point>, step: usize) {
        let translation = |vector: &Vector<2>| Affine::translating(*vector);
        let slot = self.input.offsets.slot(
            animation,
            |offset| Affine::translate(*offset),
            |playing| {
                let end = Affine::translate(*playing.end());
                TransformMotion::Affine(playing.mapped(end, translation))
            },
        );
        let offset = animation.peek();
        let end = slot.end().translation;
        self.painted.offset_at_rest = self.painted.offset_at_rest.offset(end.x, end.y);
        self.open_group(step, slot, Slot::Value(1.0));
        self.painted.transform = (self.painted.transform).then(Transform::translation(offset));
    }

    fn follow_scroll(&mut self, scroll: &ScrollState, travel: Dp, step: usize) {
        let group = GroupId::Animated {
            node: self.id,
            step,
        };
        let follow = Scrolled::following(group, scroll, travel, self.input.offsets);
        let (end, shift) = (follow.resting(), follow.shift);
        self.painted.offset_at_rest = self.painted.offset_at_rest.offset(end.x, end.y);
        let open = (self.view).open_scrolled(group, follow, self.painted.transform);
        self.unwind.close(open);
        self.painted.transform = (self.painted.transform).then(Transform::translation(shift));
    }

    fn background(&self, brush: &Brush, step: usize) -> Brush {
        match brush {
            Brush::Solid(color) => Brush::Solid(
                self.animated(|v| v.steps.background, step)
                    .map_or(*color, |v| v.visual.appearance.background.color),
            ),
            Brush::Gradient(_) => brush.clone().translated(self.painted.pos),
        }
    }

    fn clip(&mut self, corners: Corners, rect: Rect, step: usize) {
        let corners = match self.animated(|v| v.steps.clip, step) {
            Some(v) if v.transition.appearance.is_some() => {
                let scale = self.input.radius_scale.scale;
                (v.visual.appearance.corners).map(|r| Radius::new(r / scale.x, r / scale.y))
            }
            _ => corners.into(),
        };
        let (transform, clips) = (self.painted.transform, &mut self.painted.clips);
        (self.view).clip_scope(rect, corners, transform, clips, self.unwind);
    }

    fn clip_rect(&mut self, bounds: Rect, corners: Corners, laid_out: Rect) {
        let pos = self.painted.pos;
        let placed = Rect::new(
            pos.x + bounds.x,
            pos.y + bounds.y,
            bounds.width.max(Dp::ZERO),
            bounds.height.max(Dp::ZERO),
        );
        let rect = self.input.surfaces.placed(placed, laid_out);
        let (transform, clips) = (self.painted.transform, &mut self.painted.clips);
        (self.view).clip_scope(rect, corners.into(), transform, clips, self.unwind);
    }

    fn opacity(&mut self, alpha: Fraction, step: usize) {
        let alpha = (self.animated(|v| v.steps.opacity, step))
            .map_or(alpha, |v| v.visual.appearance.opacity);
        opacity::paint(&mut self.view.painting.canvas, alpha, self.unwind);
    }
}

fn rotation_transform(pivot: Point, angle: Radians) -> Affine {
    if angle.is_full_turn() {
        Affine::IDENTITY
    } else {
        Affine::rotate_about(pivot, angle)
    }
}

struct Departing<'a> {
    material: Option<(usize, &'a ShapedMaterial)>,
    group: Option<(GroupStep, &'a Material)>,
}

impl<'a> Departing<'a> {
    fn of(visual: Option<&'a AnimatedVisual>, end: usize) -> Self {
        let steps = visual
            .map(|visual| visual.steps.departing)
            .unwrap_or_default();
        Self {
            material: (steps
                .material
                .zip(visual.and_then(AnimatedVisual::material)))
            .map(|(step, material)| (step.min(end), material)),
            group: (steps
                .group
                .zip(visual.and_then(AnimatedVisual::group_material)))
            .map(|(group, material)| {
                (
                    GroupStep {
                        step: group.step.min(end),
                        ..group
                    },
                    material,
                )
            }),
        }
    }

    fn material(&self, step: usize) -> Option<&'a ShapedMaterial> {
        (self.material).and_then(|(at, material)| (at == step).then_some(material))
    }

    fn group(&self, step: usize, origin: Point) -> Option<material::Group> {
        let (group, material) = self.group.filter(|(group, _)| group.step == step)?;
        Some(material::Group {
            material: material.clone(),
            spacing: group.spacing,
            origin,
        })
    }
}
