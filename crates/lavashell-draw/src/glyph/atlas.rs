// SPDX-License-Identifier: GPL-3.0-only
use super::{AtlasMaskKey, GlyphMask, GlyphMaskKey, GlyphMaskPixels};
use crate::FramesInFlight;
use crate::fast_hash::FastHashBuilder;
use lavashell_enum_values::enum_with_values;
use lavashell_error_chain::next_step::{NamesNextStep, NextStep};
use std::collections::{BTreeMap, HashMap};
use std::ops::Bound;
use unsubmitted::UnsubmittedChanges;

mod consolidation;
mod pages;
mod sizing;
mod unsubmitted;
mod working_set;

use pages::{Cell, FormatPages};
use sizing::page_bytes;

const SIDE_HOLDING_MANY_GLYPHS: u32 = 512;

enum_with_values! {
    #[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
    pub enum AtlasFormat {
        R8,
        Rgba8,
        Rgba8Srgb,
        R16F,
        Rgba16F,
    }

    pub const ALL;
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct AtlasSlot {
    pub format: AtlasFormat,
    pub page: usize,
    pub page_side: u32,
    pub left: u32,
    pub top: u32,
    pub width: u32,
    pub height: u32,
    pub mask_left: i32,
    pub mask_top: i32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AtlasPlacement {
    Uploaded(AtlasSlot),
    Resident(AtlasSlot),
    LargerThanAPage,
}

pub trait GlyphAtlasHost {
    fn largest_image_side(&self) -> u32;

    fn frames_in_flight(&self) -> FramesInFlight;

    fn spare_memory_bytes(&self) -> Option<u64>;
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
#[error(
    "the {masks_in_frame} glyph masks of one frame fill all {pages} atlas pages of the surface, \
     and the device has {spare_memory_bytes} bytes spare for another page of {page_bytes}"
)]
pub struct GlyphAtlasFull {
    pub format: AtlasFormat,
    pub pages: usize,
    pub masks_in_frame: usize,
    pub page_bytes: u64,
    pub spare_memory_bytes: u64,
}

#[derive(Debug)]
pub struct GlyphAtlas {
    largest_page_side: u32,
    frames: FramesInFlight,
    last_submitted: Option<u64>,
    spare_memory_bytes: Option<u64>,
    pages: HashMap<AtlasFormat, FormatPages>,
    slots: HashMap<AtlasMaskKey, usize, FastHashBuilder>,
    residents: Vec<Option<ResidentEntry>>,
    free_residents: Vec<usize>,
    by_last_use: HashMap<AtlasFormat, BTreeMap<UseOrder, UsedCell>>,
    consolidated_side: HashMap<AtlasFormat, u32>,
    kept_pages: HashMap<AtlasFormat, Vec<bool>>,
    unsubmitted: UnsubmittedChanges,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
struct UseOrder {
    last_used: u64,
    page: usize,
    top: u32,
    left: u32,
}

#[derive(Clone, Copy, Debug)]
struct UsedCell {
    resident: usize,
    room: [u32; 2],
}

#[derive(Clone, Debug)]
struct ResidentEntry {
    key: AtlasMaskKey,
    mask: ResidentMask,
}

#[derive(Clone, Copy, Debug)]
struct ResidentMask {
    slot: AtlasSlot,
    room: [u32; 2],
    last_used: u64,
}

impl ResidentMask {
    const fn use_order(&self) -> UseOrder {
        UseOrder {
            last_used: self.last_used,
            page: self.slot.page,
            top: self.slot.top,
            left: self.slot.left,
        }
    }
}

impl AtlasFormat {
    #[must_use]
    pub const fn of(pixels: &GlyphMaskPixels) -> Self {
        match pixels {
            GlyphMaskPixels::R8(_) => Self::R8,
            GlyphMaskPixels::Rgba8(_) => Self::Rgba8,
            GlyphMaskPixels::Rgba8Srgb(_) => Self::Rgba8Srgb,
            GlyphMaskPixels::R16F(_) => Self::R16F,
            GlyphMaskPixels::Rgba16F(_) => Self::Rgba16F,
        }
    }

    const fn bytes_per_pixel(self) -> u64 {
        match self {
            Self::R8 => 1,
            Self::Rgba8 | Self::Rgba8Srgb => 4,
            Self::R16F => 2,
            Self::Rgba16F => 8,
        }
    }
}

impl NamesNextStep for GlyphAtlasFull {
    fn next_step(&self) -> NextStep {
        NextStep::ChangeTheScene
    }
}

impl GlyphAtlas {
    #[must_use]
    pub fn new(host: &dyn GlyphAtlasHost) -> Self {
        Self {
            largest_page_side: host.largest_image_side(),
            frames: host.frames_in_flight(),
            last_submitted: None,
            spare_memory_bytes: host.spare_memory_bytes(),
            pages: HashMap::new(),
            slots: HashMap::with_hasher(FastHashBuilder::new()),
            residents: Vec::new(),
            free_residents: Vec::new(),
            by_last_use: HashMap::new(),
            consolidated_side: HashMap::new(),
            kept_pages: HashMap::new(),
            unsubmitted: UnsubmittedChanges::default(),
        }
    }

    #[must_use]
    pub const fn largest_page_side(&self) -> u32 {
        self.largest_page_side
    }

    #[must_use]
    pub fn page_count(&self, format: AtlasFormat) -> usize {
        self.pages
            .get(&format)
            .map_or(0, |pages| pages.pages.iter().flatten().count())
    }

    #[must_use]
    pub fn page_side(&self, format: AtlasFormat, page: usize) -> Option<u32> {
        let pages = self.pages.get(&format)?;
        pages.pages.get(page)?.as_ref().map(|page| page.side)
    }

    pub fn start_frame(&mut self, host: &dyn GlyphAtlasHost) {
        self.undo_unsubmitted_changes();
        self.trim_trailing_free_residents();
        self.frames = host.frames_in_flight();
        self.spare_memory_bytes = host.spare_memory_bytes();
        if self
            .last_submitted
            .is_some_and(|submitted| self.frames.drawing() > submitted)
        {
            self.consolidate_fragmented_pages();
        }
    }

    pub fn commit_frame(&mut self) {
        self.unsubmitted.commit_into(&mut self.free_residents);
        self.last_submitted = Some(self.frames.drawing());
        self.drop_pages_outside_the_working_set();
        self.trim_trailing_free_residents();
        for format in AtlasFormat::ALL {
            if self.page_count(format) <= 1 {
                self.consolidated_side.retain(|&kept, _| kept != format);
            }
        }
    }

    #[must_use]
    pub fn contains_mask(&self, key: &AtlasMaskKey) -> bool {
        self.slots.contains_key(key)
    }

    pub fn try_place_all_optional<'mask>(
        &mut self,
        existing: impl IntoIterator<Item = &'mask AtlasMaskKey>,
        masks: impl IntoIterator<Item = (AtlasMaskKey, &'mask GlyphMask)>,
    ) -> Option<Vec<(AtlasMaskKey, AtlasPlacement)>> {
        let earlier = std::mem::take(&mut self.unsubmitted);
        for key in existing {
            if self.resident_mask(key).is_none() {
                self.undo_unsubmitted_changes();
                self.unsubmitted = earlier;
                return None;
            }
        }
        let spare_before = self.spare_memory_bytes;
        let mut placed = Vec::new();
        for (key, mask) in masks {
            let Some(placement) = self.try_place_optional(key.clone(), mask) else {
                self.undo_unsubmitted_changes();
                self.unsubmitted = earlier;
                self.spare_memory_bytes = spare_before;
                return None;
            };
            placed.push((key, placement));
        }
        let own = std::mem::replace(&mut self.unsubmitted, earlier);
        self.unsubmitted.merge_later(own);
        Some(placed)
    }

    pub fn resident(&mut self, key: &GlyphMaskKey) -> Option<AtlasSlot> {
        self.resident_mask(&AtlasMaskKey::Glyph(*key))
    }

    pub fn resident_mask(&mut self, key: &AtlasMaskKey) -> Option<AtlasSlot> {
        let drawing = self.frames.drawing();
        let resident_index = *self.slots.get(key)?;
        let entry = self.residents.get_mut(resident_index)?.as_mut()?;
        if entry.mask.last_used != drawing {
            self.unsubmitted
                .record_touch(resident_index, entry.mask.last_used);
            entry.mask.last_used = drawing;
        }
        Some(entry.mask.slot)
    }

    pub fn place(
        &mut self,
        key: GlyphMaskKey,
        mask: &GlyphMask,
    ) -> Result<AtlasPlacement, GlyphAtlasFull> {
        let key = AtlasMaskKey::Glyph(key);
        if let Some(slot) = self.resident_mask(&key) {
            return Ok(AtlasPlacement::Resident(slot));
        }
        let (width, height) = (mask.extent().width(), mask.extent().height());
        if width > self.largest_page_side || height > self.largest_page_side {
            return Ok(AtlasPlacement::LargerThanAPage);
        }
        let format = AtlasFormat::of(mask.pixels());
        self.keep_pages_before_change(format);
        let cell = if let Some(cell) = self.existing_or_idle_cell(format, width, height) {
            cell
        } else {
            let side = self
                .new_page_side_within(format, width, height, self.spare_memory_bytes)
                .ok_or_else(|| {
                    self.full(
                        format,
                        width.max(height),
                        self.spare_memory_bytes.unwrap_or(0),
                    )
                })?;
            self.allocate_new_page(format, side, width, height)
        };
        Ok(AtlasPlacement::Uploaded(
            self.record_placement(key, format, cell, mask),
        ))
    }

    pub fn try_place_optional(
        &mut self,
        key: AtlasMaskKey,
        mask: &GlyphMask,
    ) -> Option<AtlasPlacement> {
        if let Some(slot) = self.resident_mask(&key) {
            return Some(AtlasPlacement::Resident(slot));
        }
        let (width, height) = (mask.extent().width(), mask.extent().height());
        if width > self.largest_page_side || height > self.largest_page_side {
            return None;
        }
        let format = AtlasFormat::of(mask.pixels());
        self.keep_pages_before_change(format);
        let cell = if let Some(cell) = self.existing_or_idle_cell(format, width, height) {
            cell
        } else {
            let side = self.optional_page_side(format, width, height)?;
            self.allocate_new_page(format, side, width, height)
        };
        Some(AtlasPlacement::Uploaded(
            self.record_placement(key, format, cell, mask),
        ))
    }

    fn existing_or_idle_cell(
        &mut self,
        format: AtlasFormat,
        width: u32,
        height: u32,
    ) -> Option<Cell> {
        (self.pages.get_mut(&format))
            .and_then(|pages| pages.cell(width, height))
            .or_else(|| self.idle_cell(format, width, height))
    }

    fn allocate_new_page(
        &mut self,
        format: AtlasFormat,
        side: u32,
        width: u32,
        height: u32,
    ) -> Cell {
        if let Some(spare_memory_bytes) = &mut self.spare_memory_bytes {
            *spare_memory_bytes -= page_bytes(side, format);
        }
        self.pages
            .entry(format)
            .or_default()
            .new_page(side, width, height)
    }

    fn allocate_resident_index(&mut self) -> usize {
        if let Some(index) = self.free_residents.pop() {
            return index;
        }
        let index = self.residents.len();
        self.residents.push(None);
        index
    }

    fn record_placement(
        &mut self,
        key: AtlasMaskKey,
        format: AtlasFormat,
        cell: Cell,
        mask: &GlyphMask,
    ) -> AtlasSlot {
        let slot = AtlasSlot {
            format,
            page: cell.page,
            page_side: cell.page_side,
            left: cell.left,
            top: cell.top,
            width: mask.extent().width(),
            height: mask.extent().height(),
            mask_left: mask.left(),
            mask_top: mask.top(),
        };
        let resident = ResidentMask {
            slot,
            room: cell.room,
            last_used: self.frames.drawing(),
        };
        let resident_index = self.allocate_resident_index();
        self.residents[resident_index] = Some(ResidentEntry {
            key: key.clone(),
            mask: resident,
        });
        self.by_last_use.entry(format).or_default().extend([(
            resident.use_order(),
            UsedCell {
                resident: resident_index,
                room: cell.room,
            },
        )]);
        self.unsubmitted.record_placement(&key);
        self.slots.extend([(key, resident_index)]);
        slot
    }

    fn idle_cell(&mut self, format: AtlasFormat, width: u32, height: u32) -> Option<Cell> {
        let frames = self.frames;
        let by_use = self.by_last_use.get_mut(&format)?;
        let mut cursor = Bound::Unbounded;
        let (order, resident_index) = loop {
            let (&order, &used) = by_use.range((cursor, Bound::Unbounded)).next()?;
            if frames.may_still_read(order.last_used) {
                return None;
            }
            let Some(entry) = self.residents.get(used.resident).and_then(Option::as_ref) else {
                assert!(
                    self.residents
                        .get(used.resident)
                        .is_some_and(Option::is_some)
                );
                return None;
            };
            if entry.mask.last_used != order.last_used {
                let new_order = entry.mask.use_order();
                assert!(by_use.remove(&order).is_some());
                by_use.extend([(new_order, used)]);
                continue;
            }
            if used.room[0] >= width && used.room[1] >= height {
                break (order, used.resident);
            }
            cursor = Bound::Excluded(order);
        };
        let Some(entry) = self
            .residents
            .get_mut(resident_index)
            .and_then(Option::take)
        else {
            assert!(
                self.residents
                    .get(resident_index)
                    .is_some_and(Option::is_some)
            );
            return None;
        };
        assert!(by_use.remove(&order).is_some());
        assert_eq!(self.slots.remove(&entry.key), Some(resident_index));
        let resident = entry.mask;
        self.unsubmitted
            .record_eviction(entry.key, resident_index, resident);
        Some(Cell {
            page: resident.slot.page,
            page_side: resident.slot.page_side,
            left: resident.slot.left,
            top: resident.slot.top,
            room: resident.room,
        })
    }

    fn full(
        &self,
        format: AtlasFormat,
        smallest_page_side: u32,
        spare_memory_bytes: u64,
    ) -> GlyphAtlasFull {
        GlyphAtlasFull {
            format,
            pages: self.page_count(format),
            masks_in_frame: (self.residents.iter().flatten())
                .filter(|entry| entry.mask.last_used == self.frames.drawing())
                .count(),
            page_bytes: page_bytes(smallest_page_side, format),
            spare_memory_bytes,
        }
    }
}

#[cfg(test)]
mod tests;
