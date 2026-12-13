// SPDX-License-Identifier: GPL-3.0-only
use crate::DrawError;
use crate::blend::BlendMode;
use crate::color::{SRGB_LINEAR_SLOPE, WorkingColor};
use crate::geometry::{
    AffineTransform, EllipseRadii, NormalizedCornerRadii, PixelRect, RoundedRect,
};
use crate::scalar::{NonNegativeScalar, PositiveScalar};
use crate::shape::RoundedRectShape;
use lavashell_enum_values::enum_with_values;
use std::f64::consts::{PI, SQRT_2, TAU};

pub const SHADOW_REACH_SIGMAS: f64 = 4.5;
pub(crate) const SHADOW_TAIL_SRGB_STEPS: f64 = 0.25;

// https://dlmf.nist.gov/3.5#v
const GAUSS_LEGENDRE_8: [(f64, f64); 8] = [
    (-0.960_289_856_497_536_3, 0.101_228_536_290_376_3),
    (-0.796_666_477_413_626_7, 0.222_381_034_453_374_5),
    (-0.525_532_409_916_329, 0.313_706_645_877_887_3),
    (-0.183_434_642_495_649_8, 0.362_683_783_378_362),
    (0.183_434_642_495_649_8, 0.362_683_783_378_362),
    (0.525_532_409_916_329, 0.313_706_645_877_887_3),
    (0.796_666_477_413_626_7, 0.222_381_034_453_374_5),
    (0.960_289_856_497_536_3, 0.101_228_536_290_376_3),
];

