// SPDX-License-Identifier: GPL-3.0-only
use crate::error::{CountedValue, GpuDrawError};
use lavashell_draw::{PixelExtent, PixelRange, PixelRect, widen_u32_to_usize};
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
    start_level: usize,
    links: Vec<CellLink>,
    added: usize,
}

#[derive(Debug)]
struct GridLevel {
    cell_side: CellSide,
    columns: usize,
    words_per_row: u32,
    max_run: Option<usize>,
    occupied: Vec<u64>,
    touched_words: Vec<u32>,
    heads: Vec<Option<LinkId>>,
}

#[derive(Clone, Copy, Debug)]
struct LinkId(NonZeroU32);

#[derive(Clone, Copy, Debug)]
struct PixelBox {
    left: u32,
    right: u32,
    top: u32,
    bottom: u32,
}

#[derive(Clone, Copy, Debug)]
struct CellLink {
    pixels: PixelBox,
    next: Option<LinkId>,
    run: usize,
    tail_max_run: usize,
}

#[derive(Clone, Copy, Debug)]
struct CellSlot {
    cell: usize,
    word: u32,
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

fn too_many() -> GpuDrawError {
    GpuDrawError::TooLarge {
        value: CountedValue::DrawnPixelCells,
    }
}

impl PixelBox {
    const fn from_range(pixels: &PixelRange) -> Self {
        Self {
            left: pixels.columns.start,
            right: pixels.columns.end,
            top: pixels.rows.start,
            bottom: pixels.rows.end,
        }
    }

    fn longest_side(self) -> u32 {
        let width = self.right.saturating_sub(self.left);
        let height = self.bottom.saturating_sub(self.top);
        width.max(height)
    }

    const fn overlaps(self, other: Self) -> bool {
        self.left < other.right
            && other.left < self.right
            && self.top < other.bottom
            && other.top < self.bottom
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
        sides.extend(NonZeroU32::new(
            PixelBox::from_range(&pixels).longest_side(),
        ));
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

fn level_holding(levels: &[GridLevel], pixels: PixelBox) -> usize {
    let needed_shift = pixels.longest_side().saturating_sub(1).bit_width();
    let offset = needed_shift.saturating_sub(levels[0].cell_side.shift);
    widen_u32_to_usize(offset).min(levels.len() - 1)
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

    const fn link(self) -> usize {
        widen_u32_to_usize(self.0.get() - 1)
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
            Some(grid) if grid.extent == extent => {
                grid.ensure_finest(finest_cell_side)?;
                grid
            }
            unfit => unfit.insert(CellGrid::new(extent, finest_cell_side)?),
        };
        for &(rect, run) in &self.drawn[grid.added..] {
            if let Some(pixels) = rect.pixel_range(extent) {
                grid.insert(PixelBox::from_range(&pixels), run)?;
            }
        }
        grid.added = self.drawn.len();
        let mut last = None;
        for pixels in ranges {
            let query_box = PixelBox::from_range(&pixels);
            if let Some(run) = grid.last_run_over(query_box, bounds) {
                last = Some(run);
                if run >= bounds.stop_at {
                    return Ok(last);
                }
                bounds.after = Some(run);
            }
        }
        Ok(last)
    }

    pub(super) fn clear(&mut self) {
        self.drawn.clear();
        if let Some(grid) = &mut self.grid {
            grid.clear();
        }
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
            start_level: 0,
            links: Vec::new(),
            added: 0,
        })
    }

    fn ensure_finest(&mut self, finest_cell_side: CellSide) -> Result<(), GpuDrawError> {
        let existing_finest = self.levels[0].cell_side;
        if finest_cell_side.shift < existing_finest.shift {
            let mut extra = std::iter::successors(Some(finest_cell_side), |side| {
                side.doubled()
                    .filter(|next| next.shift < existing_finest.shift)
            })
            .map(|cell_side| GridLevel::new(self.extent, cell_side))
            .collect::<Result<Vec<_>, _>>()?;
            extra.append(&mut self.levels);
            self.levels = extra;
            self.start_level = 0;
        } else {
            let requested = widen_u32_to_usize(finest_cell_side.shift - existing_finest.shift)
                .min(self.levels.len() - 1);
            self.start_level = if self.added == 0 {
                requested
            } else {
                self.start_level.min(requested)
            };
        }
        Ok(())
    }

