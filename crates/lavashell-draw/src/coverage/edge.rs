// SPDX-License-Identifier: GPL-3.0-only
use crate::path::FlatSegment;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BranchSide {
    Left,
    Right,
}

impl BranchSide {
    #[must_use]
    pub const fn sign(self) -> f64 {
        match self {
            Self::Left => -1.0,
            Self::Right => 1.0,
        }
    }
}

#[derive(Clone, Copy, Debug)]
pub struct EllipseBranch {
    pub(super) center_x: f64,
    pub(super) center_y: f64,
    pub(super) slope: f64,
    pub(super) width: f64,
    pub(super) reach: f64,
    pub(super) side: BranchSide,
}

impl EllipseBranch {
    #[must_use]
    pub const fn center(self) -> (f64, f64) {
        (self.center_x, self.center_y)
    }

    #[must_use]
    pub const fn slope(self) -> f64 {
        self.slope
    }

    #[must_use]
    pub const fn width(self) -> f64 {
        self.width
    }

    #[must_use]
    pub const fn reach(self) -> f64 {
        self.reach
    }

    #[must_use]
    pub const fn side(self) -> BranchSide {
        self.side
    }

    fn offset_at(self, y: f64) -> f64 {
        (y - self.center_y).clamp(-self.reach, self.reach)
    }

    fn half_chord(self, offset: f64) -> f64 {
        libm::sqrt((self.reach - offset) * (self.reach + offset))
    }
}

#[derive(Clone, Copy, Debug)]
pub struct EdgeLine {
    x: f64,
    y: f64,
    dx_dy: f64,
}

impl EdgeLine {
    #[must_use]
    pub const fn point(self) -> (f64, f64) {
        (self.x, self.y)
    }

    #[must_use]
    pub const fn dx_dy(self) -> f64 {
        self.dx_dy
    }
}

#[derive(Clone, Copy, Debug)]
pub enum OutlineEdge {
    Line(EdgeLine),
    Ellipse(EllipseBranch),
}

impl OutlineEdge {
    pub(super) fn through(start: (f64, f64), end: (f64, f64)) -> Self {
        Self::Line(EdgeLine {
            x: start.0,
            y: start.1,
            dx_dy: (end.0 - start.0) / (end.1 - start.1),
        })
    }

    pub(super) fn of_segment(segment: FlatSegment) -> Self {
        let ([x0, y0], [x1, y1]) = (segment.start(), segment.end());
        Self::through((x0, y0), (x1, y1))
    }

    pub(super) fn x_at(self, at: f64) -> f64 {
        match self {
            Self::Line(EdgeLine { x, y, dx_dy }) => x + (at - y) * dx_dy,
            Self::Ellipse(branch) => {
                let offset = branch.offset_at(at);
                branch.center_x
                    + branch.slope * offset
                    + branch.side.sign() * branch.width * branch.half_chord(offset)
            }
        }
    }
}
