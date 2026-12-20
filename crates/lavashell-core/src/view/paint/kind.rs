// SPDX-License-Identifier: GPL-3.0-only
use super::{Inherited, Source};
use crate::geometry::{Point, Rect};
use crate::scene::tree::{ImageLeaf, Slot, StreamLeaf, TranslationAlignment};
use crate::scene::{Affine, ColoredRange, DrawCommand, Drawing, TextStyle, Transform};
use crate::text_edit::FieldGeometry;
use crate::ui::{NodeId, NodeImage, NodeKind};
use crate::units::Dp;
use crate::view::field::{FieldFocus, TextMove};
use crate::view::output::{GroupId, Painted, PaintedLeaf};
use crate::view::transition::TextBlend;
use crate::view::{Hit, HitClip, PaintedHit, TextMeasurer, TextTarget, View};
use std::rc::Rc;

#[derive(Clone, Copy)]
pub(super) struct KindInput {
    pub bounds: Rect,
    pub rect: Rect,
    pub transform: Transform,
    pub text_blend: Option<TextBlend>,
}

impl View {
    pub(super) fn painted_rect(
        &self,
        index: usize,
        rect: Rect,
        text_blend: Option<TextBlend>,
        text: &mut impl TextMeasurer,
    ) -> Rect {
        match (&self.nodes[index].kind, text_blend) {
            (NodeKind::Text(value, style), Some(blend)) => {
                rect_keeping_lines(rect, value, style, &blend.applied_to(style), text)
            }
            _ => rect,
        }
    }

    pub(super) fn paint_kind(
        &mut self,
        index: usize,
        input: KindInput,
        inside: Inherited,
        text: &mut impl TextMeasurer,
    ) {
        let KindInput {
            bounds,
            rect,
            transform,
            text_blend,
        } = input;
        let colored = |color| inside.content_colors.applied_to(color);
        match &self.nodes[index].kind {
            NodeKind::Text(..) => {
                self.paint_text(index, rect, transform, &inside, text_blend, text);
            }
            NodeKind::Icon {
                icon, color, style, ..
            } => {
                let (icon, color, style) = (*icon, colored(*color), *style);
                self.paint_on_pixels(index, rect, transform, |view, rect| {
                    icon.paint(rect, color, style, view.painting.canvas.commands());
                });
            }
            NodeKind::Canvas {
                draw, draw_context, ..
            } => {
                let id = self.nodes[index].id;
                let (draw, draw_context) = (Rc::clone(draw), draw_context.clone());
                let commands = if inside.source == Source::Composition {
                    let commands = self.retained.canvases.paint(id, rect, &draw, &draw_context);
                    self.record_painted_canvas(id, index, !commands.is_empty());
                    commands
                } else {
                    let mut commands = Vec::new();
                    draw(&mut Drawing::new(&mut commands, rect, &draw_context));
                    commands.into()
                };
                if !commands.is_empty() {
                    self.painting
                        .canvas
                        .nest(Painted::Leaf(PaintedLeaf::Canvas { node: id, commands }));
                }
            }
            NodeKind::Image {
                image,
                fit,
                viewport,
                ..
            } => {
                let owner = Some(self.nodes[index].id);
                let (image, fit, viewport) = (image.clone(), *fit, *viewport);
                self.paint_on_pixels(index, rect, transform, |view, rect| {
                    let leaf = match image {
                        NodeImage::Decoded(image) => PaintedLeaf::Image {
                            owner,
                            leaf: ImageLeaf::fitted(image, rect, fit, viewport),
                        },
                        NodeImage::Stream(image) => PaintedLeaf::Stream {
                            owner,
                            leaf: StreamLeaf::fitted(image, rect, fit, viewport),
                        },
                    };
                    view.painting.canvas.nest(Painted::Leaf(leaf));
                });
            }
            NodeKind::Graft { namespace, .. } => {
                self.paint_graft(index, *namespace, rect, transform, &inside);
            }
            NodeKind::TextInput { .. } => {
                self.paint_text_input(index, bounds, rect, transform, inside.clips, text);
            }
            NodeKind::Container(_) | NodeKind::Spacer(_) => {}
        }
    }

