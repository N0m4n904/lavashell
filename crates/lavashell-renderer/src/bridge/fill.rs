// SPDX-License-Identifier: GPL-3.0-only
use super::field::union_field;
use super::silhouette::Silhouette;
use super::{BridgeError, Recording, rounded_rect};
use lavashell_core::prelude::Brush;
use lavashell_core::shape::Shape;
use lavashell_draw::{FieldArea, LeafDraft};

pub(super) fn record(
    recording: &Recording<'_>,
    shape: &Shape,
    brush: &Brush,
    leaf: &mut LeafDraft,
) -> Result<(), BridgeError> {
    let Some(paint) = recording.paint(brush)? else {
        return Ok(());
    };
    match shape {
        Shape::Rounded(shape) => leaf.fill_rounded_rect(rounded_rect(*shape)?, paint),
        Shape::Hollow(shape) => leaf.fill_band(
            rounded_rect(shape.outer())?,
            rounded_rect(shape.hole())?,
            paint,
        ),
        Shape::Union(union) => {
            if let Some(field) = union_field(union)? {
                leaf.fill_field(field, FieldArea::INSIDE, paint);
            }
        }
        Shape::Contour(_) => Silhouette::of(shape, recording)?.fill(paint, leaf),
    }
    Ok(())
}
