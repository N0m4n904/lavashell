// SPDX-License-Identifier: GPL-3.0-only
use super::{AtlasFormat, FormatPages, GlyphAtlas, ResidentMask, UsedCell};
use crate::glyph::AtlasMaskKey;
use std::collections::HashMap;

#[derive(Debug, Default)]
pub(super) struct UnsubmittedChanges {
    touches: Vec<(AtlasMaskKey, u64)>,
    slots: HashMap<AtlasMaskKey, Option<ResidentMask>>,
    pages: HashMap<AtlasFormat, Option<FormatPages>>,
}

impl UnsubmittedChanges {
    pub(super) fn clear(&mut self) {
        self.touches.clear();
        self.slots.clear();
        self.pages.clear();
    }

    pub(super) fn record_touch(&mut self, key: &AtlasMaskKey, previous_last_used: u64) {
        self.touches.push((key.clone(), previous_last_used));
    }

    pub(super) fn merge_later(&mut self, later: Self) {
        self.touches.extend(later.touches);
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
    pub(super) fn keep_slot_before_change(&mut self, key: AtlasMaskKey) {
        if !self.unsubmitted.slots.contains_key(&key) {
            let previous = self.slots.get(&key).copied();
            self.unsubmitted.slots.extend([(key, previous)]);
        }
    }

    pub(super) fn keep_pages_before_change(&mut self, format: AtlasFormat) {
        if !self.unsubmitted.pages.contains_key(&format) {
            self.unsubmitted
                .pages
                .extend([(format, self.pages.get(&format).cloned())]);
        }
    }

    pub(super) fn undo_unsubmitted_changes(&mut self) {
        for (format, before) in self.unsubmitted.pages.drain() {
            match before {
                Some(before) => self.pages.extend([(format, before)]),
                None => drop(self.pages.remove(&format)),
            }
        }
        for (key, previous_last_used) in self.unsubmitted.touches.drain(..) {
            if let Some(resident) = self.slots.get_mut(&key) {
                let current_order = resident.use_order();
                resident.last_used = previous_last_used;
                if let Some(by_use) = self.by_last_use.get_mut(&resident.slot.format)
                    && let Some(cell) = by_use.remove(&current_order)
                {
                    by_use.extend([(resident.use_order(), cell)]);
                }
            }
        }
        for (key, before) in self.unsubmitted.slots.drain() {
            if let Some(changed) = self.slots.remove(&key)
                && let Some(by_use) = self.by_last_use.get_mut(&changed.slot.format)
            {
                drop(by_use.remove(&changed.use_order()));
            }
            if let Some(before) = before {
                let used = UsedCell {
                    key: key.clone(),
                    room: before.room,
                };
                self.by_last_use
                    .entry(before.slot.format)
                    .or_default()
                    .extend([(before.use_order(), used)]);
                self.slots.extend([(key, before)]);
            }
        }
    }
}
