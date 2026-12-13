// SPDX-License-Identifier: GPL-3.0-only
use super::*;
use crate::packing::drawn_quads::DrawnQuads;
use lavashell_draw::{DrawError, PixelRange, PixelRect};
use std::num::TryFromIntError;

#[derive(Debug, thiserror::Error)]
enum GridTestFailure {
    #[error(transparent)]
    Backend(#[from] GpuDrawError),
    #[error(transparent)]
    Draw(#[from] DrawError),
    #[error("a test value is outside the integer range of the type it is converted to")]
    IntegerRange(#[from] TryFromIntError),
    #[error("test cell side {0} is not a power of two")]
    NonPowerOfTwoSide(u32),
    #[error("expected an initialized cell grid")]
    MissingGrid,
}

const UNBOUNDED: RunQueryBounds = RunQueryBounds {
    after: None,
    stop_at: usize::MAX,
};

fn boxes_of(rects: &[PixelRect], extent: PixelExtent) -> Vec<PixelBox> {
    rects
        .iter()
        .filter_map(|&rect| PixelBox::from_rect(rect, extent))
        .collect()
}

fn add_rect(drawn: &mut DrawnPixels, rect: PixelRect, extent: PixelExtent, run: usize) {
    if let Some(pixels) = PixelBox::from_rect(rect, extent) {
        drawn.add(pixels, run);
    }
}

fn finest_side(
    drawn_in_the_pass: &[PixelRect],
    extent: PixelExtent,
) -> Result<CellSide, GpuDrawError> {
    let mut sides = Vec::new();
    let boxes = boxes_of(drawn_in_the_pass, extent);
    finest_cell_side(&boxes, extent, &mut sides)
}

fn query_many(
    drawn: &mut DrawnPixels,
    rects: &[PixelRect],
    extent: PixelExtent,
    side: CellSide,
    bounds: RunQueryBounds,
) -> Result<Option<usize>, GpuDrawError> {
    let boxes = boxes_of(rects, extent);
    drawn.last_run_over(&boxes, extent, side, bounds)
}

fn query(
    drawn: &mut DrawnPixels,
    rect: PixelRect,
    extent: PixelExtent,
    side: CellSide,
) -> Result<Option<usize>, GpuDrawError> {
    query_many(drawn, &[rect], extent, side, UNBOUNDED)
}

fn rect_at(left: u32, top: u32, width: u32, height: u32) -> Result<PixelRect, DrawError> {
    let [left, top, width, height] = [left, top, width, height].map(f64::from);
    PixelRect::from_edges(left, top, left + width, top + height)
}

fn square(left: u32, top: u32, side: u32) -> Result<PixelRect, DrawError> {
    rect_at(left, top, side, side)
}

fn squares_in_a_row(count: u32, side: u32, gap: u32) -> Result<Vec<PixelRect>, DrawError> {
    (0..count)
        .map(|at| square(at * (side + gap), at % 7 * side, side))
        .collect()
}

fn cells_at(extent: PixelExtent, side: CellSide) -> u64 {
    u64::from(side.div_ceil(extent.width())) * u64::from(side.div_ceil(extent.height()))
}

fn grid_of(drawn: &DrawnPixels) -> Result<&CellGrid, GridTestFailure> {
    drawn.grid.as_ref().ok_or(GridTestFailure::MissingGrid)
}

fn pixels_of(rects: &[PixelRect], extent: PixelExtent) -> Result<u64, GridTestFailure> {
    (rects.iter())
        .filter_map(|rect| rect.pixel_range(extent))
        .try_fold(0, |sum, pixels| {
            Ok(sum + u64::try_from(pixels.pixel_count())?)
        })
}

#[test]
fn the_finest_cells_of_a_pass_of_one_pixel_pieces_on_a_large_surface_are_no_more_than_the_pixels_drawn()
-> Result<(), GridTestFailure> {
    let extent = PixelExtent::new(7680, 4320)?;
    let drawn = squares_in_a_row(1000, 1, 6)?;
    let side = finest_side(&drawn, extent)?;
    assert!(
        side.get().is_power_of_two(),
        "{} is no power of two",
        side.get()
    );
    assert!(cells_at(extent, side) <= pixels_of(&drawn, extent)?);
    Ok(())
}

#[test]
fn passes_of_pieces_of_similar_sides_take_one_finest_cell_side() -> Result<(), GridTestFailure> {
    let extent = PixelExtent::new(1920, 1080)?;
    let smaller = finest_side(&squares_in_a_row(120, 9, 4)?, extent)?;
    let larger = finest_side(&squares_in_a_row(120, 13, 2)?, extent)?;
    assert_eq!(smaller, larger);
    assert!(
        smaller.get() >= 13,
        "cells of side {} are smaller than the pieces",
        smaller.get()
    );
    Ok(())
}

#[test]
fn the_finest_cells_of_a_pass_without_a_pixel_drawn_cover_the_surface_in_one_cell()
-> Result<(), GridTestFailure> {
    let extent = PixelExtent::new(300, 200)?;
    let side = finest_side(&[square(400, 0, 10)?], extent)?;
    assert_eq!(cells_at(extent, side), 1);
    Ok(())
}

fn cell_side(side: u32) -> Result<CellSide, GridTestFailure> {
    NonZeroU32::new(side)
        .and_then(CellSide::from_power_of_two)
        .ok_or(GridTestFailure::NonPowerOfTwoSide(side))
}

#[test]
fn a_grid_built_for_a_smaller_surface_finds_the_run_over_pixels_beyond_it()
-> Result<(), GridTestFailure> {
    let mut drawn = DrawnPixels::default();
    let small = PixelExtent::new(64, 64)?;
    add_rect(&mut drawn, square(0, 0, 10)?, small, 0);
    assert_eq!(
        query(&mut drawn, square(5, 5, 10)?, small, cell_side(16)?)?,
        Some(0)
    );
    drawn.clear();
    let wide = PixelExtent::new(4000, 40)?;
    add_rect(&mut drawn, square(3000, 20, 10)?, wide, 1);
    assert_eq!(
        query(&mut drawn, square(3005, 25, 10)?, wide, cell_side(16)?)?,
        Some(1)
    );
    assert_eq!(
        query(&mut drawn, square(5, 5, 10)?, wide, cell_side(16)?)?,
        None
    );
    Ok(())
}

#[test]
fn a_grid_rebuilt_for_coarser_cells_finds_the_run_over_a_pixel() -> Result<(), GridTestFailure> {
    let extent = PixelExtent::new(512, 512)?;
    let mut drawn = DrawnPixels::default();
    add_rect(&mut drawn, square(100, 100, 2)?, extent, 0);
    assert_eq!(
        query(&mut drawn, square(101, 101, 2)?, extent, cell_side(2)?)?,
        Some(0)
    );
    drawn.clear();
    add_rect(&mut drawn, square(200, 200, 60)?, extent, 1);
    add_rect(&mut drawn, square(300, 300, 2)?, extent, 2);
    assert_eq!(
        query(&mut drawn, square(250, 250, 2)?, extent, cell_side(64)?)?,
        Some(1)
    );
    assert_eq!(
        query(&mut drawn, square(100, 100, 2)?, extent, cell_side(64)?)?,
        None
    );
    Ok(())
}

#[test]
fn a_cleared_grid_finds_no_run_over_pixels_drawn_before_it_was_cleared()
-> Result<(), GridTestFailure> {
    let extent = PixelExtent::new(1024, 64)?;
    let mut drawn = DrawnPixels::default();
    let pieces = squares_in_a_row(100, 2, 8)?;
    for (run, &piece) in pieces.iter().enumerate() {
        add_rect(&mut drawn, piece, extent, run);
    }
    let across_the_row = PixelRect::from_edges(0.0, 0.0, 1024.0, 64.0)?;
    assert_eq!(
        query(&mut drawn, across_the_row, extent, cell_side(2)?)?,
        Some(99)
    );
    drawn.clear();
    add_rect(&mut drawn, square(500, 30, 2)?, extent, 0);
    assert_eq!(
        query(&mut drawn, across_the_row, extent, cell_side(2)?)?,
        Some(0)
    );
    drawn.clear();
    assert_eq!(
        query(&mut drawn, across_the_row, extent, cell_side(2)?)?,
        None
    );
    Ok(())
}

#[test]
fn drawn_quads_rejects_hollow_middle_overlap_and_detects_strip_overlap()
-> Result<(), GridTestFailure> {
    let extent = PixelExtent::new(256, 256)?;
    let ring = DrawnQuads::from_slice(&[
        PixelRect::from_edges(10.0, 10.0, 110.0, 20.0)?,
        PixelRect::from_edges(10.0, 100.0, 110.0, 110.0)?,
        PixelRect::from_edges(10.0, 20.0, 20.0, 100.0)?,
        PixelRect::from_edges(100.0, 20.0, 110.0, 100.0)?,
    ]);
    let mut drawn = DrawnPixels::default();
    for &strip in ring.as_slice() {
        add_rect(&mut drawn, strip, extent, 0);
    }
    let middle = PixelRect::from_edges(30.0, 30.0, 90.0, 90.0)?;
    let edge = PixelRect::from_edges(15.0, 30.0, 50.0, 90.0)?;
    let outside = PixelRect::from_edges(120.0, 10.0, 140.0, 40.0)?;
    assert_eq!(query(&mut drawn, middle, extent, cell_side(16)?)?, None);
    assert_eq!(query(&mut drawn, edge, extent, cell_side(16)?)?, Some(0));
    assert_eq!(query(&mut drawn, outside, extent, cell_side(16)?)?, None);
    Ok(())
}

struct XorShift64(u64);

impl XorShift64 {
    fn next_u64(&mut self) -> u64 {
        let mut value = self.0;
        value ^= value << 13;
        value ^= value >> 7;
        value ^= value << 17;
        self.0 = value;
        value
    }

    fn next_u32_below(&mut self, upper: u32) -> Result<u32, TryFromIntError> {
        u32::try_from(self.next_u64() % u64::from(upper))
    }

    fn next_usize_below(&mut self, upper: usize) -> Result<usize, TryFromIntError> {
        usize::try_from(self.next_u64() % u64::try_from(upper)?)
    }
}

fn linear_last_run_over(
    drawn: &[(PixelRect, usize)],
    rect: PixelRect,
    extent: PixelExtent,
) -> Option<usize> {
    let query = rect.pixel_range(extent)?;
    drawn
        .iter()
        .filter_map(|&(piece, run)| {
            let pixels = piece.pixel_range(extent)?;
            common_pixels(&pixels, &query).is_some().then_some(run)
        })
        .max()
}

#[test]
fn out_of_order_run_insertions_into_the_same_cell_return_the_maximum_overlapping_run()
-> Result<(), GridTestFailure> {
    let extent = PixelExtent::new(128, 128)?;
    let mut drawn = DrawnPixels::default();
    add_rect(&mut drawn, square(0, 0, 4)?, extent, 10);
    add_rect(&mut drawn, square(2, 2, 4)?, extent, 3);
    add_rect(&mut drawn, square(6, 6, 4)?, extent, 0);
    add_rect(&mut drawn, square(6, 6, 4)?, extent, 7);
    add_rect(&mut drawn, square(6, 6, 4)?, extent, 2);
    add_rect(&mut drawn, square(40, 40, 4)?, extent, 0);

    let side = cell_side(16)?;
    assert_eq!(query(&mut drawn, square(0, 0, 2)?, extent, side)?, Some(10));
    assert_eq!(query(&mut drawn, square(3, 3, 2)?, extent, side)?, Some(10));
    assert_eq!(query(&mut drawn, square(6, 6, 2)?, extent, side)?, Some(7));
    assert_eq!(query(&mut drawn, square(11, 11, 2)?, extent, side)?, None);
    assert_eq!(
        query(&mut drawn, square(40, 40, 2)?, extent, side)?,
        Some(0)
    );
    Ok(())
}

#[test]
fn multi_level_coarse_and_fine_queries_prune_without_missing_higher_runs()
-> Result<(), GridTestFailure> {
    let extent = PixelExtent::new(512, 512)?;
    let side = cell_side(4)?;
    let mut drawn = DrawnPixels::default();
    add_rect(&mut drawn, square(0, 0, 128)?, extent, 5);
    add_rect(&mut drawn, square(10, 10, 4)?, extent, 2);
    assert_eq!(
        query(&mut drawn, square(10, 10, 4)?, extent, side)?,
        Some(5)
    );

    add_rect(&mut drawn, square(20, 20, 4)?, extent, 9);
    add_rect(&mut drawn, square(200, 10, 4)?, extent, 12);
    add_rect(&mut drawn, square(200, 100, 4)?, extent, 4);
    assert_eq!(
        query(&mut drawn, square(10, 10, 4)?, extent, side)?,
        Some(5)
    );
    assert_eq!(
        query(&mut drawn, square(20, 20, 4)?, extent, side)?,
        Some(9)
    );
    assert_eq!(query(&mut drawn, square(250, 250, 4)?, extent, side)?, None);
    assert_eq!(
        query(&mut drawn, rect_at(196, 0, 16, 128)?, extent, side)?,
        Some(12)
    );
    Ok(())
}

#[test]
fn cell_side_rejects_non_power_of_two_values_and_multi_word_rows_match_linear_scan()
-> Result<(), GridTestFailure> {
    for invalid in [3, 6, 10, u32::MAX] {
        assert_eq!(
            CellSide::from_power_of_two(NonZeroU32::try_from(invalid)?),
            None
        );
    }
    let max_power_of_two = cell_side(1_u32 << 31)?;
    assert_eq!(max_power_of_two.doubled(), None);
    assert_eq!(cell_side(1)?.div_ceil(u32::MAX), u32::MAX);
    assert_eq!(cell_side(2)?.div_ceil(u32::MAX), 1_u32 << 31);
    assert_eq!(max_power_of_two.div_ceil(u32::MAX), 2);

    let extent = PixelExtent::new(400, 32)?;
    let mut expected = Vec::new();
    let mut drawn = DrawnPixels::default();
    for step in 0..40_u32 {
        let piece = rect_at(step * 10, (step % 4) * 7, 5, 6)?;
        let run = usize::try_from((step * 13) % 29)?;
        add_rect(&mut drawn, piece, extent, run);
        expected.push((piece, run));
    }
    for side_value in [1, 2, 4, 8, 16] {
        let side = cell_side(side_value)?;
        for start in [0_u32, 60, 126, 190, 250, 330] {
            let query_rect = rect_at(start, 0, 140, 32)?;
            assert_eq!(
                query(&mut drawn, query_rect, extent, side)?,
                linear_last_run_over(&expected, query_rect, extent)
            );
        }
    }
    Ok(())
}

#[test]
fn randomized_out_of_order_inserts_queries_and_clears_match_linear_scan()
-> Result<(), GridTestFailure> {
    let mut rng = XorShift64(0x9e37_79b9_7f4a_7c15);
    let max_sides = [3, 16, 64, 180];
    let configs = [
        (PixelExtent::new(256, 128)?, cell_side(2)?),
        (PixelExtent::new(512, 256)?, cell_side(4)?),
        (PixelExtent::new(300, 200)?, cell_side(8)?),
    ];
    let mut drawn = DrawnPixels::default();
    let mut expected = Vec::new();

    for (extent, side) in configs {
        for pass in 0..6_u32 {
            drawn.clear();
            expected.clear();
            let piece_count = if pass % 2 == 0 { 120 } else { 12 };
            for step in 0..piece_count {
                let max_side = max_sides[rng.next_usize_below(max_sides.len())?];
                let left = rng.next_u32_below(extent.width() + 20)?;
                let top = rng.next_u32_below(extent.height() + 20)?;
                let width = rng.next_u32_below(max_side)? + 1;
                let height = rng.next_u32_below(max_side)? + 1;
                let piece = rect_at(left, top, width, height)?;
                let run = rng.next_usize_below(64)?;
                add_rect(&mut drawn, piece, extent, run);
                expected.push((piece, run));

                if step % 4 == 0 {
                    let q_left = rng.next_u32_below(extent.width() + 10)?;
                    let q_top = rng.next_u32_below(extent.height() + 10)?;
                    let q_width = rng.next_u32_below(96)? + 1;
                    let q_height = rng.next_u32_below(96)? + 1;
                    let query_rect = rect_at(q_left, q_top, q_width, q_height)?;
                    assert_eq!(
                        query(&mut drawn, query_rect, extent, side)?,
                        linear_last_run_over(&expected, query_rect, extent)
                    );
                }
            }
            for query_step in 0..40_u32 {
                let span = (query_step % 4 + 1) * 32;
                let q_left = rng.next_u32_below(extent.width() + 10)?;
                let q_top = rng.next_u32_below(extent.height() + 10)?;
                let q_width = rng.next_u32_below(span)? + 1;
                let q_height = rng.next_u32_below(span)? + 1;
                let query_rect = rect_at(q_left, q_top, q_width, q_height)?;
                assert_eq!(
                    query(&mut drawn, query_rect, extent, side)?,
                    linear_last_run_over(&expected, query_rect, extent)
                );
            }
        }
    }
    Ok(())
}

mod bounded;
mod reuse_and_pruning;
