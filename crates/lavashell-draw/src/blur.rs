// SPDX-License-Identifier: GPL-3.0-only
use crate::DrawError;
use crate::geometry::{PixelExtent, PixelRange, PixelRect};
use crate::scalar::{NonNegativeScalar, PositiveScalar, canonical_bits, whole_number_at_or_below};
use lavashell_enum_values::enum_with_values;
use std::collections::HashMap;
use std::collections::hash_map::Entry;
use std::sync::LazyLock;

const DOWNSAMPLE_TAPS: [(i8, f64); 4] = [(-1, 0.125), (0, 0.375), (1, 0.375), (2, 0.125)];
const DOWNSAMPLE_CENTER: f64 = 0.5;
const DOWNSAMPLE4_TAPS: [(i8, f64); 4] = [(0, 0.25), (1, 0.25), (2, 0.25), (3, 0.25)];
const DOWNSAMPLE4_CENTER: f64 = 1.5;
const UPSAMPLE_NEAR_WEIGHT: f64 = 0.75;
const UPSAMPLE_NEAR_DISTANCE: f64 = 0.5;
const UPSAMPLE_FAR_DISTANCE: f64 = 1.5;
const UPSAMPLE4_WEIGHTS_AFTER: [f64; 4] = [0.625, 0.875, 0.125, 0.375];
const KERNEL_REACH_SIGMAS: f64 = 3.5;

enum_with_values! {
    #[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
    pub enum BlurEdgeMode {
        Decal,
        Clamp,
    }

    pub const ALL;
}

fn downsample_variance() -> f64 {
    (DOWNSAMPLE_TAPS.iter())
        .map(|&(offset, weight)| weight * (f64::from(offset) - DOWNSAMPLE_CENTER).powi(2))
        .sum()
}

fn downsample4_variance() -> f64 {
    (DOWNSAMPLE4_TAPS.iter())
        .map(|&(offset, weight)| weight * (f64::from(offset) - DOWNSAMPLE4_CENTER).powi(2))
        .sum()
}

fn upsample_variance() -> f64 {
    UPSAMPLE_NEAR_WEIGHT * UPSAMPLE_NEAR_DISTANCE.powi(2)
        + (1.0 - UPSAMPLE_NEAR_WEIGHT) * UPSAMPLE_FAR_DISTANCE.powi(2)
}

fn upsample4_phase_variance(phase: u8, weight_after: f64) -> f64 {
    let fine_center = f64::from(phase) + 0.5;
    let first = if phase < 2 { -1.0 } else { 0.0 };
    let first_distance = (first + 0.5) * 4.0 - fine_center;
    let second_distance = (first + 1.5) * 4.0 - fine_center;
    (1.0 - weight_after) * first_distance.powi(2) + weight_after * second_distance.powi(2)
}

fn upsample4_phase_variances() -> [f64; 4] {
    [0, 1, 2, 3].map(|phase: u8| {
        upsample4_phase_variance(phase, UPSAMPLE4_WEIGHTS_AFTER[usize::from(phase)])
    })
}

fn upsample4_variance() -> f64 {
    upsample4_phase_variances().iter().sum::<f64>() / 4.0
}

struct BlurPyramidConstants {
    two_x_level_variance: f64,
    four_x_level_variance: f64,
    phase_ripple_base: f64,
}

static BLUR_PYRAMID_CONSTANTS: LazyLock<BlurPyramidConstants> =
    LazyLock::new(|| BlurPyramidConstants {
        two_x_level_variance: downsample_variance() + upsample_variance(),
        four_x_level_variance: downsample4_variance() + upsample4_variance(),
        phase_ripple_base: box4_phase_variance_swing()
            * gaussian_corner_variance_sensitivity()
            * f64::from(u8::MAX),
    });

fn power_of_two(exponent: u32) -> f64 {
    i32::try_from(exponent).map_or(f64::INFINITY, |exp| libm::ldexp(1.0, exp))
}

fn power_of_four(exponent: u32) -> f64 {
    exponent.checked_mul(2).map_or(f64::INFINITY, power_of_two)
}

fn variance_added_by_level(level: u32) -> f64 {
    BLUR_PYRAMID_CONSTANTS.two_x_level_variance * power_of_four(level)
}

fn variance_added_by_4x_level(level: u32) -> f64 {
    BLUR_PYRAMID_CONSTANTS.four_x_level_variance * power_of_four(level)
}

