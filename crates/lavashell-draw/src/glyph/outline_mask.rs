// SPDX-License-Identifier: GPL-3.0-only
use super::path_raster::rasterize_path_rows;
use super::{GlyphMask, GlyphMaskKind, GlyphMaskPixels, coverage_byte};
use crate::DrawError;
use crate::coverage::inside_spans;
use crate::geometry::{AffineTransform, PixelExtent, pixel_at_or_above, pixel_at_or_below};
use crate::path::{FillRule, FlatSegment, PathData, flatten_path};
use crate::scalar::widen_u32_to_usize;
use crate::shape::PathShape;
use std::sync::Arc;

impl GlyphMask {
    pub fn of_outline(
        outline: &PathData,
        rule: FillRule,
        kind: GlyphMaskKind,
    ) -> Result<Option<Self>, DrawError> {
        let columns = kind.columns_per_pixel();
        let widening = f64::from(columns);
        let widened = flatten_path(outline, AffineTransform::scale(widening, 1.0)?)?;
        let Some(widened) = PathShape::of_segments(widened.into(), rule)? else {
            return Ok(None);
        };
        let bounds = widened.bounds();
        let left = pixel_at_or_below(bounds.min_x() / widening)?;
        let top = pixel_at_or_below(bounds.min_y())?;
        let width = pixel_count(left, pixel_at_or_above(bounds.max_x() / widening)?)?;
        let height = pixel_count(top, pixel_at_or_above(bounds.max_y())?)?;
        if width == 0 || height == 0 {
            return Ok(None);
        }
        let extent = PixelExtent::new(width, height)?;
        let shift = [f64::from(left) * widening, f64::from(top)];
        let local: Arc<[FlatSegment]> = (widened.segments().iter())
            .map(|segment| {
                let [start, end] =
                    [segment.start(), segment.end()].map(|[x, y]| [x - shift[0], y - shift[1]]);
                FlatSegment::new(start, end)
            })
            .collect::<Result<_, _>>()?;
        let Some(local) = PathShape::of_segments(local, rule)? else {
            return Ok(None);
        };
        let pixels = match kind {
            GlyphMaskKind::Aliased => GlyphMaskPixels::R8(centres_inside(extent, &local, rule)),
            GlyphMaskKind::Grayscale => GlyphMaskPixels::R8(grayscale(extent, &local)?),
            GlyphMaskKind::SubpixelRgb => {
                GlyphMaskPixels::Rgba8(subpixels(extent, &local, columns, |thirds| thirds)?)
            }
            GlyphMaskKind::SubpixelBgr => GlyphMaskPixels::Rgba8(subpixels(
                extent,
                &local,
                columns,
                |[left, middle, right]| [right, middle, left],
            )?),
        };
        Self::new(left, top, extent, pixels).map(Some)
    }
}

fn grayscale(extent: PixelExtent, outline: &PathShape) -> Result<Vec<u8>, DrawError> {
    let mut pixels = Vec::with_capacity(extent.pixel_count());
    rasterize_path_rows(outline, extent.width(), extent.height(), |row| {
        for &coverage in row {
            pixels.push(coverage_byte(coverage)?);
        }
        Ok(())
    })?;
    Ok(pixels)
}

fn centres_inside(extent: PixelExtent, outline: &PathShape, rule: FillRule) -> Vec<u8> {
    (0..extent.height())
        .flat_map(|y| {
            let spans = inside_spans(outline.segments(), rule, f64::from(y) + 0.5);
            (0..extent.width()).map(move |x| {
                let centre = f64::from(x) + 0.5;
                let inside = (spans.iter()).any(|&(left, right)| left < centre && centre <= right);
                if inside { u8::MAX } else { 0 }
            })
        })
        .collect()
}

fn subpixels(
    extent: PixelExtent,
    outline: &PathShape,
    columns: u8,
    order: impl Fn([f64; 3]) -> [f64; 3],
) -> Result<Vec<[u8; 4]>, DrawError> {
    let widened_width = extent
        .width()
        .checked_mul(u32::from(columns))
        .ok_or(DrawError::GeometryOverflow)?;
    let column_count = usize::from(columns);
    if column_count == 0 {
        return Err(DrawError::GeometryOverflow);
    }
    let mut pixels = Vec::with_capacity(extent.pixel_count());
    let divisor = f64::from(columns);
    rasterize_path_rows(outline, widened_width, extent.height(), |row| {
        let chunks = row.chunks_exact(column_count);
        if !chunks.remainder().is_empty() {
            return Err(DrawError::PixelBufferLength {
                expected: widen_u32_to_usize(widened_width),
                actual: row.len(),
            });
        }
        for chunk in chunks {
            let thirds = <[f64; 3]>::try_from(chunk).map_err(|_wrong_columns| {
                DrawError::PixelBufferLength {
                    expected: 3,
                    actual: chunk.len(),
                }
            })?;
            let [red, green, blue] = order(thirds).map(coverage_byte);
            let whole = coverage_byte(thirds.iter().sum::<f64>() / divisor);
            pixels.push([red?, green?, blue?, whole?]);
        }
        Ok(())
    })?;
    Ok(pixels)
}

fn pixel_count(start: i32, end: i32) -> Result<u32, DrawError> {
    u32::try_from(i64::from(end) - i64::from(start))
        .map_err(|_end_before_start| DrawError::GeometryOverflow)
}

#[cfg(test)]
mod tests;
