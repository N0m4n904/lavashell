// SPDX-License-Identifier: GPL-3.0-only
use super::{BridgeError, Recording};
use lavashell_core::prelude::{Brush, Dp, Point};
use lavashell_core::scene::PathSegments;
use lavashell_draw::{FillRule, LeafDraft, PositiveScalar, Stroke, StrokeCap, StrokeJoin};

pub(super) fn record(
    recording: &Recording<'_>,
    start: Point,
    segments: &PathSegments,
    closed: bool,
    brush: &Brush,
    stroke: Option<Dp>,
    leaf: &mut LeafDraft,
) -> Result<(), BridgeError> {
    let path = recording.paths().path_data(start, segments, closed)?;
    let Some(paint) = recording.paint(brush)? else {
        return Ok(());
    };
    match stroke {
        None => leaf.fill_path(path, FillRule::NonZero, paint),
        Some(width) if width == Dp::ZERO => {}
        Some(width) => leaf.stroke_path(
            path,
            Stroke {
                width: PositiveScalar::new(width.get())?,
                join: StrokeJoin::Round,
                cap: StrokeCap::Round,
            },
            paint,
        ),
    }
    Ok(())
}
