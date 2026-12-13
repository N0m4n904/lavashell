// SPDX-License-Identifier: GPL-3.0-only
use super::polynomial::{MAX_DEGREE, Polynomial, Roots};
use lavashell_draw::{BranchSide, FlatSegment, OutlineEdge};

const SPLITS_OF_A_PIXEL_COLUMN: usize = 2 + 2 * MAX_DEGREE;

#[derive(Clone, Copy, Debug)]
pub(super) struct AnalyticLine {
    x: f64,
    y: f64,
    dx_dy: f64,
}

#[derive(Clone, Copy, Debug)]
pub(super) struct AnalyticEllipse {
    center_x: f64,
    center_y: f64,
    slope: f64,
    width: f64,
    reach: f64,
    side: BranchSide,
}

impl AnalyticEllipse {
    fn offset_at(self, y: f64) -> f64 {
        (y - self.center_y).clamp(-self.reach, self.reach)
    }

    fn half_chord(self, offset: f64) -> f64 {
        libm::sqrt((self.reach - offset) * (self.reach + offset))
    }
}

#[derive(Clone, Copy, Debug)]
pub(super) enum AnalyticEdge {
    Line(AnalyticLine),
    Ellipse(AnalyticEllipse),
}

impl AnalyticEdge {
    pub(super) const fn of_outline(edge: OutlineEdge) -> Self {
        match edge {
            OutlineEdge::Line(line) => {
                let (x, y) = line.point();
                Self::Line(AnalyticLine {
                    x,
                    y,
                    dx_dy: line.dx_dy(),
                })
            }
            OutlineEdge::Ellipse(branch) => {
                let (center_x, center_y) = branch.center();
                Self::Ellipse(AnalyticEllipse {
                    center_x,
                    center_y,
                    slope: branch.slope(),
                    width: branch.width(),
                    reach: branch.reach(),
                    side: branch.side(),
                })
            }
        }
    }

    const fn vertical(x: f64) -> Self {
        Self::Line(AnalyticLine {
            x,
            y: 0.0,
            dx_dy: 0.0,
        })
    }

    pub(super) fn of_segment(segment: FlatSegment) -> Self {
        let ([x0, y0], [x1, y1]) = (segment.start(), segment.end());
        Self::Line(AnalyticLine {
            x: x0,
            y: y0,
            dx_dy: (x1 - x0) / (y1 - y0),
        })
    }

    pub(super) fn translated(self, [x, y]: [f64; 2]) -> Self {
        match self {
            Self::Line(line) => Self::Line(AnalyticLine {
                x: line.x + x,
                y: line.y + y,
                ..line
            }),
            Self::Ellipse(branch) => Self::Ellipse(AnalyticEllipse {
                center_x: branch.center_x + x,
                center_y: branch.center_y + y,
                ..branch
            }),
        }
    }

    pub(super) fn x_at(self, at: f64) -> f64 {
        match self {
            Self::Line(AnalyticLine { x, y, dx_dy }) => x + (at - y) * dx_dy,
            Self::Ellipse(branch) => {
                let offset = branch.offset_at(at);
                branch.center_x
                    + branch.slope * offset
                    + branch.side.sign() * branch.width * branch.half_chord(offset)
            }
        }
    }

    fn integral(self, from: f64, to: f64) -> f64 {
        match self {
            Self::Line(_) => (to - from) * self.x_at(f64::midpoint(from, to)),
            Self::Ellipse(branch) => {
                let (start, end) = (from - branch.center_y, to - branch.center_y);
                branch.center_x * (to - from)
                    + branch.slope * (end * end - start * start) / 2.0
                    + branch.side.sign()
                        * branch.width
                        * circle_column_integral(branch.reach, start, end)
            }
        }
    }

    fn as_curve(self, origin: f64) -> (Polynomial, Option<Polynomial>) {
        match self {
            Self::Line(AnalyticLine { x, y, dx_dy }) => {
                (Polynomial::linear(x + (origin - y) * dx_dy, dx_dy), None)
            }
            Self::Ellipse(branch) => {
                let offset = Polynomial::linear(origin - branch.center_y, 1.0);
                let middle = Polynomial::constant(branch.center_x) + offset * branch.slope;
                let radicand = (Polynomial::constant(branch.reach * branch.reach)
                    - offset * offset)
                    * (branch.width * branch.width);
                (middle, Some(radicand))
            }
        }
    }

    pub(super) fn crossings(self, other: Self, from: f64, to: f64) -> Roots {
        let (first_middle, first_radicand) = self.as_curve(from);
        let (second_middle, second_radicand) = other.as_curve(from);
        let gap = first_middle - second_middle;
        let polynomial = match (first_radicand, second_radicand) {
            (None, None) => gap,
            (Some(radicand), None) | (None, Some(radicand)) => gap * gap - radicand,
            (Some(first), Some(second)) => {
                let squared = second - first - gap * gap;
                gap * gap * first * 4.0 - squared * squared
            }
        };
        polynomial.roots_between(0.0, to - from).shifted(from)
    }

    pub(super) fn x_range(self, from: f64, to: f64) -> (f64, f64) {
        let turn = match self {
            Self::Line(_) => None,
            Self::Ellipse(branch) => {
                let (slope, width, reach) = (branch.slope, branch.width, branch.reach);
                let offset = branch.side.sign() * slope * reach / libm::hypot(slope, width);
                Some((branch.center_y + offset).clamp(from, to))
            }
        };
        [Some(from), Some(to), turn]
            .into_iter()
            .flatten()
            .map(|y| self.x_at(y))
            .fold((f64::INFINITY, f64::NEG_INFINITY), |(low, high), x| {
                (low.min(x), high.max(x))
            })
    }

    pub(super) fn area_left_of_within(self, from: f64, to: f64, (left, right): (f64, f64)) -> f64 {
        let mut splits = [to; SPLITS_OF_A_PIXEL_COLUMN];
        let crossings = [left, right]
            .into_iter()
            .flat_map(|column| self.crossings(Self::vertical(column), from, to).into_iter());
        let mut count = 1;
        splits[0] = from;
        for (split, crossing) in splits[1..].iter_mut().zip(crossings) {
            *split = crossing;
            count += 1;
        }
        let splits = &mut splits[..=count];
        splits.sort_by(f64::total_cmp);
        splits
            .windows(2)
            .map(|window| {
                let (top, bottom) = (window[0], window[1]);
                let x = self.x_at(f64::midpoint(top, bottom));
                if x <= left {
                    0.0
                } else if x >= right {
                    (right - left) * (bottom - top)
                } else {
                    self.integral(top, bottom) - left * (bottom - top)
                }
            })
            .sum()
    }
}

fn circle_column_integral(radius: f64, from: f64, to: f64) -> f64 {
    let (u, v) = (from.clamp(-radius, radius), to.clamp(-radius, radius));
    let chord = |offset: f64| libm::sqrt((radius - offset) * (radius + offset));
    let (su, sv) = (chord(u), chord(v));
    let squared = radius * radius;
    let angle = libm::asin(((v * su - u * sv) / squared).clamp(-1.0, 1.0));
    f64::midpoint(v * sv - u * su, squared * angle)
}
