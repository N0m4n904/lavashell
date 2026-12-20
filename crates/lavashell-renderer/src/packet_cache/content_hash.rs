// SPDX-License-Identifier: GPL-3.0-only
use crate::bridge::{canonical_bits, hash_point};
use lavashell_core::geometry::Rect;
use lavashell_core::prelude::Brush;
use lavashell_core::scene::{Affine, DrawCommand};
use lavashell_draw::FastHashBuilder;
use std::hash::{BuildHasher, Hash, Hasher};

pub(super) fn hash_commands(builder: FastHashBuilder, commands: &[DrawCommand]) -> u64 {
    let mut state = builder.build_hasher();
    commands.len().hash(&mut state);
    for command in commands {
        std::mem::discriminant(command).hash(&mut state);
        match command {
            DrawCommand::Save | DrawCommand::Restore => {}
            DrawCommand::Clip { rect, .. } | DrawCommand::PrivateText { rect, .. } => {
                hash_rect(*rect, &mut state);
            }
            DrawCommand::Opacity(alpha) => canonical_bits(*alpha).hash(&mut state),
            DrawCommand::OpacityLayer { alpha, bounds } => {
                canonical_bits(*alpha).hash(&mut state);
                hash_rect(*bounds, &mut state);
            }
            DrawCommand::Transform(affine) => hash_affine(*affine, &mut state),
            DrawCommand::EffectLayer {
                bounds,
                blend,
                blur,
                ..
            } => {
                hash_rect(*bounds, &mut state);
                std::mem::discriminant(blend).hash(&mut state);
                canonical_bits(blur.get().get()).hash(&mut state);
            }
            DrawCommand::Backdrop { shape, .. } => hash_rect(shape.bounds(), &mut state),
            DrawCommand::Shadow { shape, shadow } => {
                hash_rect(shape.bounds(), &mut state);
                shadow.color.hash_components(&mut state);
                shadow.inset.hash(&mut state);
            }
            DrawCommand::Stroke { shape, stroke } => {
                hash_rect(shape.bounds(), &mut state);
                canonical_bits(stroke.width.get().get()).hash(&mut state);
                hash_brush_tag(&stroke.brush, &mut state);
            }
            DrawCommand::Fill { shape, brush } => {
                hash_rect(shape.bounds(), &mut state);
                hash_brush_tag(brush, &mut state);
            }
            DrawCommand::ShaderFill { shape, fill } => {
                hash_rect(shape.rect, &mut state);
                fill.id.hash(&mut state);
            }
            DrawCommand::Circle {
                center,
                radius,
                brush,
            } => {
                hash_point(*center, &mut state);
                canonical_bits(radius.get()).hash(&mut state);
                hash_brush_tag(brush, &mut state);
            }
            DrawCommand::Path {
                start,
                segments,
                closed,
                brush,
                ..
            } => {
                hash_point(*start, &mut state);
                segments.len().hash(&mut state);
                closed.hash(&mut state);
                hash_brush_tag(brush, &mut state);
            }
            DrawCommand::Text { text, rect, style } => {
                text.hash(&mut state);
                hash_rect(*rect, &mut state);
                style.color.hash_components(&mut state);
                for colored in &style.colored_ranges {
                    colored.range.hash(&mut state);
                    colored.color.hash_components(&mut state);
                }
            }
        }
    }
    state.finish()
}

fn hash_rect<H: Hasher>(rect: Rect, state: &mut H) {
    canonical_bits(rect.x.get()).hash(state);
    canonical_bits(rect.y.get()).hash(state);
    canonical_bits(rect.width.get()).hash(state);
    canonical_bits(rect.height.get()).hash(state);
}

fn hash_affine<H: Hasher>(affine: Affine, state: &mut H) {
    canonical_bits(affine.xx).hash(state);
    canonical_bits(affine.xy).hash(state);
    canonical_bits(affine.yx).hash(state);
    canonical_bits(affine.yy).hash(state);
    hash_point(affine.translation, state);
}

fn hash_brush_tag<H: Hasher>(brush: &Brush, state: &mut H) {
    std::mem::discriminant(brush).hash(state);
    match brush {
        Brush::Solid(color) => color.hash_components(state),
        Brush::Gradient(gradient) => {
            std::mem::discriminant(&gradient.kind).hash(state);
            gradient.stops.len().hash(state);
        }
    }
}
