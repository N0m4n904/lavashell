// SPDX-License-Identifier: GPL-3.0-only
use super::non_empty_rect;
use crate::packing::axis_rrect::AxisRrectGeometry;
use lavashell_draw::{DrawError, PixelRect};
use lavashell_enum_values::enum_with_values;

#[derive(Clone, Copy)]
enum CornerEdge {
    Low,
    High,
}

enum_with_values! {
    #[derive(Clone, Copy, PartialEq, Eq)]
    enum Corner {
        TopLeft,
        TopRight,
        BottomRight,
        BottomLeft,
    }

    const ALL;
}

impl Corner {
    const fn x_side(self) -> CornerEdge {
        match self {
            Self::TopLeft | Self::BottomLeft => CornerEdge::Low,
            Self::TopRight | Self::BottomRight => CornerEdge::High,
        }
    }

    const fn y_side(self) -> CornerEdge {
        match self {
            Self::TopLeft | Self::TopRight => CornerEdge::Low,
            Self::BottomRight | Self::BottomLeft => CornerEdge::High,
        }
    }

    const fn radii(self, corners: &[[f64; 2]; 4]) -> [f64; 2] {
        match self {
            Self::TopLeft => corners[0],
            Self::TopRight => corners[1],
            Self::BottomRight => corners[2],
            Self::BottomLeft => corners[3],
        }
    }

