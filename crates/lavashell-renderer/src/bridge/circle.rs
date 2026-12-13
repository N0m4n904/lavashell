// SPDX-License-Identifier: GPL-3.0-only
use super::{BridgeError, Recording, pixel_rect};
use lavashell_core::prelude::{Brush, Dp, Point, Rect};
use lavashell_draw::{CornerRadii, LeafDraft, RoundedRect};

pub(super) fn record(
    recording: &Recording<'_>,
    center: Point,
    radius: Dp,
    brush: &Brush,
    leaf: &mut LeafDraft,
) -> Result<(), BridgeError> {
    let Some(paint) = recording.paint(brush)? else {
        return Ok(());
    };
    let diameter = radius * 2.0;
    let square = Rect::new(center.x - radius, center.y - radius, diameter, diameter);
    leaf.fill_rounded_rect(
        RoundedRect::new(pixel_rect(square)?, CornerRadii::uniform(radius.get())?),
        paint,
    );
    Ok(())
}
