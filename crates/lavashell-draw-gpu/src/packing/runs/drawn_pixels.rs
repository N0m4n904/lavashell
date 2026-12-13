// SPDX-License-Identifier: GPL-3.0-only
use crate::error::{CountedValue, GpuDrawError};
use lavashell_draw::{PixelExtent, PixelRange, PixelRect};
use std::num::NonZeroU32;
use std::ops::Range;

const WORD_SHIFT: u32 = u64::BITS.trailing_zeros();
const WORD_BITS: usize = 1_usize << WORD_SHIFT;
const WORD_MASK: usize = WORD_BITS - 1;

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
    drawn: Vec<(PixelRect, usize)>,
    grid: Option<CellGrid>,
}

#[derive(Debug)]
struct CellGrid {
    extent: PixelExtent,
    levels: Vec<GridLevel>,
    links: Vec<CellLink>,
    indexed: Vec<PixelRange>,
    added: usize,
}

#[derive(Debug)]
struct GridLevel {
    cell_side: CellSide,
    columns: usize,
    words_per_row: usize,
    max_run: Option<usize>,
    occupied: Vec<u64>,
    heads: Vec<Option<LinkId>>,
    cell_max_run: Vec<usize>,
}

#[derive(Clone, Copy, Debug)]
struct LinkId(NonZeroU32);

#[derive(Clone, Copy, Debug)]
struct CellLink {
    indexed: u32,
    next: Option<LinkId>,
    run: usize,
}

#[derive(Clone, Copy, Debug)]
struct CellSlot {
    cell: usize,
    word: usize,
    bit: u64,
}

pub(super) fn common_pixels(one: &PixelRange, other: &PixelRange) -> Option<PixelRange> {
    let common = |one: &Range<u32>, other: &Range<u32>| {
        let common = one.start.max(other.start)..one.end.min(other.end);
        (!common.is_empty()).then_some(common)
    };
    Some(PixelRange {
        columns: common(&one.columns, &other.columns)?,
        rows: common(&one.rows, &other.rows)?,
    })
}

fn share_a_pixel(one: &PixelRange, other: &PixelRange) -> bool {
    common_pixels(one, other).is_some()
}

fn index(value: u32) -> Result<usize, GpuDrawError> {
    usize::try_from(value).map_err(GpuDrawError::range(CountedValue::PixelCoordinate))
}

