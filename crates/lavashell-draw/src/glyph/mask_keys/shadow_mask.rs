// SPDX-License-Identifier: GPL-3.0-only
use super::super::atlas::AtlasFormat;
use super::super::coverage_byte;
use super::{AtlasMaskKey, MaskPrecision, canonical_bits};
use crate::DrawError;
use crate::color::nearest_f16_bits;
use crate::geometry::{PixelExtent, pixel_at_or_above, pixel_at_or_below};
use crate::scalar::whole_number_at_or_below;
use crate::shadow::{ShadowParameters, StraightColumn};
use crate::{GlyphMask, GlyphMaskPixels};

const MIN_CACHED_SHADOW_SIGMA: f64 = 4.0;
const SIGMAS_PER_GRID_STEP: f64 = 12.0;
const MAX_SHADOW_GRID_STEP: u32 = 8;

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
        device_sigma: [f64; 2],
        max_side: u32,
    ) -> Option<Self> {
        let step_x = grid_step(device_sigma[0]);
        let step_y = grid_step(device_sigma[1]);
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
            step: [step_x, step_y],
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
        if device_sigma[0] < MIN_CACHED_SHADOW_SIGMA || device_sigma[1] < MIN_CACHED_SHADOW_SIGMA {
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
        let device_reach = [params.reach() / scale_x, params.reach() / scale_y];
        let centered =
            device_sigma[0] >= SIGMAS_PER_GRID_STEP && device_sigma[1] >= SIGMAS_PER_GRID_STEP;
        let grid = if centered {
            ShadowGrid::centered(device_x, device_y, device_reach, device_sigma, max_side)?
        } else {
            ShadowGrid::pixel_aligned(device_x, device_y, device_reach, max_side)?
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

    pub fn rasterize(&self, params: &ShadowParameters) -> Result<GlyphMask, DrawError> {
        let pixels = match self.key.precision {
            MaskPrecision::Unorm8 => {
                GlyphMaskPixels::R8(self.rasterize_texels(params, coverage_byte)?)
            }
            MaskPrecision::Float16 => GlyphMaskPixels::R16F(
                self.rasterize_texels(params, |value| Ok(nearest_f16_bits(value)))?,
            ),
        };
        GlyphMask::new(0, 0, self.extent, pixels)
    }

    fn rasterize_texels<T: Copy + Default>(
        &self,
        params: &ShadowParameters,
        encode: impl Fn(f64) -> Result<T, DrawError>,
    ) -> Result<Vec<T>, DrawError> {
        let [width, height] = [self.extent.width(), self.extent.height()];
        let width_index = as_index(width)?;
        let height_index = as_index(height)?;
        let [
            scale_x,
            _shear_y_is_zero,
            _shear_x_is_zero,
            scale_y,
            translate_x,
            translate_y,
        ] = params.local_from_device().matrix();
        let half_width = params.pixel_half_width();
        let local_origin_x = scale_x * self.origin[0] + translate_x;
        let local_origin_y = scale_y * self.origin[1] + translate_y;
        let local_step_x = scale_x * f64::from(self.key.step[0]);
        let local_step_y = scale_y * f64::from(self.key.step[1]);
        let centered = self.key.alignment == ShadowGridAlignment::Centered;
        let [top_left, top_right, bottom_right, bottom_left] =
            params.radii().clockwise_from_top_left();
        let symmetric_horizontally =
            centered && top_left == top_right && bottom_left == bottom_right;
        let symmetric_vertically = centered && top_left == bottom_left && top_right == bottom_right;
        let eval_rows = if symmetric_vertically {
            height / 2 + 1
        } else {
            height
        };
        let eval_cols = if symmetric_horizontally {
            width / 2 + 1
        } else {
            width
        };
        let straight_columns: Vec<StraightColumn> = (0..eval_cols)
            .map(|column_at| {
                let local_x = local_origin_x + f64::from(column_at) * local_step_x;
                params.straight_column(local_x, half_width)
            })
            .collect();
        let mut texels = vec![T::default(); self.extent.pixel_count()];
        for row_at in 0..eval_rows {
            let local_y = local_origin_y + f64::from(row_at) * local_step_y;
            let Some(row) = params.row(local_y, half_width) else {
                continue;
            };
            let row_index = as_index(row_at)?;
            let row_start = row_index
                .checked_mul(width_index)
                .ok_or(DrawError::GeometryOverflow)?;
            for (column_index, &column) in straight_columns.iter().enumerate() {
                let encoded = encode(row.density_at_column(column))?;
                texels[row_start + column_index] = encoded;
                if symmetric_horizontally {
                    texels[row_start + (width_index - 1 - column_index)] = encoded;
                }
            }
            if symmetric_vertically {
                let mirror_row = height_index - 1 - row_index;
                if mirror_row != row_index {
                    let mirror_start = mirror_row
                        .checked_mul(width_index)
                        .ok_or(DrawError::GeometryOverflow)?;
                    texels.copy_within(row_start..row_start + width_index, mirror_start);
                }
            }
        }
        Ok(texels)
    }
}

fn as_index(value: u32) -> Result<usize, DrawError> {
    usize::try_from(value)
        .ok()
        .ok_or(DrawError::GeometryOverflow)
}

fn grid_step(device_sigma: f64) -> u32 {
    let steps = (device_sigma / SIGMAS_PER_GRID_STEP).floor();
    whole_number_at_or_below(steps, MAX_SHADOW_GRID_STEP).unwrap_or(MAX_SHADOW_GRID_STEP)
}