    fn insert(&mut self, pixels: PixelBox, run: usize) -> Result<(), GpuDrawError> {
        let active = &mut self.levels[self.start_level..];
        let holding = level_holding(active, pixels);
        let level = &mut active[holding];
        let (rows, columns) = level.cells_of(pixels);
        level.max_run = level.max_run.max(Some(run));
        for row in rows {
            let row_cell = widen_u32_to_usize(row) * level.columns;
            let row_word = row * level.words_per_row;
            for column in columns.clone() {
                let link = LinkId::of(self.links.len())?;
                let slot = CellSlot {
                    cell: row_cell + widen_u32_to_usize(column),
                    word: row_word + (column >> WORD_SHIFT),
                    bit: 1_u64 << (widen_u32_to_usize(column) & WORD_MASK),
                };
                let next = level.link_cell(slot, link);
                let tail_max_run =
                    next.map_or(run, |prev| self.links[prev.link()].tail_max_run.max(run));
                self.links.push(CellLink {
                    pixels,
                    next,
                    run,
                    tail_max_run,
                });
            }
        }
        Ok(())
    }

    fn last_run_over(&self, pixels: PixelBox, bounds: RunQueryBounds) -> Option<usize> {
        let mut best = None;
        let mut threshold = bounds.after;
        for level in self.levels[self.start_level..].iter().rev() {
            if level.max_run <= threshold {
                continue;
            }
            let (rows, columns) = level.cells_of(pixels);
            let (col_start, col_end) = (
                widen_u32_to_usize(columns.start),
                widen_u32_to_usize(columns.end),
            );
            let words = (col_start >> WORD_SHIFT)..col_end.div_ceil(WORD_BITS);
            let words_per_row = widen_u32_to_usize(level.words_per_row);
            'level: for row in widen_u32_to_usize(rows.start)..widen_u32_to_usize(rows.end) {
                let row_word = row * words_per_row;
                let row_cell = row * level.columns;
                for word_at in words.clone() {
                    let first = word_at << WORD_SHIFT;
                    let within =
                        bits_below(col_end - first) & !bits_below(col_start.saturating_sub(first));
                    let mut word = level.occupied[row_word + word_at] & within;
                    if word == 0 {
                        continue;
                    }
                    let word_cell = row_cell + first;
                    while word != 0 {
                        let cell = word_cell + widen_u32_to_usize(word.trailing_zeros());
                        word &= word - 1;
                        let mut link = level.heads[cell];
                        while let Some(id) = link {
                            let entry = self.links[id.link()];
                            if threshold.is_some_and(|min| entry.tail_max_run <= min) {
                                break;
                            }
                            link = entry.next;
                            if threshold.is_some_and(|min| entry.run <= min) {
                                continue;
                            }
                            if entry.pixels.overlaps(pixels) {
                                best = Some(entry.run);
                                threshold = best;
                                if entry.run >= bounds.stop_at {
                                    return best;
                                }
                                if level.max_run <= threshold {
                                    break 'level;
                                }
                                if entry.run == entry.tail_max_run {
                                    break;
                                }
                            }
                        }
                    }
                }
            }
        }
        best
    }

    fn clear(&mut self) {
        for level in &mut self.levels {
            if level.max_run.take().is_some() {
                for word in level.touched_words.drain(..) {
                    level.occupied[widen_u32_to_usize(word)] = 0;
                }
            }
        }
        self.links.clear();
        self.added = 0;
    }
}

impl GridLevel {
    fn new(extent: PixelExtent, cell_side: CellSide) -> Result<Self, GpuDrawError> {
        let columns_u32 = cell_side.div_ceil(extent.width());
        let rows_u32 = cell_side.div_ceil(extent.height());
        let words_per_row = columns_u32.div_ceil(u64::BITS);
        let word_count =
            widen_u32_to_usize(words_per_row.checked_mul(rows_u32).ok_or_else(too_many)?);
        let columns = widen_u32_to_usize(columns_u32);
        let rows = widen_u32_to_usize(rows_u32);
        let cell_count = columns.checked_mul(rows).ok_or_else(too_many)?;
        Ok(Self {
            cell_side,
            columns,
            words_per_row,
            max_run: None,
            occupied: vec![0; word_count],
            touched_words: Vec::new(),
            heads: vec![None; cell_count],
        })
    }

    fn cells_of(&self, pixels: PixelBox) -> (Range<u32>, Range<u32>) {
        let rows = self.cell_side.div_floor(pixels.top)..self.cell_side.div_ceil(pixels.bottom);
        let columns = self.cell_side.div_floor(pixels.left)..self.cell_side.div_ceil(pixels.right);
        (rows, columns)
    }

    fn link_cell(&mut self, slot: CellSlot, link: LinkId) -> Option<LinkId> {
        let word = &mut self.occupied[widen_u32_to_usize(slot.word)];
        let previous = *word;
        let earlier = if previous & slot.bit == 0 {
            if previous == 0 {
                self.touched_words.push(slot.word);
            }
            *word = previous | slot.bit;
            None
        } else {
            self.heads[slot.cell]
        };
        self.heads[slot.cell] = Some(link);
        earlier
    }
}

#[cfg(test)]
mod tests;