fn longest_side(pixels: &PixelRange) -> u32 {
    let width = pixels.columns.end.saturating_sub(pixels.columns.start);
    let height = pixels.rows.end.saturating_sub(pixels.rows.start);
    width.max(height)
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
    drawn_in_the_pass: &[PixelRect],
    extent: PixelExtent,
    sides: &mut Vec<NonZeroU32>,
) -> Result<CellSide, GpuDrawError> {
    sides.clear();
    let mut pixels_drawn = 0_u64;
    for pixels in (drawn_in_the_pass.iter()).filter_map(|rect| rect.pixel_range(extent)) {
        sides.extend(NonZeroU32::new(longest_side(&pixels)));
        pixels_drawn = (u64::try_from(pixels.pixel_count()).ok())
            .and_then(|count| pixels_drawn.checked_add(count))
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

fn level_holding(levels: &[GridLevel], pixels: &PixelRange) -> usize {
    let longest = longest_side(pixels);
    (levels.iter())
        .position(|level| level.cell_side.get() >= longest)
        .unwrap_or(levels.len() - 1)
}

fn bits_below(bit: usize) -> u64 {
    if bit < WORD_BITS {
        (1_u64 << bit) - 1
    } else {
        u64::MAX
    }
}

impl LinkId {
    fn of(link: usize) -> Result<Self, GpuDrawError> {
        (u32::try_from(link).ok())
            .and_then(|link| NonZeroU32::MIN.checked_add(link))
            .map(Self)
            .ok_or_else(too_many)
    }

    fn link(self) -> Result<usize, GpuDrawError> {
        index(self.0.get() - 1)
    }
}

impl DrawnPixels {
    pub(super) fn add(&mut self, rect: PixelRect, run: usize) {
        self.drawn.push((rect, run));
    }

    pub(super) fn last_run_over(
        &mut self,
        rects: &[PixelRect],
        extent: PixelExtent,
        finest_cell_side: CellSide,
        mut bounds: RunQueryBounds,
    ) -> Result<Option<usize>, GpuDrawError> {
        let mut ranges = rects
            .iter()
            .filter_map(|rect| rect.pixel_range(extent))
            .peekable();
        if self.drawn.is_empty() || ranges.peek().is_none() {
            return Ok(None);
        }
        let grid = match &mut self.grid {
            Some(grid) if grid.covers(extent, finest_cell_side) => grid,
            unfit => unfit.insert(CellGrid::new(extent, finest_cell_side)?),
        };
        for &(rect, run) in &self.drawn[grid.added..] {
            if let Some(pixels) = rect.pixel_range(extent) {
                grid.insert(pixels, run)?;
            }
        }
        grid.added = self.drawn.len();
        let mut last = None;
        for pixels in ranges {
            if let Some(run) = grid.last_run_over(&pixels, bounds)? {
                last = Some(run);
                if run >= bounds.stop_at {
                    return Ok(last);
                }
                bounds.after = Some(run);
            }
        }
        Ok(last)
    }

    pub(super) fn clear(&mut self) -> Result<(), GpuDrawError> {
        self.drawn.clear();
        self.grid.as_mut().map_or(Ok(()), CellGrid::clear)
    }
}

impl CellGrid {
    fn new(extent: PixelExtent, finest_cell_side: CellSide) -> Result<Self, GpuDrawError> {
        let longest = extent.width().max(extent.height());
        let levels = std::iter::successors(Some(finest_cell_side), |side| {
            (side.get() < longest).then(|| side.doubled())?
        })
        .map(|cell_side| GridLevel::new(extent, cell_side))
        .collect::<Result<_, _>>()?;
        Ok(Self {
            extent,
            levels,
            links: Vec::new(),
            indexed: Vec::new(),
            added: 0,
        })
    }

    fn covers(&self, extent: PixelExtent, finest_cell_side: CellSide) -> bool {
        let finest = self.levels.first().map(|level| level.cell_side);
        self.extent == extent && finest == Some(finest_cell_side)
    }

    fn insert(&mut self, pixels: PixelRange, run: usize) -> Result<(), GpuDrawError> {
        let holding = level_holding(&self.levels, &pixels);
        let level = &mut self.levels[holding];
        let indexed = u32::try_from(self.indexed.len())
            .ok()
            .ok_or_else(too_many)?;
        let (rows, columns) = level.cells_of(&pixels)?;
        level.max_run = level.max_run.max(Some(run));
        for row in rows {
            let row_cell = row * level.columns;
            let row_word = row * level.words_per_row;
            for column in columns.clone() {
                let link = LinkId::of(self.links.len())?;
                let slot = CellSlot {
                    cell: row_cell + column,
                    word: row_word + (column >> WORD_SHIFT),
                    bit: 1_u64 << (column & WORD_MASK),
                };
                let next = level.link_cell(slot, link, run);
                self.links.push(CellLink { indexed, next, run });
            }
        }
        self.indexed.push(pixels);
        Ok(())
    }

    fn last_run_over(
        &self,
        pixels: &PixelRange,
        bounds: RunQueryBounds,
    ) -> Result<Option<usize>, GpuDrawError> {
        let mut best = None;
        let mut threshold = bounds.after;
        for level in self.levels.iter().rev() {
            if level.max_run <= threshold {
                continue;
            }
            let (rows, columns) = level.cells_of(pixels)?;
            let words = (columns.start >> WORD_SHIFT)..columns.end.div_ceil(WORD_BITS);
            'level: for row in rows {
                let row_word = row * level.words_per_row;
                let row_cell = row * level.columns;
                for word_at in words.clone() {
                    let first = word_at << WORD_SHIFT;
                    let within = bits_below(columns.end - first)
                        & !bits_below(columns.start.saturating_sub(first));
                    let mut word = level.occupied[row_word + word_at] & within;
                    if word == 0 {
                        continue;
                    }
                    let word_cell = row_cell + first;
                    while word != 0 {
                        let cell = word_cell + index(word.trailing_zeros())?;
                        word &= word - 1;
                        let cell_max = level.cell_max_run[cell];
                        if threshold.is_some_and(|min| cell_max <= min) {
                            continue;
                        }
                        let mut link = level.heads[cell];
                        while let Some(id) = link {
                            let CellLink { indexed, next, run } = self.links[id.link()?];
                            link = next;
                            if threshold.is_some_and(|min| run <= min) {
                                continue;
                            }
                            if share_a_pixel(&self.indexed[index(indexed)?], pixels) {
                                best = Some(run);
                                threshold = best;
                                if run >= bounds.stop_at {
                                    return Ok(best);
                                }
                                if level.max_run <= threshold {
                                    break 'level;
                                }
                                if run == cell_max {
                                    break;
                                }
                            }
                        }
                    }
                }
            }
        }
        Ok(best)
    }

    fn clear(&mut self) -> Result<(), GpuDrawError> {
        let occupied_words: usize = (self.levels.iter())
            .filter(|level| level.max_run.is_some())
            .map(|level| level.occupied.len())
            .sum();
        if self.links.len() >= occupied_words {
            for level in &mut self.levels {
                if level.max_run.take().is_some() {
                    level.occupied.fill(0);
                }
            }
            self.indexed.clear();
        } else {
            for pixels in self.indexed.drain(..) {
                let holding = level_holding(&self.levels, &pixels);
                self.levels[holding].clear_cells_of(&pixels)?;
            }
            for level in &mut self.levels {
                level.max_run = None;
            }
        }
        self.links.clear();
        self.added = 0;
        Ok(())
    }
}

impl GridLevel {
    fn new(extent: PixelExtent, cell_side: CellSide) -> Result<Self, GpuDrawError> {
        let columns = cell_side.div_ceil(extent.width());
        let rows = index(cell_side.div_ceil(extent.height()))?;
        let words_per_row = index(columns.div_ceil(u64::BITS))?;
        let columns = index(columns)?;
        let cell_count = columns.checked_mul(rows).ok_or_else(too_many)?;
        let word_count = words_per_row.checked_mul(rows).ok_or_else(too_many)?;
        Ok(Self {
            cell_side,
            columns,
            words_per_row,
            max_run: None,
            occupied: vec![0; word_count],
            heads: vec![None; cell_count],
            cell_max_run: vec![0; cell_count],
        })
    }

    fn cells_of(&self, pixels: &PixelRange) -> Result<(Range<usize>, Range<usize>), GpuDrawError> {
        let rows = index(self.cell_side.div_floor(pixels.rows.start))?
            ..index(self.cell_side.div_ceil(pixels.rows.end))?;
        let columns = index(self.cell_side.div_floor(pixels.columns.start))?
            ..index(self.cell_side.div_ceil(pixels.columns.end))?;
        Ok((rows, columns))
    }

    fn link_cell(&mut self, slot: CellSlot, link: LinkId, run: usize) -> Option<LinkId> {
        let earlier = if self.occupied[slot.word] & slot.bit == 0 {
            self.occupied[slot.word] |= slot.bit;
            self.cell_max_run[slot.cell] = run;
            None
        } else {
            self.cell_max_run[slot.cell] = self.cell_max_run[slot.cell].max(run);
            self.heads[slot.cell]
        };
        self.heads[slot.cell] = Some(link);
        earlier
    }

    fn clear_cells_of(&mut self, pixels: &PixelRange) -> Result<(), GpuDrawError> {
        let (rows, columns) = self.cells_of(pixels)?;
        let words = (columns.start >> WORD_SHIFT)..columns.end.div_ceil(WORD_BITS);
        for row in rows {
            let row_word = row * self.words_per_row;
            self.occupied[row_word + words.start..row_word + words.end].fill(0);
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests;