    fn center(self, bounds: [f64; 4], radii: [f64; 2]) -> [f64; 2] {
        let cx = match self.x_side() {
            CornerEdge::Low => bounds[0] + radii[0],
            CornerEdge::High => bounds[2] - radii[0],
        };
        let cy = match self.y_side() {
            CornerEdge::Low => bounds[1] + radii[1],
            CornerEdge::High => bounds[3] - radii[1],
        };
        [cx, cy]
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum TrimOutcome {
    Kept,
    Outside,
}

pub(in crate::packing::axis_rrect) fn is_strictly_outside(
    narrowed: &AxisRrectGeometry,
    rect: PixelRect,
) -> bool {
    let [bx0, by0, bx1, by1] = narrowed.bounds;
    let cx0 = rect.min_x().max(bx0);
    let cy0 = rect.min_y().max(by0);
    let cx1 = rect.max_x().min(bx1);
    let cy1 = rect.max_y().min(by1);
    if cx0 >= cx1 || cy0 >= cy1 {
        return true;
    }
    Corner::ALL.into_iter().any(|corner| {
        let [rx, ry] = corner.radii(&narrowed.corners);
        if rx <= 0.0 || ry <= 0.0 {
            return false;
        }
        let [cx, cy] = corner.center(narrowed.bounds, [rx, ry]);
        let (in_x, dx) = match corner.x_side() {
            CornerEdge::Low => (cx1 <= cx, cx - cx1),
            CornerEdge::High => (cx0 >= cx, cx0 - cx),
        };
        let (in_y, dy) = match corner.y_side() {
            CornerEdge::Low => (cy1 <= cy, cy - cy1),
            CornerEdge::High => (cy0 >= cy, cy0 - cy),
        };
        if !in_x || !in_y {
            return false;
        }
        let u = dx / rx;
        let v = dy / ry;
        u * u + v * v >= 1.0
    })
}

pub(in crate::packing::axis_rrect) fn is_outside_both(
    geometry: &AxisRrectGeometry,
    narrowed: &AxisRrectGeometry,
    rect: PixelRect,
) -> bool {
    is_strictly_outside(geometry, rect) && is_strictly_outside(narrowed, rect)
}

fn arc_span(delta: f64, delta_radius: f64, span_radius: f64) -> Option<f64> {
    if delta >= delta_radius {
        return None;
    }
    let ratio = (delta / delta_radius).max(0.0);
    Some(span_radius * ((1.0 - ratio) * (1.0 + ratio)).max(0.0).sqrt())
}

fn trim_edge(
    narrowed: &AxisRrectGeometry,
    edge: CornerEdge,
    candidate: f64,
    bounds: [f64; 2],
    strip: impl Fn(f64) -> Result<Option<PixelRect>, DrawError>,
) -> Result<f64, DrawError> {
    let [lo, hi] = bounds;
    let (cut, stepped, current) = match edge {
        CornerEdge::Low => {
            let cut = candidate.floor().clamp(lo, hi);
            (cut, (cut - 1.0).clamp(lo, hi), lo)
        }
        CornerEdge::High => {
            let cut = candidate.ceil().clamp(lo, hi);
            (cut, (cut + 1.0).clamp(lo, hi), hi)
        }
    };
    for value in [cut, stepped] {
        let shrinks = match edge {
            CornerEdge::Low => value > current,
            CornerEdge::High => value < current,
        };
        if shrinks && strip(value)?.is_some_and(|rect| is_strictly_outside(narrowed, rect)) {
            return Ok(value);
        }
    }
    Ok(current)
}

fn trim_corner(
    narrowed: &AxisRrectGeometry,
    edges: &mut [f64; 4],
    corner: Corner,
) -> Result<TrimOutcome, DrawError> {
    let [rx, ry] = corner.radii(&narrowed.corners);
    if rx <= 0.0 || ry <= 0.0 {
        return Ok(TrimOutcome::Kept);
    }
    let [cx, cy] = corner.center(narrowed.bounds, [rx, ry]);
    let x_side = corner.x_side();
    let y_side = corner.y_side();
    let (within_vertical_band, dy) = match y_side {
        CornerEdge::Low => (edges[3] <= cy, cy - edges[3]),
        CornerEdge::High => (edges[1] >= cy, edges[1] - cy),
    };
    let reaches_horizontal_arc = match x_side {
        CornerEdge::Low => edges[0] < cx,
        CornerEdge::High => edges[2] > cx,
    };
    if within_vertical_band && reaches_horizontal_arc {
        let Some(dx) = arc_span(dy, ry, rx) else {
            return Ok(TrimOutcome::Outside);
        };
        let [x0, y0, x1, y1] = *edges;
        match x_side {
            CornerEdge::Low => {
                edges[0] = trim_edge(narrowed, x_side, cx - dx, [x0, x1], |cut| {
                    non_empty_rect([x0, y0, cut, y1])
                })?;
            }
            CornerEdge::High => {
                edges[2] = trim_edge(narrowed, x_side, cx + dx, [x0, x1], |cut| {
                    non_empty_rect([cut, y0, x1, y1])
                })?;
            }
        }
        if edges[0] >= edges[2] {
            return Ok(TrimOutcome::Outside);
        }
    }
    let (within_horizontal_band, dx) = match x_side {
        CornerEdge::Low => (edges[2] <= cx, cx - edges[2]),
        CornerEdge::High => (edges[0] >= cx, edges[0] - cx),
    };
    let reaches_vertical_arc = match y_side {
        CornerEdge::Low => edges[1] < cy,
        CornerEdge::High => edges[3] > cy,
    };
    if within_horizontal_band && reaches_vertical_arc {
        let Some(dy) = arc_span(dx, rx, ry) else {
            return Ok(TrimOutcome::Outside);
        };
        let [x0, y0, x1, y1] = *edges;
        match y_side {
            CornerEdge::Low => {
                edges[1] = trim_edge(narrowed, y_side, cy - dy, [y0, y1], |cut| {
                    non_empty_rect([x0, y0, x1, cut])
                })?;
            }
            CornerEdge::High => {
                edges[3] = trim_edge(narrowed, y_side, cy + dy, [y0, y1], |cut| {
                    non_empty_rect([x0, cut, x1, y1])
                })?;
            }
        }
        if edges[1] >= edges[3] {
            return Ok(TrimOutcome::Outside);
        }
    }
    Ok(TrimOutcome::Kept)
}

pub(in crate::packing::axis_rrect) fn trim_outside(
    narrowed: &AxisRrectGeometry,
    rect: PixelRect,
) -> Result<Option<PixelRect>, DrawError> {
    let [bx0, by0, bx1, by1] = narrowed.bounds;
    let mut edges = [
        rect.min_x().max(bx0.floor()),
        rect.min_y().max(by0.floor()),
        rect.max_x().min(bx1.ceil()),
        rect.max_y().min(by1.ceil()),
    ];
    if edges[0] >= edges[2] || edges[1] >= edges[3] {
        return Ok(None);
    }
    for corner in Corner::ALL {
        if trim_corner(narrowed, &mut edges, corner)? == TrimOutcome::Outside {
            return Ok(None);
        }
    }
    let trimmed = PixelRect::from_edges(edges[0], edges[1], edges[2], edges[3])?;
    Ok((!is_strictly_outside(narrowed, trimmed)).then_some(trimmed))
}
