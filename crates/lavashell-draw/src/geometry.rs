// SPDX-License-Identifier: GPL-3.0-only
use crate::DrawError;
use crate::glyph::SubpixelOrigin;
use crate::scalar::{
    NonNegativeScalar, ScalarError, require_finite, whole_number_at_or_below, widen_u32_to_usize,
};
use std::fmt;
use std::ops::Range;

pub const LARGEST_FRAMEBUFFER_PX: u32 = 16_384;
const SUBPIXEL_PRECISION_BITS: u32 = SubpixelOrigin::ALL.len().ilog2();
pub const LARGEST_PIXEL_COORDINATE: u32 =
    (1_u32 << (f32::MANTISSA_DIGITS - SUBPIXEL_PRECISION_BITS)) - LARGEST_FRAMEBUFFER_PX;

pub fn pixel_at_or_below(value: f64) -> Result<i32, DrawError> {
    let reach = LARGEST_PIXEL_COORDINATE;
    let shifted = whole_number_at_or_below(value.floor() + f64::from(reach), 2 * reach)
        .ok_or(DrawError::GeometryOverflow)?;
    i32::try_from(i64::from(shifted) - i64::from(reach))
        .map_err(|_beyond_the_coordinate_range| DrawError::GeometryOverflow)
}

pub(crate) fn pixel_at_or_above(value: f64) -> Result<i32, DrawError> {
    pixel_at_or_below(-value).map(|below| -below)
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct VectorPoint {
    x: f64,
    y: f64,
}

impl VectorPoint {
    pub fn new(x: f64, y: f64) -> Result<Self, ScalarError> {
        require_finite([x, y])?;
        Ok(Self { x, y })
    }

    #[must_use]
    pub const fn x(self) -> f64 {
        self.x
    }

    #[must_use]
    pub const fn y(self) -> f64 {
        self.y
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct PixelExtent {
    width: u32,
    height: u32,
}

impl PixelExtent {
    pub fn new(width: u32, height: u32) -> Result<Self, DrawError> {
        if width == 0 || height == 0 {
            return Err(DrawError::EmptyExtent { width, height });
        }
        if width > LARGEST_FRAMEBUFFER_PX || height > LARGEST_FRAMEBUFFER_PX {
            return Err(DrawError::ExtentTooLarge {
                width,
                height,
                largest: LARGEST_FRAMEBUFFER_PX,
            });
        }
        Ok(Self { width, height })
    }

    pub const LARGEST: Self = Self {
        width: LARGEST_FRAMEBUFFER_PX,
        height: LARGEST_FRAMEBUFFER_PX,
    };

    #[must_use]
    pub const fn width(self) -> u32 {
        self.width
    }

    #[must_use]
    pub const fn pixel_range(self) -> PixelRange {
        PixelRange {
            columns: 0..self.width,
            rows: 0..self.height,
        }
    }

    pub fn require_target(self, target: Self) -> Result<(), DrawError> {
        if self == target {
            Ok(())
        } else {
            Err(DrawError::TargetExtentMismatch { plan: self, target })
        }
    }

    #[must_use]
    pub const fn pixel_index(self, x: u32, y: u32) -> usize {
        widen_u32_to_usize(y) * widen_u32_to_usize(self.width) + widen_u32_to_usize(x)
    }

    #[must_use]
    pub fn row_offsets(self, y: u32) -> Range<usize> {
        self.pixel_index(0, y)..self.pixel_index(self.width, y)
    }

    pub fn pixels(self) -> impl Iterator<Item = (u32, u32)> {
        (0..self.height).flat_map(move |y| (0..self.width).map(move |x| (x, y)))
    }

    #[must_use]
    pub const fn height(self) -> u32 {
        self.height
    }

    #[must_use]
    pub const fn pixel_count(self) -> usize {
        widen_u32_to_usize(self.width) * widen_u32_to_usize(self.height)
    }
}

impl fmt::Display for PixelExtent {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(formatter, "{}x{}", self.width, self.height)
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct PixelRange {
    pub columns: Range<u32>,
    pub rows: Range<u32>,
}

impl PixelRange {
    #[must_use]
    pub fn column_offsets(&self) -> Range<usize> {
        widen_u32_to_usize(self.columns.start)..widen_u32_to_usize(self.columns.end)
    }

    #[must_use]
    pub fn pixel_count(&self) -> usize {
        let count = |range: &std::ops::Range<u32>| range.len();
        count(&self.columns) * count(&self.rows)
    }

    pub fn pixels(&self) -> impl Iterator<Item = (u32, u32)> + '_ {
        (self.rows.clone()).flat_map(|y| self.columns.clone().map(move |x| (x, y)))
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PixelRect {
    min_x: f64,
    min_y: f64,
    max_x: f64,
    max_y: f64,
}

impl PixelRect {
    pub fn from_edges(min_x: f64, min_y: f64, max_x: f64, max_y: f64) -> Result<Self, DrawError> {
        require_finite([min_x, min_y, max_x, max_y])?;
        if max_x < min_x || max_y < min_y {
            return Err(DrawError::InvertedRect {
                min_x,
                min_y,
                max_x,
                max_y,
            });
        }
        Ok(Self {
            min_x,
            min_y,
            max_x,
            max_y,
        })
    }

    pub fn from_origin_size(x: f64, y: f64, width: f64, height: f64) -> Result<Self, DrawError> {
        let width = NonNegativeScalar::new(width)?.get();
        let height = NonNegativeScalar::new(height)?.get();
        Self::from_edges(x, y, x + width, y + height)
    }

    fn computed(min_x: f64, min_y: f64, max_x: f64, max_y: f64) -> Result<Self, DrawError> {
        Self::from_edges(min_x, min_y, max_x, max_y)
            .map_err(|_not_finite| DrawError::GeometryOverflow)
    }

    pub(crate) fn bounding(
        points: impl IntoIterator<Item = (f64, f64)>,
    ) -> Result<Self, DrawError> {
        let [min_x, min_y, max_x, max_y] = points.into_iter().fold(
            [
                f64::INFINITY,
                f64::INFINITY,
                f64::NEG_INFINITY,
                f64::NEG_INFINITY,
            ],
            |[min_x, min_y, max_x, max_y], (x, y)| {
                [min_x.min(x), min_y.min(y), max_x.max(x), max_y.max(y)]
            },
        );
        Self::computed(min_x, min_y, max_x, max_y)
    }

    #[must_use]
    pub fn translated(self, [x, y]: [f64; 2]) -> Self {
        Self {
            min_x: self.min_x + x,
            min_y: self.min_y + y,
            max_x: self.max_x + x,
            max_y: self.max_y + y,
        }
    }

    #[must_use]
    pub fn pixel(x: u32, y: u32) -> Self {
        let (min_x, min_y) = (f64::from(x), f64::from(y));
        Self {
            min_x,
            min_y,
            max_x: min_x + 1.0,
            max_y: min_y + 1.0,
        }
    }

    #[must_use]
    pub fn from_extent(extent: PixelExtent) -> Self {
        Self {
            min_x: 0.0,
            min_y: 0.0,
            max_x: f64::from(extent.width()),
            max_y: f64::from(extent.height()),
        }
    }

    #[must_use]
    pub const fn min_x(self) -> f64 {
        self.min_x
    }

    #[must_use]
    pub const fn min_y(self) -> f64 {
        self.min_y
    }

    #[must_use]
    pub const fn max_x(self) -> f64 {
        self.max_x
    }

    #[must_use]
    pub const fn max_y(self) -> f64 {
        self.max_y
    }

    pub(crate) fn edge_bits(self) -> [u64; 4] {
        [self.min_x, self.min_y, self.max_x, self.max_y].map(f64::to_bits)
    }

    #[must_use]
    pub fn width(self) -> f64 {
        self.max_x - self.min_x
    }

    #[must_use]
    pub fn height(self) -> f64 {
        self.max_y - self.min_y
    }

    #[must_use]
    pub const fn corners(self) -> [(f64, f64); 4] {
        [
            (self.min_x, self.min_y),
            (self.max_x, self.min_y),
            (self.max_x, self.max_y),
            (self.min_x, self.max_y),
        ]
    }

    #[must_use]
    pub fn is_empty(self) -> bool {
        self.max_x <= self.min_x || self.max_y <= self.min_y
    }

    #[must_use]
    pub fn intersect(self, other: Self) -> Option<Self> {
        let min_x = self.min_x.max(other.min_x);
        let min_y = self.min_y.max(other.min_y);
        let max_x = self.max_x.min(other.max_x);
        let max_y = self.max_y.min(other.max_y);
        (max_x > min_x && max_y > min_y).then_some(Self {
            min_x,
            min_y,
            max_x,
            max_y,
        })
    }

    #[must_use]
    pub fn union(self, other: Self) -> Self {
        Self {
            min_x: self.min_x.min(other.min_x),
            min_y: self.min_y.min(other.min_y),
            max_x: self.max_x.max(other.max_x),
            max_y: self.max_y.max(other.max_y),
        }
    }

    pub fn grown(self, margin: NonNegativeScalar) -> Result<Self, DrawError> {
        let margin = margin.get();
        Self::computed(
            self.min_x - margin,
            self.min_y - margin,
            self.max_x + margin,
            self.max_y + margin,
        )
    }

    pub(crate) fn grown_within(self, margin: f64, extent: PixelExtent) -> Result<Self, DrawError> {
        let (full, grown) = (
            Self::from_extent(extent),
            self.grown(NonNegativeScalar::new(margin)?)?
                .covered_pixels(),
        );
        Self::computed(
            grown.min_x.max(full.min_x),
            grown.min_y.max(full.min_y),
            grown.max_x.min(full.max_x),
            grown.max_y.min(full.max_y),
        )
    }

    #[must_use]
    pub fn overlaps(self, other: Self) -> bool {
        self.intersect(other).is_some()
    }

    #[must_use]
    pub const fn encloses(self, other: Self) -> bool {
        other.min_x >= self.min_x
            && other.max_x <= self.max_x
            && other.min_y >= self.min_y
            && other.max_y <= self.max_y
    }

    #[must_use]
    pub fn covered_pixels(self) -> Self {
        Self {
            min_x: self.min_x.floor(),
            min_y: self.min_y.floor(),
            max_x: self.max_x.ceil(),
            max_y: self.max_y.ceil(),
        }
    }

    #[must_use]
    pub fn shares_a_pixel_with(self, other: Self) -> bool {
        self.covered_pixels().overlaps(other.covered_pixels())
    }

    #[must_use]
    pub fn pixel_range(self, extent: PixelExtent) -> Option<PixelRange> {
        let covered = self.intersect(Self::from_extent(extent))?.covered_pixels();
        let column = |edge: f64| whole_number_at_or_below(edge, extent.width());
        let row = |edge: f64| whole_number_at_or_below(edge, extent.height());
        Some(PixelRange {
            columns: column(covered.min_x)?..column(covered.max_x)?,
            rows: row(covered.min_y)?..row(covered.max_y)?,
        })
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct CornerRadius {
    x: NonNegativeScalar,
    y: NonNegativeScalar,
}

impl CornerRadius {
    pub const ZERO: Self = Self {
        x: NonNegativeScalar::ZERO,
        y: NonNegativeScalar::ZERO,
    };

    #[must_use]
    pub const fn new(x: NonNegativeScalar, y: NonNegativeScalar) -> Self {
        Self { x, y }
    }

    pub fn circular(radius: f64) -> Result<Self, DrawError> {
        let radius = NonNegativeScalar::new(radius)?;
        Ok(Self::new(radius, radius))
    }

    pub fn elliptical(x: f64, y: f64) -> Result<Self, DrawError> {
        Ok(Self::new(
            NonNegativeScalar::new(x)?,
            NonNegativeScalar::new(y)?,
        ))
    }

    #[must_use]
    pub const fn x(self) -> NonNegativeScalar {
        self.x
    }

    #[must_use]
    pub const fn y(self) -> NonNegativeScalar {
        self.y
    }

    fn drawn_extent(self) -> EllipseRadii {
        let (x, y) = (self.x.get(), self.y.get());
        if x > 0.0 && y > 0.0 {
            EllipseRadii { x, y }
        } else {
            EllipseRadii::ZERO
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct CornerRadii {
    top_left: CornerRadius,
    top_right: CornerRadius,
    bottom_right: CornerRadius,
    bottom_left: CornerRadius,
}

impl CornerRadii {
    pub const ZERO: Self = Self::all(CornerRadius::ZERO);

    #[must_use]
    pub const fn new(
        top_left: CornerRadius,
        top_right: CornerRadius,
        bottom_right: CornerRadius,
        bottom_left: CornerRadius,
    ) -> Self {
        Self {
            top_left,
            top_right,
            bottom_right,
            bottom_left,
        }
    }

    #[must_use]
    pub const fn all(radius: CornerRadius) -> Self {
        Self::new(radius, radius, radius, radius)
    }

    pub fn uniform(radius: f64) -> Result<Self, DrawError> {
        Ok(Self::all(CornerRadius::circular(radius)?))
    }

    #[must_use]
    pub const fn corners(self) -> [CornerRadius; 4] {
        [
            self.top_left,
            self.top_right,
            self.bottom_right,
            self.bottom_left,
        ]
    }

    pub(crate) fn normalized_for(self, rect: PixelRect) -> NormalizedCornerRadii {
        let [top_left, top_right, bottom_right, bottom_left] =
            self.corners().map(CornerRadius::drawn_extent);
        let (width, height) = (rect.width(), rect.height());
        let scale = [
            (width, top_left.x + top_right.x),
            (width, bottom_left.x + bottom_right.x),
            (height, top_left.y + bottom_left.y),
            (height, top_right.y + bottom_right.y),
        ]
        .into_iter()
        .filter(|&(side, radii)| radii > side)
        .fold(1.0_f64, |scale, (side, radii)| scale.min(side / radii));
        let scaled = |radii: EllipseRadii| EllipseRadii {
            x: radii.x * scale,
            y: radii.y * scale,
        };
        NormalizedCornerRadii {
            top_left: scaled(top_left),
            top_right: scaled(top_right),
            bottom_right: scaled(bottom_right),
            bottom_left: scaled(bottom_left),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct EllipseRadii {
    x: f64,
    y: f64,
}

impl EllipseRadii {
    const ZERO: Self = Self { x: 0.0, y: 0.0 };

    #[must_use]
    pub const fn x(self) -> f64 {
        self.x
    }

    #[must_use]
    pub const fn y(self) -> f64 {
        self.y
    }

    #[must_use]
    pub fn is_round(self) -> bool {
        self.x > 0.0 && self.y > 0.0
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct NormalizedCornerRadii {
    top_left: EllipseRadii,
    top_right: EllipseRadii,
    bottom_right: EllipseRadii,
    bottom_left: EllipseRadii,
}

impl NormalizedCornerRadii {
    #[must_use]
    pub const fn top_left(self) -> EllipseRadii {
        self.top_left
    }

    #[must_use]
    pub const fn top_right(self) -> EllipseRadii {
        self.top_right
    }

    #[must_use]
    pub const fn bottom_right(self) -> EllipseRadii {
        self.bottom_right
    }

    #[must_use]
    pub const fn bottom_left(self) -> EllipseRadii {
        self.bottom_left
    }

    #[must_use]
    pub const fn clockwise_from_top_left(self) -> [EllipseRadii; 4] {
        [
            self.top_left,
            self.top_right,
            self.bottom_right,
            self.bottom_left,
        ]
    }

    #[must_use]
    pub fn are_sharp(self) -> bool {
        !self
            .clockwise_from_top_left()
            .into_iter()
            .any(EllipseRadii::is_round)
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct RoundedRect {
    pub rect: PixelRect,
    pub radii: CornerRadii,
}

impl RoundedRect {
    #[must_use]
    pub const fn new(rect: PixelRect, radii: CornerRadii) -> Self {
        Self { rect, radii }
    }

    #[must_use]
    pub const fn sharp(rect: PixelRect) -> Self {
        Self::new(rect, CornerRadii::ZERO)
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct AffineTransform {
    m: [f64; 6],
}

impl AffineTransform {
    pub const IDENTITY: Self = Self {
        m: [1.0, 0.0, 0.0, 1.0, 0.0, 0.0],
    };

    pub fn new(m: [f64; 6]) -> Result<Self, DrawError> {
        require_finite(m)?;
        if inverted(m).iter().all(|value| value.is_finite()) {
            Ok(Self { m })
        } else {
            Err(DrawError::SingularTransform(m))
        }
    }

    pub fn translation(tx: f64, ty: f64) -> Result<Self, DrawError> {
        Self::new([1.0, 0.0, 0.0, 1.0, tx, ty])
    }

    pub fn scale(sx: f64, sy: f64) -> Result<Self, DrawError> {
        Self::new([sx, 0.0, 0.0, sy, 0.0, 0.0])
    }

    pub fn rotation(radians: f64) -> Result<Self, DrawError> {
        let (sin, cos) = (libm::sin(radians), libm::cos(radians));
        Self::new([cos, sin, -sin, cos, 0.0, 0.0])
    }

    fn computed(m: [f64; 6]) -> Result<Self, DrawError> {
        require_finite(m).map_err(|_not_finite| DrawError::TransformOverflow)?;
        Self::new(m)
    }

    #[must_use]
    pub const fn matrix(self) -> [f64; 6] {
        self.m
    }

    #[must_use]
    pub const fn linear(self) -> [[f64; 2]; 2] {
        [[self.m[0], self.m[2]], [self.m[1], self.m[3]]]
    }

    pub(crate) fn largest_stretch(self) -> f64 {
        let [[a, c], [b, d]] = self.linear();
        f64::midpoint(libm::hypot(a + d, c - b), libm::hypot(a - d, c + b))
    }

    pub(crate) fn largest_stretch_bound(self) -> f64 {
        let [a, b, c, d] = [self.m[0], self.m[1], self.m[2], self.m[3]];
        libm::sqrt(a * a + b * b + c * c + d * d)
    }

    #[must_use]
    pub fn is_axis_aligned(self) -> bool {
        self.m[1] == 0.0 && self.m[2] == 0.0
    }

    pub fn concat(self, other: Self) -> Result<Self, DrawError> {
        let [a0, a1, a2, a3, a4, a5] = self.m;
        let [b0, b1, b2, b3, b4, b5] = other.m;
        Self::computed([
            a0 * b0 + a2 * b1,
            a1 * b0 + a3 * b1,
            a0 * b2 + a2 * b3,
            a1 * b2 + a3 * b3,
            a0 * b4 + a2 * b5 + a4,
            a1 * b4 + a3 * b5 + a5,
        ])
    }

    pub fn inverse(self) -> Result<Self, DrawError> {
        Self::computed(inverted(self.m))
    }

    #[must_use]
    pub fn apply(self, x: f64, y: f64) -> (f64, f64) {
        (
            self.m[0] * x + self.m[2] * y + self.m[4],
            self.m[1] * x + self.m[3] * y + self.m[5],
        )
    }

    pub fn transform_rect_bounds(self, rect: PixelRect) -> Result<PixelRect, DrawError> {
        PixelRect::bounding(rect.corners().map(|(x, y)| self.apply(x, y)))
    }
}

fn inverted([m0, m1, m2, m3, m4, m5]: [f64; 6]) -> [f64; 6] {
    let determinant = m0 * m3 - m1 * m2;
    [
        m3 / determinant,
        -m1 / determinant,
        -m2 / determinant,
        m0 / determinant,
        (m2 * m5 - m3 * m4) / determinant,
        (m1 * m4 - m0 * m5) / determinant,
    ]
}
