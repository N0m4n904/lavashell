// SPDX-License-Identifier: GPL-3.0-only
use super::{AtlasFormat, FormatPages, GlyphAtlas, ResidentEntry, ResidentMask, UsedCell};
use crate::fast_hash::FastHashBuilder;
use crate::glyph::AtlasMaskKey;
use std::collections::HashMap;

#[derive(Clone, Copy, Debug)]
struct EvictedResident {
    index: usize,
    version: u64,
    mask: ResidentMask,
}

#[derive(Debug, Default)]
pub(super) struct UnsubmittedChanges {
    touches: Vec<(usize, u64)>,
    slots: HashMap<AtlasMaskKey, Option<EvictedResident>, FastHashBuilder>,
    freed_on_commit: Vec<usize>,
    pages: HashMap<AtlasFormat, Option<FormatPages>>,
}

impl UnsubmittedChanges {
    pub(super) fn is_empty(&self) -> bool {
        self.touches.is_empty()
            && self.slots.is_empty()
            && self.freed_on_commit.is_empty()
            && self.pages.is_empty()
    }
    pub(super) fn commit_into(&mut self, free_residents: &mut Vec<usize>) {
        free_residents.append(&mut self.freed_on_commit);
        self.touches.clear();
        self.slots.clear();
        self.pages.clear();
    }

    pub(super) fn record_touch(&mut self, resident_index: usize, previous_last_used: u64) {
        self.touches.push((resident_index, previous_last_used));
    }

    pub(super) fn record_placement(&mut self, key: &AtlasMaskKey) {
        if !self.slots.contains_key(key) {
            self.slots.extend([(key.clone(), None)]);
        }
    }

    pub(super) fn record_eviction(
        &mut self,
        key: AtlasMaskKey,
        resident_index: usize,
        version: u64,
        previous: ResidentMask,
    ) {
        self.freed_on_commit.push(resident_index);
        if !self.slots.contains_key(&key) {
            self.slots.extend([(
                key,
                Some(EvictedResident {
                    index: resident_index,
                    version,
                    mask: previous,
                }),
            )]);
        }
    }

    pub(super) fn merge_later(&mut self, later: Self) {
        self.touches.extend(later.touches);
        self.freed_on_commit.extend(later.freed_on_commit);
        for (key, slot) in later.slots {
            if !self.slots.contains_key(&key) {
                self.slots.extend([(key, slot)]);
            }
        }
        for (format, page) in later.pages {
            if !self.pages.contains_key(&format) {
                self.pages.extend([(format, page)]);
            }
        }
    }
}

impl GlyphAtlas {
    pub(super) fn keep_pages_before_change(&mut self, format: AtlasFormat) {
        if !self.unsubmitted.pages.contains_key(&format) {
            self.unsubmitted
                .pages
                .extend([(format, self.pages.get(&format).cloned())]);
        }
    }

    pub(super) fn undo_unsubmitted_changes(&mut self) {
        let mut changed_formats = Vec::new();
        for (format, before) in self.unsubmitted.pages.drain() {
            changed_formats.push(format);
            match before {
                Some(before) => self.pages.extend([(format, before)]),
                None => drop(self.pages.remove(&format)),
            }
        }
        for (resident_index, previous_last_used) in self.unsubmitted.touches.drain(..).rev() {
            if let Some(entry) = self
                .residents
                .get_mut(resident_index)
                .and_then(Option::as_mut)
            {
                let format = entry.mask.slot.format;
                changed_formats.push(format);
                let current_order = entry.mask.use_order();
                entry.mask.last_used = previous_last_used;
                if let Some(by_use) = self.by_last_use.get_mut(&format)
                    && let Some(cell) = by_use.remove(&current_order)
                {
                    by_use.extend([(entry.mask.use_order(), cell)]);
                }
            }
        }
        for (key, before) in self.unsubmitted.slots.drain() {
            if let Some(changed_index) = self.slots.remove(&key) {
                if let Some(changed) = self.residents.get_mut(changed_index).and_then(Option::take)
                {
                    let format = changed.mask.slot.format;
                    changed_formats.push(format);
                    if let Some(by_use) = self.by_last_use.get_mut(&format) {
                        assert!(by_use.remove(&changed.mask.use_order()).is_some());
                    }
                }
                self.free_residents.push(changed_index);
            }
            if let Some(evicted) = before {
                let format = evicted.mask.slot.format;
                changed_formats.push(format);
                let used = UsedCell {
                    resident: evicted.index,
                    room: evicted.mask.room,
                };
                self.by_last_use
                    .entry(format)
                    .or_default()
                    .extend([(evicted.mask.use_order(), used)]);
                self.residents[evicted.index] = Some(ResidentEntry {
                    key: key.clone(),
                    version: evicted.version,
                    mask: evicted.mask,
                });
                self.slots.extend([(key, evicted.index)]);
            }
        }
        self.unsubmitted.freed_on_commit.clear();
        for format in changed_formats {
            self.mark_format_changed(format);
        }
    }
}
