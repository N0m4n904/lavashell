// SPDX-License-Identifier: GPL-3.0-only
use super::SIMILARITY_TOLERANCE;
use crate::packing::axis_rrect::geometry::AxisRrectGeometry;

#[derive(Clone, Copy)]
enum HorizontalSide {
    Left,
    Right,
}

#[derive(Clone, Copy)]
enum VerticalSide {
    Top,
    Bottom,
}

#[derive(Clone, Copy)]
struct CornerSpec {
    radii: [f64; 2],
    center: [f64; 2],
    horizontal: HorizontalSide,
    vertical: VerticalSide,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum EdgeClip {
    Clear,
    Cut,
}

impl EdgeClip {
    const fn union(self, other: Self) -> Self {
        match (self, other) {
            (Self::Cut, _) | (_, Self::Cut) => Self::Cut,
            (Self::Clear, Self::Clear) => Self::Clear,
        }
    }

    const fn bound(self, edge: f32, open: f32) -> f32 {
        match self {
            Self::Cut => edge,
            Self::Clear => open,
        }
    }
}

#[derive(Clone, Copy)]
pub(super) struct CutEdges {
    left: EdgeClip,
    top: EdgeClip,
    right: EdgeClip,
    bottom: EdgeClip,
}

impl CutEdges {
    pub(super) const fn any(self) -> bool {
        matches!(
            (self.left, self.top, self.right, self.bottom),
            (EdgeClip::Cut, ..)
                | (_, EdgeClip::Cut, ..)
                | (_, _, EdgeClip::Cut, _)
                | (.., EdgeClip::Cut)
        )
    }

    pub(super) const fn union(self, other: Self) -> Self {
        Self {
            left: self.left.union(other.left),
            top: self.top.union(other.top),
            right: self.right.union(other.right),
            bottom: self.bottom.union(other.bottom),
        }
    }

    pub(super) const fn effective_bounds(self, bounds: [f32; 4]) -> [f32; 4] {
        [
            self.left.bound(bounds[0], f32::MIN),
            self.top.bound(bounds[1], f32::MIN),
            self.right.bound(bounds[2], f32::MAX),
            self.bottom.bound(bounds[3], f32::MAX),
        ]
    }
}

#[derive(Clone, Copy)]
pub(super) struct DiskClearance {
    pub(super) inscribed_radius: f64,
    pub(super) cut_edges: CutEdges,
}

fn corner_spandrel_distance(corner: CornerSpec, gx: f64, gy: f64) -> f64 {
    let [rx, ry] = corner.radii;
    let [cx, cy] = corner.center;
    let ug = match corner.horizontal {
        HorizontalSide::Left => cx - gx,
        HorizontalSide::Right => gx - cx,
    };
    let vg = match corner.vertical {
        VerticalSide::Top => cy - gy,
        VerticalSide::Bottom => gy - cy,
    };
    if (rx - ry).abs() <= SIMILARITY_TOLERANCE * rx.max(ry) {
        let r = rx.min(ry);
        match (ug >= 0.0, vg >= 0.0) {
            (true, true) => (r - ug.hypot(vg)).max(0.0),
            (false, true) => ug.hypot(r - vg),
            (true, false) => (r - ug).hypot(vg),
            (false, false) => (r - ug).hypot(vg).min(ug.hypot(r - vg)),
        }
    } else if ug >= 0.0 && vg >= 0.0 {
        let u = ug / rx;
        let v = vg / ry;
        (rx.min(ry) * (1.0 - (u * u + v * v).sqrt())).max(0.0)
    } else {
        (-ug).max(0.0).hypot((-vg).max(0.0))
    }
}

pub(super) fn shape_disk_clearance(
    shape: &AxisRrectGeometry,
    gx: f64,
    gy: f64,
    r_grad: f64,
    tol: f64,
) -> Option<DiskClearance> {
    let [bx0, by0, bx1, by1] = shape.bounds;
    let [top_left, top_right, bottom_right, bottom_left] = shape.corners;
    let corners = [
        CornerSpec {
            radii: top_left,
            center: [bx0 + top_left[0], by0 + top_left[1]],
            horizontal: HorizontalSide::Left,
            vertical: VerticalSide::Top,
        },
        CornerSpec {
            radii: top_right,
            center: [bx1 - top_right[0], by0 + top_right[1]],
            horizontal: HorizontalSide::Right,
            vertical: VerticalSide::Top,
        },
        CornerSpec {
            radii: bottom_right,
            center: [bx1 - bottom_right[0], by1 - bottom_right[1]],
            horizontal: HorizontalSide::Right,
            vertical: VerticalSide::Bottom,
        },
        CornerSpec {
            radii: bottom_left,
            center: [bx0 + bottom_left[0], by1 - bottom_left[1]],
            horizontal: HorizontalSide::Left,
            vertical: VerticalSide::Bottom,
        },
    ];
    let min_allowed = r_grad - tol;
    let mut inscribed_radius = f64::INFINITY;
    for corner in corners {
        if corner.radii[0] <= 0.0 || corner.radii[1] <= 0.0 {
            continue;
        }
        let distance = corner_spandrel_distance(corner, gx, gy);
        if distance < min_allowed {
            return None;
        }
        inscribed_radius = inscribed_radius.min(distance);
    }
    let mut check_edge = |distance: f64| -> EdgeClip {
        if distance < min_allowed {
            EdgeClip::Cut
        } else {
            inscribed_radius = inscribed_radius.min(distance);
            EdgeClip::Clear
        }
    };
    let cut_edges = CutEdges {
        left: check_edge(gx - bx0),
        top: check_edge(gy - by0),
        right: check_edge(bx1 - gx),
        bottom: check_edge(by1 - gy),
    };
    (inscribed_radius.is_finite() && inscribed_radius > 0.0).then_some(DiskClearance {
        inscribed_radius,
        cut_edges,
    })
}
