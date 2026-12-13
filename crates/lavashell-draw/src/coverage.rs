// SPDX-License-Identifier: GPL-3.0-only
use crate::path::{FillRule, FlatSegment};

mod edge;
mod outline;

pub use edge::{BranchSide, EdgeLine, EllipseBranch, OutlineEdge};
pub use outline::{ConvexOutline, OutlinePiece};

pub(crate) fn inside_spans(segments: &[FlatSegment], rule: FillRule, y: f64) -> Vec<(f64, f64)> {
    let mut crossings: Vec<(f64, i32)> = (segments.iter())
        .filter_map(|segment| {
            let (low, high) = segment.y_range();
            (low <= y && y < high)
                .then(|| (OutlineEdge::of_segment(*segment).x_at(y), segment.winding()))
        })
        .collect();
    crossings.sort_by(|a, b| a.0.total_cmp(&b.0));
    let mut winding = 0;
    crossings
        .windows(2)
        .filter_map(|pair| {
            winding += pair[0].1;
            rule.is_inside(winding).then_some((pair[0].0, pair[1].0))
        })
        .collect()
}