fn paired_bilinear_taps(taps: [(i8, f64); 4]) -> [(f64, f64); 2] {
    let pair = |(first_offset, first_weight): (i8, f64),
                (second_offset, second_weight): (i8, f64)| {
        let weight = first_weight + second_weight;
        let offset = (f64::from(first_offset) * first_weight
            + f64::from(second_offset) * second_weight)
            / weight
            + 0.5;
        (offset, weight)
    };
    [pair(taps[0], taps[1]), pair(taps[2], taps[3])]
}

fn box4_step_phase_variance(edge_phase: i32) -> f64 {
    let min_offset = DOWNSAMPLE4_TAPS
        .iter()
        .map(|&(offset, _)| i32::from(offset))
        .fold(i32::MAX, i32::min);
    let max_offset = DOWNSAMPLE4_TAPS
        .iter()
        .map(|&(offset, _)| i32::from(offset))
        .fold(i32::MIN, i32::max);
    let min_block = (edge_phase - max_offset).div_euclid(4) - 2;
    let max_block = (edge_phase - min_offset).div_euclid(4) + 2;
    let coarse = |c: i32| -> f64 {
        (DOWNSAMPLE4_TAPS.iter())
            .filter(|&&(offset, _)| 4 * c + i32::from(offset) >= edge_phase)
            .map(|&(_, weight)| weight)
            .sum()
    };
    let upsampled = |block: i32, phase: u8| -> f64 {
        let first = if phase < 2 { block - 1 } else { block };
        let weight_after = UPSAMPLE4_WEIGHTS_AFTER[usize::from(phase)];
        (1.0 - weight_after) * coarse(first) + weight_after * coarse(first + 1)
    };
    let mut previous = 0.0;
    let mut first_moment = 0.0;
    let mut second_moment = 0.0;
    for block in min_block..=max_block {
        for phase in 0..4_u8 {
            let value = upsampled(block, phase);
            let weight = value - previous;
            previous = value;
            let position = f64::from(4 * block + i32::from(phase));
            first_moment += weight * position;
            second_moment += weight * position * position;
        }
    }
    second_moment - first_moment * first_moment
}

fn max_deviation_from_mean(values: [f64; 4]) -> f64 {
    let mean = values.iter().sum::<f64>() / 4.0;
    values
        .into_iter()
        .map(|value| (value - mean).abs())
        .fold(0.0, f64::max)
}

fn box4_phase_variance_swing() -> f64 {
    let step_swing = max_deviation_from_mean([0, 1, 2, 3].map(box4_step_phase_variance));
    let upsample_swing = max_deviation_from_mean(upsample4_phase_variances());
    step_swing + upsample_swing
}

fn gaussian_corner_variance_sensitivity() -> f64 {
    let normal_density = |u: f64| libm::exp(-0.5 * u * u) / libm::sqrt(2.0 * std::f64::consts::PI);
    let normal_cdf = |u: f64| f64::midpoint(1.0, libm::erf(u * std::f64::consts::FRAC_1_SQRT_2));
    let mut low = 1.0;
    let mut high = 2.0;
    loop {
        let middle = f64::midpoint(low, high);
        if middle <= low || middle >= high {
            return normal_cdf(middle) * middle * normal_density(middle);
        }
        if normal_density(middle) * middle + normal_cdf(middle) * (1.0 - middle * middle) > 0.0 {
            low = middle;
        } else {
            high = middle;
        }
    }
}

fn minimum_variance_for_4x_level(level: u32, pyramid_variance: f64) -> f64 {
    let phase_ripple_floor = BLUR_PYRAMID_CONSTANTS.phase_ripple_base * power_of_four(level);
    let cascade_floor = pyramid_variance
        + variance_added_by_4x_level(level)
        + variance_added_by_4x_level(level + 2);
    phase_ripple_floor.max(cascade_floor)
}

