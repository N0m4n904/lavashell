// SPDX-License-Identifier: GPL-3.0-only
use super::super::atlas::AtlasFormat;
use super::{AtlasMaskKey, MaskPrecision, canonical_bits};
use crate::geometry::{PixelExtent, pixel_at_or_above, pixel_at_or_below};
use crate::scalar::whole_number_at_or_below;
use crate::shadow::ShadowParameters;
use std::f64::consts::{E, TAU};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum ShadowGridAlignment {
    Centered,
    PixelAligned([u64; 2]),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct ShadowMaskKey {
    precision: MaskPrecision,
    size_bits: [u64; 2],
    radii_bits: [u64; 8],
    sigma_bits: u64,
    reach_bits: u64,
    scale_bits: [u64; 2],
    step: [u32; 2],
    extent: [u32; 2],
    alignment: ShadowGridAlignment,
}

#[derive(Clone, Copy, Debug)]
pub struct ShadowMaskPlan {
    key: ShadowMaskKey,
    extent: PixelExtent,
    origin: [f64; 2],
}

struct ShadowGrid {
    step: [u32; 2],
    width: u32,
    height: u32,
    origin: [f64; 2],
    alignment: ShadowGridAlignment,
}

impl ShadowGrid {
    fn centered(
        device_x: [f64; 2],
        device_y: [f64; 2],
        device_reach: [f64; 2],
        step: [u32; 2],
        max_side: u32,
    ) -> Option<Self> {
        let [step_x, step_y] = step;
        let half_limit = max_side / 2;
        let half_cols = whole_number_at_or_below(
            ((0.5 * (device_x[1] - device_x[0]) + device_reach[0]) / f64::from(step_x)).ceil()
                + 1.0,
            half_limit,
        )?;
        let half_rows = whole_number_at_or_below(
            ((0.5 * (device_y[1] - device_y[0]) + device_reach[1]) / f64::from(step_y)).ceil()
                + 1.0,
            half_limit,
        )?;
        let width = half_cols.checked_mul(2)?.checked_add(1)?;
        let height = half_rows.checked_mul(2)?.checked_add(1)?;
        if width > max_side || height > max_side {
            return None;
        }
        let origin = [
            f64::midpoint(device_x[0], device_x[1]) - f64::from(half_cols) * f64::from(step_x),
            f64::midpoint(device_y[0], device_y[1]) - f64::from(half_rows) * f64::from(step_y),
        ];
        if !origin[0].is_finite() || !origin[1].is_finite() {
            return None;
        }
        Some(Self {
            step,
            width,
            height,
            origin,
            alignment: ShadowGridAlignment::Centered,
        })
    }

    fn pixel_aligned(
        device_x: [f64; 2],
        device_y: [f64; 2],
        device_reach: [f64; 2],
        max_side: u32,
    ) -> Option<Self> {
        let base_x = pixel_at_or_below(device_x[0] - device_reach[0])
            .ok()?
            .checked_sub(1)?;
        let end_x = pixel_at_or_above(device_x[1] + device_reach[0])
            .ok()?
            .checked_add(1)?;
        let base_y = pixel_at_or_below(device_y[0] - device_reach[1])
            .ok()?
            .checked_sub(1)?;
        let end_y = pixel_at_or_above(device_y[1] + device_reach[1])
            .ok()?
            .checked_add(1)?;
        let width = u32::try_from(i64::from(end_x) - i64::from(base_x)).ok()?;
        let height = u32::try_from(i64::from(end_y) - i64::from(base_y)).ok()?;
        if width == 0 || height == 0 || width > max_side || height > max_side {
            return None;
        }
        let origin = [f64::from(base_x) + 0.5, f64::from(base_y) + 0.5];
        let alignment = ShadowGridAlignment::PixelAligned([
            canonical_bits(origin[0] - device_x[0]),
            canonical_bits(origin[1] - device_y[0]),
        ]);
        Some(Self {
            step: [1, 1],
            width,
            height,
            origin,
            alignment,
        })
    }
}

impl ShadowMaskPlan {
    #[must_use]
    pub fn of(params: &ShadowParameters, max_side: u32, precision: MaskPrecision) -> Option<Self> {
        let [scale_x, shear_y, shear_x, scale_y, translate_x, translate_y] =
            params.local_from_device().matrix();
        if shear_y != 0.0 || shear_x != 0.0 || scale_x <= 0.0 || scale_y <= 0.0 {
            return None;
        }
        let device_sigma = [
            params.sigma().get() / scale_x,
            params.sigma().get() / scale_y,
        ];
        let device_reach = [params.reach() / scale_x, params.reach() / scale_y];
        if !device_sigma[0].is_finite()
            || !device_sigma[1].is_finite()
            || !device_reach[0].is_finite()
            || !device_reach[1].is_finite()
        {
            return None;
        }
        let rect = params.rect();
        let device_x = [
            (rect.min_x() - translate_x) / scale_x,
            (rect.max_x() - translate_x) / scale_x,
        ];
        let device_y = [
            (rect.min_y() - translate_y) / scale_y,
            (rect.max_y() - translate_y) / scale_y,
        ];
        let grid = match (
            centered_grid_step(device_sigma[0], precision),
            centered_grid_step(device_sigma[1], precision),
        ) {
            (Some(step_x), Some(step_y)) => {
                ShadowGrid::centered(device_x, device_y, device_reach, [step_x, step_y], max_side)?
            }
            _ => ShadowGrid::pixel_aligned(device_x, device_y, device_reach, max_side)?,
        };
        let extent = PixelExtent::new(grid.width, grid.height).ok()?;
        let [top_left, top_right, bottom_right, bottom_left] =
            params.radii().clockwise_from_top_left();
        let radii_bits = [
            top_left.x(),
            top_left.y(),
            top_right.x(),
            top_right.y(),
            bottom_right.x(),
            bottom_right.y(),
            bottom_left.x(),
            bottom_left.y(),
        ]
        .map(canonical_bits);
        let key = ShadowMaskKey {
            precision,
            size_bits: [canonical_bits(rect.width()), canonical_bits(rect.height())],
            radii_bits,
            sigma_bits: canonical_bits(params.sigma().get()),
            reach_bits: canonical_bits(params.reach()),
            scale_bits: [canonical_bits(scale_x), canonical_bits(scale_y)],
            step: grid.step,
            extent: [grid.width, grid.height],
            alignment: grid.alignment,
        };
        Some(Self {
            key,
            extent,
            origin: grid.origin,
        })
    }

    #[must_use]
    pub const fn key(&self) -> AtlasMaskKey {
        AtlasMaskKey::Shadow(self.key)
    }

    #[must_use]
    pub const fn format(&self) -> AtlasFormat {
        self.key.precision.atlas_format()
    }

    #[must_use]
    pub const fn extent(&self) -> PixelExtent {
        self.extent
    }

    #[must_use]
    pub const fn origin(&self) -> [f64; 2] {
        self.origin
    }

    #[must_use]
    pub const fn step(&self) -> [u32; 2] {
        self.key.step
    }
}

fn format_quantum(precision: MaskPrecision) -> f64 {
    match precision {
        MaskPrecision::Unorm8 => 1.0 / f64::from(u8::MAX),
        MaskPrecision::Float16 => f64::from(half::f16::EPSILON) * 0.5,
    }
}

fn centered_grid_step(device_sigma: f64, precision: MaskPrecision) -> Option<u32> {
    let bound = device_sigma * (format_quantum(precision) * (TAU * E).sqrt()).sqrt();
    whole_number_at_or_below(bound.min(f64::from(u32::MAX)), u32::MAX).filter(|&step| step >= 1)
}
