// SPDX-License-Identifier: GPL-3.0-only
use super::{CellSide, PixelBox, PixelBoxQuery, RunQueryBounds, too_many};
use crate::error::GpuDrawError;
use lavashell_draw::{PixelExtent, widen_u32_to_usize};
use std::num::NonZeroU32;
use std::ops::{ControlFlow, Range};

const WORD_SHIFT: u32 = u64::BITS.trailing_zeros();
const WORD_BITS: usize = 1_usize << WORD_SHIFT;
const WORD_MASK: usize = WORD_BITS - 1;

#[derive(Debug)]
pub(super) struct CellGrid {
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
    bounds: Option<PixelBox>,
    row_max_run: Vec<Option<usize>>,
    touched_rows: Vec<u32>,
    occupied: Vec<u64>,
    word_max_run: Vec<usize>,
    touched_words: Vec<u32>,
    heads: Vec<Option<LinkId>>,
}

#[derive(Clone, Copy, Debug)]
struct LinkId(NonZeroU32);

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

fn level_holding_mut(levels: &mut [GridLevel], pixels: PixelBox) -> Option<&mut GridLevel> {
    let finest_shift = levels.first()?.cell_side.shift;
    let last_index = levels.len().checked_sub(1)?;
    let needed_shift = pixels.longest_side().saturating_sub(1).bit_width();
    let offset = needed_shift.saturating_sub(finest_shift);
    let index = widen_u32_to_usize(offset).min(last_index);
    levels.get_mut(index)
}

fn bits_below(bit: usize) -> u64 {
    u32::try_from(bit)
        .ok()
        .and_then(|shift| 1_u64.checked_shl(shift))
        .map_or(u64::MAX, |high| high - 1)
}