enum_with_values! {
    #[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
    pub enum ShadowInterior {
        Drawn,
        Cut,
    }

    pub const ALL;
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct RoundedShadow {
    pub caster: RoundedRect,
    pub sigma: PositiveScalar,
    pub color: WorkingColor,
    pub interior: ShadowInterior,
}

impl RoundedShadow {
    #[must_use]
    pub fn reach(&self, blend: BlendMode) -> f64 {
        let sigmas = if blend == BlendMode::SrcOver {
            shadow_reach_sigmas(self.color)
        } else {
            SHADOW_REACH_SIGMAS
        };
        self.sigma.get() * sigmas
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ShadowParameters {
    rect: PixelRect,
    radii: NormalizedCornerRadii,
    sigma: PositiveScalar,
    reach: f64,
    interior: ShadowInterior,
    local_from_device: AffineTransform,
    bounds: PixelRect,
}

impl ShadowParameters {
    pub(crate) fn lowered(
        shadow: &RoundedShadow,
        transform: AffineTransform,
        blend: BlendMode,
    ) -> Result<(Self, RoundedRectShape), DrawError> {
        let caster = RoundedRectShape::new(shadow.caster, transform)?;
        let reach = shadow.reach(blend);
        let parameters = Self {
            rect: caster.rect(),
            radii: caster.radii(),
            sigma: shadow.sigma,
            reach,
            interior: shadow.interior,
            local_from_device: transform.inverse()?,
            bounds: transform
                .transform_rect_bounds(caster.rect().grown(NonNegativeScalar::new(reach)?)?)?,
        };
        Ok((parameters, caster))
    }

    #[must_use]
    pub const fn sigma(&self) -> PositiveScalar {
        self.sigma
    }

    #[must_use]
    pub const fn reach(&self) -> f64 {
        self.reach
    }

    #[must_use]
    pub const fn integration_reach(&self) -> f64 {
        self.sigma.get() * SHADOW_REACH_SIGMAS
    }

    #[must_use]
    pub const fn interior(&self) -> ShadowInterior {
        self.interior
    }

    #[must_use]
    pub const fn local_from_device(&self) -> AffineTransform {
        self.local_from_device
    }

    #[must_use]
    pub const fn bounds(&self) -> PixelRect {
        self.bounds
    }

    #[must_use]
    pub const fn rect(&self) -> PixelRect {
        self.rect
    }

    #[must_use]
    pub const fn radii(&self) -> NormalizedCornerRadii {
        self.radii
    }

    #[must_use]
    pub fn density_at(&self, x: f64, y: f64) -> f64 {
        let (local_x, local_y) = self.local_from_device.apply(x, y);
        self.row(local_y, 0.0)
            .map_or(0.0, |row| row.density(local_x))
    }

    pub(crate) fn device_row(&self, first_pixel: PixelRect) -> DeviceRowDensity<'_> {
        let [_x_along_the_row, [y_per_device_x, _y_down_the_rows]] =
            self.local_from_device.linear();
        if y_per_device_x != 0.0 {
            return DeviceRowDensity::Slanted(self);
        }
        let center = pixel_center(first_pixel);
        let (_x_of_the_first_pixel, local_y) = self.local_from_device.apply(center.0, center.1);
        DeviceRowDensity::Level(self.row(local_y, self.pixel_half_width()))
    }

    fn density_over_pixel(&self, pixel: PixelRect) -> f64 {
        let center = pixel_center(pixel);
        let (local_x, local_y) = self.local_from_device.apply(center.0, center.1);
        (self.row(local_y, self.pixel_half_width())).map_or(0.0, |row| row.density(local_x))
    }

    #[must_use]
    pub(crate) fn pixel_half_width(&self) -> f64 {
        let [
            [x_per_device_x, x_per_device_y],
            _y_does_not_widen_a_pixel_row,
        ] = self.local_from_device.linear();
        f64::midpoint(x_per_device_x.abs(), x_per_device_y.abs())
    }

    pub(crate) fn row(&self, y: f64, half_width: f64) -> Option<ShadowRow<'_>> {
        if self.blur_is_finer_than_f64_resolves(half_width) {
            return self.sharp_row(y, half_width);
        }
        let rect = self.rect;
        let radii = self.radii;
        let integration_reach = self.integration_reach();
        let (low, high) = (
            (rect.min_y() - y).max(-integration_reach),
            (rect.max_y() - y).min(integration_reach),
        );
        if high <= low {
            return None;
        }
        let straight_top = rect.min_y() + radii.top_left().y().max(radii.top_right().y()) - y;
        let straight_bottom =
            rect.max_y() - radii.bottom_left().y().max(radii.bottom_right().y()) - y;
        let mut breaks = [
            low,
            high,
            0.0,
            rect.min_y() + radii.top_left().y() - y,
            rect.min_y() + radii.top_right().y() - y,
            rect.max_y() - radii.bottom_right().y() - y,
            rect.max_y() - radii.bottom_left().y() - y,
        ]
        .map(|offset| offset.clamp(low, high));
        breaks.sort_by(f64::total_cmp);
        let windows = (breaks.windows(2))
            .filter(|window| window[1] > window[0])
            .map(|window| {
                let (from, to) = (window[0], window[1]);
                let middle = f64::midpoint(from, to);
                if straight_top <= middle && middle <= straight_bottom {
                    ShadowWindow::Straight {
                        interval: self.gaussian_interval(from, to),
                    }
                } else {
                    self.curved_window(y, (from, to))
                }
            })
            .collect();
        Some(ShadowRow {
            parameters: self,
            half_width,
            profile: RowProfile::Blurred(windows),
        })
    }

    fn blur_is_finer_than_f64_resolves(&self, half_width: f64) -> bool {
        self.sigma.get() < f64::MIN_POSITIVE.max(half_width * f64::EPSILON)
    }

    fn sharp_row(&self, y: f64, half_width: f64) -> Option<ShadowRow<'_>> {
        let rect = self.rect;
        let y_share = step_at(rect.max_y() - y) - step_at(rect.min_y() - y);
        (y_share > 0.0).then(|| ShadowRow {
            parameters: self,
            half_width,
            profile: RowProfile::Sharp {
                y_share,
                span: rounded_rect_x_span(y, rect, self.radii),
            },
        })
    }

    fn scale(&self) -> f64 {
        1.0 / (SQRT_2 * self.sigma.get())
    }

    fn gaussian_interval(&self, low_offset: f64, high_offset: f64) -> f64 {
        let scale = self.scale();
        0.5 * (libm::erf(high_offset * scale) - libm::erf(low_offset * scale))
    }

    fn x_share(&self, x: f64, half_width: f64, low: f64, high: f64) -> f64 {
        if half_width <= 0.0 {
            return self.gaussian_interval(low - x, high - x);
        }
        let scale = self.scale();
        let root_of_pi = libm::sqrt(PI);
        let erf_integral = |u: f64| u * libm::erf(u) + libm::exp(-u * u) / root_of_pi;
        let (left, right) = (x - half_width, x + half_width);
        let through =
            |edge: f64| erf_integral((edge - left) * scale) - erf_integral((edge - right) * scale);
        0.5 * (through(high) - through(low)) / (scale * 2.0 * half_width)
    }

    fn curved_window(&self, y: f64, (from, to): (f64, f64)) -> ShadowWindow {
        let sigma = self.sigma.get();
        let (middle, half) = (f64::midpoint(from, to), 0.5 * (to - from));
        let normalization = 1.0 / (libm::sqrt(TAU) * sigma);
        let nodes = (GAUSS_LEGENDRE_8.iter())
            .filter_map(|&(node, weight)| {
                let at = middle + half * node;
                let (low, high) = rounded_rect_x_span(y + at, self.rect, self.radii);
                (high > low).then(|| {
                    let offset = at / sigma;
                    CurvedNode {
                        weight,
                        normalization,
                        gaussian: libm::exp(-0.5 * offset * offset),
                        span: (low, high),
                    }
                })
            })
            .collect();
        ShadowWindow::Curved { half, nodes }
    }
}

pub(crate) enum DeviceRowDensity<'p> {
    Level(Option<ShadowRow<'p>>),
    Slanted(&'p ShadowParameters),
}

pub(crate) struct ShadowRow<'p> {
    parameters: &'p ShadowParameters,
    half_width: f64,
    profile: RowProfile,
}

enum RowProfile {
    Blurred(Vec<ShadowWindow>),
    Sharp { y_share: f64, span: (f64, f64) },
}

