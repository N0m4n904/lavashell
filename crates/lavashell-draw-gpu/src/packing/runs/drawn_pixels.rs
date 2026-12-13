// SPDX-License-Identifier: GPL-3.0-only
use crate::error::{CountedValue, GpuDrawError};
use cell_grid::CellGrid;
use lavashell_draw::PixelExtent;
use pixel_box::PixelBoxQuery;
pub(super) use pixel_box::{PassPixelBoxes, PixelBox, common_pixels};
use std::num::NonZeroU32;

mod cell_grid;
mod pixel_box;

#[cfg(test)]
mod test_support;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct CellSide {
    shift: u32,
}

#[derive(Clone, Copy, Debug)]
pub(super) struct RunQueryBounds {
    after: Option<usize>,
    stop_at: usize,
}

#[derive(Debug, Default)]
pub(super) struct DrawnPixels {
    drawn: Vec<(PixelBox, usize)>,
    all_bounds: Option<PixelBox>,
    max_run: Option<usize>,
    grid: Option<CellGrid>,
}

fn too_many() -> GpuDrawError {
    GpuDrawError::TooLarge {
        value: CountedValue::DrawnPixelCells,
    }
}

impl CellSide {
    fn from_power_of_two(side: NonZeroU32) -> Option<Self> {
        side.is_power_of_two().then_some(Self {
            shift: side.trailing_zeros(),
        })
    }

    fn get(self) -> u32 {
        1_u32 << self.shift
    }

    fn mask(self) -> u32 {
        self.get() - 1
    }

    fn doubled(self) -> Option<Self> {
        let next = self.shift + 1;
        (next < u32::BITS).then_some(Self { shift: next })
    }

    fn div_floor(self, value: u32) -> u32 {
        value >> self.shift
    }

    fn div_ceil(self, value: u32) -> u32 {
        (value >> self.shift) + u32::from(value & self.mask() != 0)
    }
}

impl RunQueryBounds {
    pub(super) const fn at_least(run: usize) -> Self {
        Self {
            after: run.checked_sub(1),
            stop_at: run,
        }
    }

    pub(super) const fn between(first: usize, last: usize) -> Self {
        Self {
            after: Some(first),
            stop_at: last.saturating_add(1),
        }
    }
}

pub(super) fn finest_cell_side(
    drawn_in_the_pass: &[PixelBox],
    extent: PixelExtent,
    sides: &mut Vec<NonZeroU32>,
) -> Result<CellSide, GpuDrawError> {
    sides.clear();
    let mut pixels_drawn = 0_u64;
    for &pixels in drawn_in_the_pass {
        sides.extend(NonZeroU32::new(pixels.longest_side()));
        pixels_drawn = pixels_drawn
            .checked_add(pixels.pixel_count())
            .ok_or_else(too_many)?;
    }
    let middle = sides.len() / 2;
    let median_side = if sides.is_empty() {
        NonZeroU32::MIN
    } else {
        *sides.select_nth_unstable(middle).1
    };
    let cells = |side: CellSide| {
        u64::from(side.div_ceil(extent.width())) * u64::from(side.div_ceil(extent.height()))
    };
    let longest = extent.width().max(extent.height());
    let first_side = median_side
        .checked_next_power_of_two()
        .and_then(CellSide::from_power_of_two);
    std::iter::successors(first_side, |side| side.doubled())
        .find(|&side| side.get() >= longest || cells(side) <= pixels_drawn)
        .ok_or_else(too_many)
}

impl DrawnPixels {
    pub(super) fn add(&mut self, pixels: PixelBox, run: usize) {
        self.drawn.push((pixels, run));
        self.all_bounds = Some(match self.all_bounds {
            Some(bounds) => bounds.union(pixels),
            None => pixels,
        });
        self.max_run = self.max_run.max(Some(run));
    }

    pub(super) fn last_run_over(
        &mut self,
        boxes: &[PixelBox],
        extent: PixelExtent,
        finest_cell_side: CellSide,
        bounds: RunQueryBounds,
    ) -> Result<Option<usize>, GpuDrawError> {
        let Some(query) = PixelBoxQuery::from_boxes(boxes) else {
            return Ok(None);
        };
        let Some(all_bounds) = self.all_bounds else {
            return Ok(None);
        };
        if self.max_run <= bounds.after {
            return Ok(None);
        }
        if !all_bounds.overlaps(query.union()) {
            return Ok(None);
        }
        if let &[(pixels, run)] = self.drawn.as_slice() {
            return Ok(query
                .boxes()
                .iter()
                .any(|&box_query| pixels.overlaps(box_query))
                .then_some(run));
        }
        let grid = match &mut self.grid {
            Some(grid) if grid.extent() == extent => {
                grid.ensure_finest(finest_cell_side)?;
                grid
            }
            unfit => unfit.insert(CellGrid::new(extent, finest_cell_side)?),
        };
        grid.sync_from(&self.drawn)?;
        Ok(grid.last_run_over_many(query, bounds))
    }

    pub(super) fn clear(&mut self) {
        self.drawn.clear();
        self.all_bounds = None;
        self.max_run = None;
        if let Some(grid) = &mut self.grid {
            grid.clear();
        }
    }
}

#[cfg(test)]
mod tests;