const fn extent_box(extent: PixelExtent) -> PixelBox {
    PixelBox {
        left: 0,
        right: extent.width(),
        top: 0,
        bottom: extent.height(),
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

impl CellGrid {
    pub(super) fn new(
        extent: PixelExtent,
        finest_cell_side: CellSide,
    ) -> Result<Self, GpuDrawError> {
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

    pub(super) const fn extent(&self) -> PixelExtent {
        self.extent
    }

    pub(super) fn ensure_finest(&mut self, finest_cell_side: CellSide) -> Result<(), GpuDrawError> {
        let Some(existing_finest) = self.levels.first().map(|level| level.cell_side) else {
            return Ok(());
        };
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
            let requested =
                widen_u32_to_usize(finest_cell_side.shift.saturating_sub(existing_finest.shift))
                    .min(self.levels.len().saturating_sub(1));
            self.start_level = if self.added == 0 {
                requested
            } else {
                self.start_level.min(requested)
            };
        }
        Ok(())
    }

    pub(super) fn sync_from(&mut self, drawn: &[(PixelBox, usize)]) -> Result<(), GpuDrawError> {
        let Some(pending) = drawn.get(self.added..) else {
            return Ok(());
        };
        for &(pixels, run) in pending {
            self.insert(pixels, run)?;
            self.added = self.added.checked_add(1).ok_or_else(too_many)?;
        }
        Ok(())
    }

    fn insert(&mut self, pixels: PixelBox, run: usize) -> Result<(), GpuDrawError> {
        let Some(pixels) = pixels.intersection(extent_box(self.extent)) else {
            return Ok(());
        };
        let Some(active) = self.levels.get_mut(self.start_level..) else {
            return Ok(());
        };
        let Some(level) = level_holding_mut(active, pixels) else {
            return Ok(());
        };
        let (rows, columns) = level.cells_of(pixels);
        level.max_run = level.max_run.max(Some(run));
        level.bounds = Some(match level.bounds {
            Some(bounds) => bounds.union(pixels),
            None => pixels,
        });
        for row in rows {
            let row_index = widen_u32_to_usize(row);
            let Some(row_slot) = level.row_max_run.get_mut(row_index) else {
                break;
            };
            match row_slot {
                Some(max_run) => *max_run = (*max_run).max(run),
                slot @ None => {
                    *slot = Some(run);
                    level.touched_rows.push(row);
                }
            }
            let row_cell = row_index.checked_mul(level.columns).ok_or_else(too_many)?;
            let row_word = row.checked_mul(level.words_per_row).ok_or_else(too_many)?;
            for column in columns.clone() {
                let link = LinkId::of(self.links.len())?;
                let slot = CellSlot {
                    cell: row_cell
                        .checked_add(widen_u32_to_usize(column))
                        .ok_or_else(too_many)?,
                    word: row_word
                        .checked_add(column >> WORD_SHIFT)
                        .ok_or_else(too_many)?,
                    bit: 1_u64 << (widen_u32_to_usize(column) & WORD_MASK),
                };
                let next = level.link_cell(slot, link, run)?;
                let tail_max_run = next
                    .and_then(|prev| self.links.get(prev.link()))
                    .map_or(run, |entry| entry.tail_max_run.max(run));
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

    pub(super) fn last_run_over_many(
        &self,
        query: PixelBoxQuery<'_>,
        bounds: RunQueryBounds,
    ) -> Option<usize> {
        let mut best = None;
        let mut threshold = bounds.after;
        let active_levels = self.levels.get(self.start_level..)?;
        for level in active_levels.iter().rev() {
            if level.max_run <= threshold {
                continue;
            }
            let Some(level_bounds) = level.bounds else {
                continue;
            };
            if !level_bounds.overlaps(query.union()) {
                continue;
            }
            for &pixels in query.boxes() {
                let Some(clipped) = pixels.intersection(level_bounds) else {
                    continue;
                };
                if self
                    .query_level(level, clipped, bounds.stop_at, &mut best, &mut threshold)
                    .is_break()
                {
                    return best;
                }
                if level.max_run <= threshold {
                    break;
                }
            }
        }
        best
    }

    fn query_level(
        &self,
        level: &GridLevel,
        pixels: PixelBox,
        stop_at: usize,
        best: &mut Option<usize>,
        threshold: &mut Option<usize>,
    ) -> ControlFlow<()> {
        let (rows, columns) = level.cells_of(pixels);
        let (col_start, col_end) = (
            widen_u32_to_usize(columns.start),
            widen_u32_to_usize(columns.end),
        );
        if col_start >= col_end {
            return ControlFlow::Continue(());
        }
        let words = (col_start >> WORD_SHIFT)..col_end.div_ceil(WORD_BITS);
        let words_per_row = widen_u32_to_usize(level.words_per_row);
        'level: for row in widen_u32_to_usize(rows.start)..widen_u32_to_usize(rows.end) {
            let Some(&row_max) = level.row_max_run.get(row) else {
                break;
            };
            if row_max <= *threshold {
                continue;
            }
            let Some(row_word) = row.checked_mul(words_per_row) else {
                break;
            };
            let Some(row_cell) = row.checked_mul(level.columns) else {
                break;
            };
            for word_at in words.clone() {
                let Some(first) = word_at.checked_shl(WORD_SHIFT) else {
                    break;
                };
                let within = bits_below(col_end.saturating_sub(first))
                    & !bits_below(col_start.saturating_sub(first));
                let Some(word_index) = row_word.checked_add(word_at) else {
                    break;
                };
                let Some(&occupied_word) = level.occupied.get(word_index) else {
                    break;
                };
                let mut word = occupied_word & within;
                if word == 0 {
                    continue;
                }
                let Some(&word_max) = level.word_max_run.get(word_index) else {
                    break;
                };
                if threshold.is_some_and(|min| word_max <= min) {
                    continue;
                }
                let Some(word_cell) = row_cell.checked_add(first) else {
                    break;
                };
                'word: while word != 0 {
                    let Some(cell) =
                        word_cell.checked_add(widen_u32_to_usize(word.trailing_zeros()))
                    else {
                        break;
                    };
                    word &= word - 1;
                    let mut link = level.heads.get(cell).copied().flatten();
                    while let Some(id) = link {
                        let Some(&entry) = self.links.get(id.link()) else {
                            break;
                        };
                        if threshold.is_some_and(|min| entry.tail_max_run <= min) {
                            break;
                        }
                        link = entry.next;
                        if threshold.is_some_and(|min| entry.run <= min) {
                            continue;
                        }
                        if entry.pixels.overlaps(pixels) {
                            *best = Some(entry.run);
                            *threshold = *best;
                            if entry.run >= stop_at {
                                return ControlFlow::Break(());
                            }
                            if level.max_run <= *threshold {
                                break 'level;
                            }
                            if row_max <= *threshold {
                                continue 'level;
                            }
                            if word_max <= entry.run {
                                break 'word;
                            }
                            if entry.run == entry.tail_max_run {
                                break;
                            }
                        }
                    }
                }
            }
        }
        ControlFlow::Continue(())
    }

    pub(super) fn clear(&mut self) {
        for level in &mut self.levels {
            if level.max_run.take().is_some() {
                level.bounds = None;
                for row in level.touched_rows.drain(..) {
                    if let Some(slot) = level.row_max_run.get_mut(widen_u32_to_usize(row)) {
                        *slot = None;
                    }
                }
                for word in level.touched_words.drain(..) {
                    if let Some(slot) = level.occupied.get_mut(widen_u32_to_usize(word)) {
                        *slot = 0;
                    }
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
            bounds: None,
            row_max_run: vec![None; rows],
            touched_rows: Vec::new(),
            occupied: vec![0; word_count],
            word_max_run: vec![0; word_count],
            touched_words: Vec::new(),
            heads: vec![None; cell_count],
        })
    }

    fn cells_of(&self, pixels: PixelBox) -> (Range<u32>, Range<u32>) {
        let rows = self.cell_side.div_floor(pixels.top)..self.cell_side.div_ceil(pixels.bottom);
        let columns = self.cell_side.div_floor(pixels.left)..self.cell_side.div_ceil(pixels.right);
        (rows, columns)
    }

    fn link_cell(
        &mut self,
        slot: CellSlot,
        link: LinkId,
        run: usize,
    ) -> Result<Option<LinkId>, GpuDrawError> {
        let word_index = widen_u32_to_usize(slot.word);
        let occupied = self.occupied.get_mut(word_index).ok_or_else(too_many)?;
        let word_max = self.word_max_run.get_mut(word_index).ok_or_else(too_many)?;
        let head = self.heads.get_mut(slot.cell).ok_or_else(too_many)?;
        let previous = *occupied;
        if previous == 0 {
            self.touched_words.push(slot.word);
            *word_max = run;
        } else {
            *word_max = (*word_max).max(run);
        }
        let earlier = if previous & slot.bit == 0 {
            *occupied = previous | slot.bit;
            None
        } else {
            *head
        };
        *head = Some(link);
        Ok(earlier)
    }
}

#[cfg(test)]
mod tests;