fn halvings_to_one_pixel(extent: PixelExtent) -> u32 {
    let mut size = extent.width().max(extent.height());
    let mut halvings = 0;
    while size > 1 {
        size = size.div_ceil(2);
        halvings += 1;
    }
    halvings
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct BlurKernelKey {
    residual_sigma_bits: u64,
    residual_radius: u32,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct BlurPyramidPlan {
    sigma: PositiveScalar,
    four_x_levels: u32,
    two_x_levels: u32,
    residual_sigma: f64,
    residual_radius: u32,
    edge_mode: BlurEdgeMode,
}

impl BlurPyramidPlan {
    pub fn plan(
        sigma: PositiveScalar,
        edge_mode: BlurEdgeMode,
        extent: PixelExtent,
    ) -> Result<Self, DrawError> {
        let variance = sigma.get() * sigma.get();
        let max_halvings = halvings_to_one_pixel(extent);
        let mut four_x_levels = 0;
        let mut two_x_levels = 0;
        let mut downsample_levels = 0;
        let mut pyramid_variance = 0.0;
        while downsample_levels + 2 <= max_halvings
            && minimum_variance_for_4x_level(downsample_levels, pyramid_variance) <= variance
        {
            pyramid_variance += variance_added_by_4x_level(downsample_levels);
            four_x_levels += 1;
            downsample_levels += 2;
        }
        while downsample_levels < max_halvings
            && pyramid_variance
                + variance_added_by_level(downsample_levels)
                + variance_added_by_level(downsample_levels + 1)
                <= variance
        {
            pyramid_variance += variance_added_by_level(downsample_levels);
            two_x_levels += 1;
            downsample_levels += 1;
        }
        let residual_variance = (variance - pyramid_variance) / power_of_four(downsample_levels);
        let residual_radius = whole_number_at_or_below(
            libm::ceil(KERNEL_REACH_SIGMAS * libm::sqrt(residual_variance)),
            PixelExtent::LARGEST.width(),
        )
        .ok_or(DrawError::BlurTooWide { sigma: sigma.get() })?;
        Ok(Self {
            sigma,
            four_x_levels,
            two_x_levels,
            residual_sigma: gaussian_parameter_with_variance(residual_variance, residual_radius),
            residual_radius,
            edge_mode,
        })
    }

    pub(crate) fn largest_reach(sigma: PositiveScalar) -> Result<f64, DrawError> {
        Ok(Self::plan(sigma, BlurEdgeMode::Decal, PixelExtent::LARGEST)?.reach())
    }

    #[must_use]
    pub const fn downsample_taps() -> [(i8, f64); 4] {
        DOWNSAMPLE_TAPS
    }

    #[must_use]
    pub const fn downsample4_taps() -> [(i8, f64); 4] {
        DOWNSAMPLE4_TAPS
    }

    #[must_use]
    pub fn downsample_bilinear_taps() -> [(f64, f64); 2] {
        paired_bilinear_taps(DOWNSAMPLE_TAPS)
    }

    #[must_use]
    pub fn downsample4_bilinear_taps() -> [(f64, f64); 2] {
        paired_bilinear_taps(DOWNSAMPLE4_TAPS)
    }

    #[must_use]
    pub const fn upsample_near_weight() -> f64 {
        UPSAMPLE_NEAR_WEIGHT
    }

    #[must_use]
    pub const fn upsample4_weights_after() -> [f64; 4] {
        UPSAMPLE4_WEIGHTS_AFTER
    }

    #[must_use]
    pub const fn four_x_levels(self) -> u32 {
        self.four_x_levels
    }

    #[must_use]
    pub const fn two_x_levels(self) -> u32 {
        self.two_x_levels
    }

    const fn downsample_levels(self) -> u32 {
        2 * self.four_x_levels + self.two_x_levels
    }

    #[must_use]
    pub const fn residual_sigma(self) -> f64 {
        self.residual_sigma
    }

    #[must_use]
    pub const fn residual_radius(self) -> u32 {
        self.residual_radius
    }

    #[must_use]
    pub const fn edge_mode(self) -> BlurEdgeMode {
        self.edge_mode
    }

    fn coarsest_pixel(self) -> f64 {
        power_of_two(self.downsample_levels())
    }

    #[must_use]
    pub fn reach(self) -> f64 {
        KERNEL_REACH_SIGMAS * self.sigma.get() + 4.0 * self.coarsest_pixel()
    }

    pub fn read_region(
        self,
        written: &PixelRange,
        extent: PixelExtent,
    ) -> Result<PixelRange, DrawError> {
        let edge = |position: u32| f64::from(position);
        let read = PixelRect::from_edges(
            edge(written.columns.start),
            edge(written.rows.start),
            edge(written.columns.end),
            edge(written.rows.end),
        )?
        .grown(NonNegativeScalar::new(self.reach())?)?
        .pixel_range(extent)
        .ok_or(DrawError::GeometryOverflow)?;
        let alignment = self.coarsest_pixel();
        let aligned = |start: u32| {
            whole_number_at_or_below(libm::floor(edge(start) / alignment) * alignment, start)
                .ok_or(DrawError::GeometryOverflow)
        };
        Ok(PixelRange {
            columns: aligned(read.columns.start)?..read.columns.end,
            rows: aligned(read.rows.start)?..read.rows.end,
        })
    }

    #[must_use]
    pub const fn kernel_key(self) -> BlurKernelKey {
        BlurKernelKey {
            residual_sigma_bits: canonical_bits(self.residual_sigma),
            residual_radius: self.residual_radius,
        }
    }

    #[must_use]
    pub fn residual_kernel(self) -> Vec<f64> {
        gaussian_kernel(self.residual_sigma, self.residual_radius)
    }
}

#[derive(Debug, Default)]
pub(crate) struct BlurPlanCache {
    entries: HashMap<BlurPlanKey, CachedBlurPlan>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
struct BlurPlanKey {
    sigma: u64,
    edge_mode: BlurEdgeMode,
    halvings: u32,
}

#[derive(Clone, Copy, Debug)]
struct CachedBlurPlan {
    plan: BlurPyramidPlan,
    used: bool,
}

impl BlurPlanCache {
    pub(crate) fn plan(
        &mut self,
        sigma: PositiveScalar,
        edge_mode: BlurEdgeMode,
        extent: PixelExtent,
    ) -> Result<BlurPyramidPlan, DrawError> {
        let key = BlurPlanKey {
            sigma: sigma.get().to_bits(),
            edge_mode,
            halvings: halvings_to_one_pixel(extent),
        };
        match self.entries.entry(key) {
            Entry::Occupied(mut occupied) => {
                let cached = occupied.get_mut();
                cached.used = true;
                Ok(cached.plan)
            }
            Entry::Vacant(vacant) => {
                let plan = BlurPyramidPlan::plan(sigma, edge_mode, extent)?;
                Ok(vacant.insert(CachedBlurPlan { plan, used: true }).plan)
            }
        }
    }

    pub(crate) fn forget_unused(&mut self) {
        self.entries
            .retain(|_, cached| std::mem::take(&mut cached.used));
    }
}

fn kernel_offsets(radius: u32) -> impl Iterator<Item = f64> {
    (0..=2 * radius).map(move |tap| f64::from(tap) - f64::from(radius))
}

fn gaussian_weight(offset: f64, sigma: f64) -> f64 {
    if sigma > 0.0 {
        libm::exp(-(offset * offset) / (2.0 * sigma * sigma))
    } else {
        f64::from(u8::from(offset == 0.0))
    }
}

fn gaussian_kernel(sigma: f64, radius: u32) -> Vec<f64> {
    let weights: Vec<f64> = kernel_offsets(radius)
        .map(|offset| gaussian_weight(offset, sigma))
        .collect();
    let total: f64 = weights.iter().sum();
    weights.iter().map(|weight| weight / total).collect()
}

fn gaussian_variance(sigma: f64, radius: u32) -> f64 {
    if sigma <= 0.0 || radius == 0 {
        return 0.0;
    }
    let mut total = gaussian_weight(0.0, sigma);
    let mut moment = 0.0;
    for tap in 1..=radius {
        let offset = f64::from(tap);
        let two_weights = 2.0 * gaussian_weight(offset, sigma);
        total += two_weights;
        moment += two_weights * offset * offset;
    }
    moment / total
}

fn gaussian_parameter_with_variance(variance: f64, radius: u32) -> f64 {
    if variance <= 0.0 || radius == 0 {
        return 0.0;
    }
    let variance_at = |sigma: f64| gaussian_variance(sigma, radius);
    let mut high = libm::sqrt(variance) + 1.0;
    while variance_at(high) < variance {
        high *= 2.0;
    }
    let mut low = 0.0;
    loop {
        let middle = f64::midpoint(low, high);
        if middle <= low || middle >= high {
            return middle;
        }
        if variance_at(middle) < variance {
            low = middle;
        } else {
            high = middle;
        }
    }
}

#[cfg(test)]
mod tests;
