// SPDX-License-Identifier: GPL-3.0-only
use super::rasterize_path_rows;
use crate::DrawError;
use crate::path::{FillRule, FlatSegment};
use crate::shape::PathShape;
use std::sync::Arc;

const EXACT_TOLERANCE: f64 = 1e-9;

fn polygon_segments(points: &[[f64; 2]]) -> Result<Vec<FlatSegment>, DrawError> {
    let mut segments = Vec::with_capacity(points.len());
    for index in 0..points.len() {
        let start = points[index];
        let end = points[(index + 1) % points.len()];
        segments.push(FlatSegment::new(start, end)?);
    }
    Ok(segments)
}

#[test]
fn rasterize_path_rows_clips_out_of_bounds_edges_to_target_extent() -> Result<(), DrawError> {
    let (min_x, min_y, max_x, max_y) = (-4.5, -2.5, 8.25, 9.75);
    let segments = polygon_segments(&[
        [min_x, min_y],
        [max_x, min_y],
        [max_x, max_y],
        [min_x, max_y],
    ])?;
    for rule in FillRule::ALL {
        let shape = PathShape::of_segments(Arc::from(segments.as_slice()), rule)?
            .ok_or(DrawError::GeometryOverflow)?;
        let (width, height) = (12_u32, 12_u32);
        let mut row_index = 0_u32;
        rasterize_path_rows(&shape, width, height, |row| {
            let y0 = f64::from(row_index);
            let dy = (y0 + 1.0).min(max_y) - y0.max(min_y);
            let y_cover = dy.max(0.0);
            for (column, &actual) in row.iter().enumerate() {
                let x = u32::try_from(column).map_err(|_overflow| DrawError::GeometryOverflow)?;
                let x0 = f64::from(x);
                let dx = (x0 + 1.0).min(max_x) - x0.max(min_x);
                let expected = dx.max(0.0) * y_cover;
                assert!(
                    (actual - expected).abs() <= EXACT_TOLERANCE,
                    "{rule:?} at ({x}, {row_index}): actual={actual} expected={expected}"
                );
            }
            row_index += 1;
            Ok(())
        })?;
        assert_eq!(row_index, height);
    }
    Ok(())
}