    fn paint_on_pixels(
        &mut self,
        index: usize,
        rect: Rect,
        transform: Transform,
        paint: impl FnOnce(&mut Self, Rect),
    ) {
        let origin = Point::new(rect.x, rect.y);
        let open = self.open_aligned_group(
            GroupId::Pixels(self.nodes[index].id),
            Slot::Value(Affine::translate(origin)),
            Slot::Value(1.0),
            TranslationAlignment::Pixel,
            transform,
        );
        paint(self, Rect::new(Dp::ZERO, Dp::ZERO, rect.width, rect.height));
        self.close_group(open);
    }

    fn paint_text(
        &mut self,
        index: usize,
        rect: Rect,
        transform: Transform,
        inside: &Inherited,
        text_blend: Option<TextBlend>,
        text: &mut impl TextMeasurer,
    ) {
        let node = &self.nodes[index];
        let NodeKind::Text(value, node_style) = &node.kind else {
            return;
        };
        let id = node.id;
        let blended = text_blend.map(|blend| blend.applied_to(node_style));
        let style = blended.as_ref().unwrap_or(node_style);
        let focus = self.field_focus(id);
        if self.text_selectable(index) {
            if node.enabled {
                let content = transform.rect(rect);
                self.routing.painted_hits.push(PaintedHit::Input(Hit {
                    input: Some(TextTarget::new(index, content)),
                    ..Hit::new(node, node.focusable, self.hit_area(content, inside.clips))
                }));
            }
            let (caret_width, device_pixel) = (self.caret_width(), self.device_pixel());
            (self.editing)
                .field_painter(self.painting.canvas.commands(), caret_width, device_pixel)
                .selectable_text(node, style, rect, transform.scale, focus, text);
        } else if self.accessibility.text_geometry {
            let geometry = text.geometry(value, style, rect.width);
            let _geometry_of_the_previous_frame = self.editing.positions.insert(
                id,
                FieldGeometry {
                    value: value.clone(),
                    geometry,
                    scroll: Point::default(),
                    scale: transform.scale,
                    caret: None,
                },
            );
        }
        let style = TextStyle {
            color: inside.content_colors.applied_to(style.color),
            colored_ranges: (style.colored_ranges.iter())
                .map(|colored| ColoredRange {
                    color: inside.content_colors.applied_to(colored.color),
                    ..colored.clone()
                })
                .collect(),
            ..style.clone()
        };
        self.painting.canvas.push(DrawCommand::Text {
            text: value.clone(),
            rect,
            style: style.into(),
        });
    }

    fn paint_text_input(
        &mut self,
        index: usize,
        bounds: Rect,
        rect: Rect,
        transform: Transform,
        clips: &[HitClip],
        text: &mut impl TextMeasurer,
    ) {
        let node = &self.nodes[index];
        let id = node.id;
        let focus = self.field_focus(id);
        let text_move = if self.protected_index(index)
            || self.accessibility_semantics(index).state.form.read_only
        {
            TextMove::Forbidden
        } else {
            TextMove::Allowed
        };
        if node.enabled {
            let area = self.hit_area(transform.rect(bounds), clips);
            self.routing.painted_hits.push(PaintedHit::Input(Hit {
                input: Some(TextTarget::new(index, transform.rect(rect))),
                ..Hit::new(node, node.focusable, area)
            }));
        }
        let (caret_width, device_pixel) = (self.caret_width(), self.device_pixel());
        (self.editing)
            .field_painter(self.painting.canvas.commands(), caret_width, device_pixel)
            .paint(node, rect, transform.scale, focus, text_move, text);
    }

    fn field_focus(&self, id: NodeId) -> FieldFocus {
        if self.is_focused(id) {
            FieldFocus::Focused
        } else {
            FieldFocus::Unfocused
        }
    }
}

fn rect_keeping_lines(
    rect: Rect,
    value: &str,
    laid_out: &TextStyle<Dp>,
    blended: &TextStyle<Dp>,
    text: &mut impl TextMeasurer,
) -> Rect {
    let laid_out_width = text.measure(value, laid_out, Dp::INFINITY).width;
    if laid_out_width <= Dp::ZERO {
        return rect;
    }
    let growth = text.measure(value, blended, Dp::INFINITY).width / laid_out_width;
    let added = (rect.width * growth - rect.width).max(Dp::ZERO);
    let left = added * (blended.alignment).share_of_widening_on_the_left(blended.layout_direction);
    Rect::new(rect.x - left, rect.y, rect.width + added, rect.height)
}