enum ShadowWindow {
    Straight { interval: f64 },
    Curved { half: f64, nodes: Vec<CurvedNode> },
}

struct CurvedNode {
    weight: f64,
    normalization: f64,
    gaussian: f64,
    span: (f64, f64),
}

impl DeviceRowDensity<'_> {
    pub(crate) fn over_pixel(&self, pixel: PixelRect) -> f64 {
        match self {
            Self::Level(row) => row.as_ref().map_or(0.0, |row| {
                let center = pixel_center(pixel);
                let (local_x, _y_of_the_whole_row) =
                    row.parameters.local_from_device.apply(center.0, center.1);
                row.density(local_x)
            }),
            Self::Slanted(parameters) => parameters.density_over_pixel(pixel),
        }
    }
}

impl ShadowRow<'_> {
    pub(crate) fn density(&self, x: f64) -> f64 {
        let density = match &self.profile {
            RowProfile::Blurred(windows) => self.blurred_density(windows, x),
            RowProfile::Sharp {
                y_share,
                span: (low, high),
            } => {
                y_share
                    * (pixel_averaged_step(high - x, self.half_width)
                        - pixel_averaged_step(low - x, self.half_width))
            }
        };
        density.clamp(0.0, 1.0)
    }

    fn blurred_density(&self, windows: &[ShadowWindow], x: f64) -> f64 {
        let parameters = self.parameters;
        let share = |(low, high): (f64, f64)| parameters.x_share(x, self.half_width, low, high);
        let rect = parameters.rect;
        let mut straight_share = None;
        (windows.iter())
            .map(|window| match window {
                ShadowWindow::Straight { interval } => {
                    let share_x =
                        *straight_share.get_or_insert_with(|| share((rect.min_x(), rect.max_x())));
                    share_x * interval
                }
                ShadowWindow::Curved { half, nodes } => {
                    let sum: f64 = (nodes.iter())
                        .map(|node| {
                            node.weight * share(node.span) * node.normalization * node.gaussian
                        })
                        .sum();
                    sum * half
                }
            })
            .sum()
    }
}

fn shadow_reach_sigmas(color: WorkingColor) -> f64 {
    let Some([red, green, blue, alpha]) = color.to_srgb_premultiplied() else {
        return SHADOW_REACH_SIGMAS;
    };
    if alpha == 0.0 {
        return 0.0;
    }
    let max_channel = red.max(green).max(blue);
    let max_slope = (SRGB_LINEAR_SLOPE * max_channel).max(alpha);
    let quarter_lsb = SHADOW_TAIL_SRGB_STEPS / f64::from(u8::MAX);
    let density_threshold = quarter_lsb / max_slope;
    if density_threshold >= 0.5 {
        return 0.0;
    }
    let tail_at_max = 0.5 * libm::erfc(SHADOW_REACH_SIGMAS / SQRT_2);
    if density_threshold <= tail_at_max {
        return SHADOW_REACH_SIGMAS;
    }
    let mut low = 0.0;
    let mut high = SHADOW_REACH_SIGMAS;
    loop {
        let mid = f64::midpoint(low, high);
        if !(low < mid && mid < high) {
            return high;
        }
        if 0.5 * libm::erfc(mid / SQRT_2) > density_threshold {
            low = mid;
        } else {
            high = mid;
        }
    }
}

fn step_at(distance: f64) -> f64 {
    if distance > 0.0 {
        1.0
    } else if distance < 0.0 {
        0.0
    } else {
        0.5
    }
}

fn pixel_averaged_step(distance: f64, half_width: f64) -> f64 {
    if half_width > 0.0 {
        (0.5 + 0.5 * distance / half_width).clamp(0.0, 1.0)
    } else {
        step_at(distance)
    }
}

fn pixel_center(pixel: PixelRect) -> (f64, f64) {
    (
        f64::midpoint(pixel.min_x(), pixel.max_x()),
        f64::midpoint(pixel.min_y(), pixel.max_y()),
    )
}

fn rounded_rect_x_span(y: f64, rect: PixelRect, radii: NormalizedCornerRadii) -> (f64, f64) {
    let inset = |top: (f64, f64), bottom: (f64, f64)| {
        let corner = |(radius_x, radius_y): (f64, f64), depth: f64| {
            let fraction = depth / radius_y;
            radius_x - radius_x * libm::sqrt((1.0 - fraction * fraction).max(0.0))
        };
        if top.1 > 0.0 && y < rect.min_y() + top.1 {
            corner(top, rect.min_y() + top.1 - y)
        } else if bottom.1 > 0.0 && y > rect.max_y() - bottom.1 {
            corner(bottom, y - (rect.max_y() - bottom.1))
        } else {
            0.0
        }
    };
    let pair = |corner: EllipseRadii| (corner.x(), corner.y());
    (
        rect.min_x() + inset(pair(radii.top_left()), pair(radii.bottom_left())),
        rect.max_x() - inset(pair(radii.top_right()), pair(radii.bottom_right())),
    )
}

#[cfg(test)]
mod tests;
