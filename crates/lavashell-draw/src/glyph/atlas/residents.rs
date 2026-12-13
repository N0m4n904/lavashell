// SPDX-License-Identifier: GPL-3.0-only
use super::{AtlasMaskKey, AtlasSlot, GlyphAtlas, UnsubmittedChanges};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ResidentHandle {
    index: usize,
    version: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(super) struct UseOrder {
    pub(super) last_used: u64,
    pub(super) page: usize,
    pub(super) top: u32,
    pub(super) left: u32,
}

#[derive(Clone, Copy, Debug)]
pub(super) struct UsedCell {
    pub(super) resident: usize,
    pub(super) room: [u32; 2],
}

#[derive(Clone, Debug)]
pub(super) struct ResidentEntry {
    pub(super) key: AtlasMaskKey,
    pub(super) version: u64,
    pub(super) mask: ResidentMask,
}

#[derive(Clone, Copy, Debug)]
pub(super) struct ResidentMask {
    pub(super) slot: AtlasSlot,
    pub(super) room: [u32; 2],
    pub(super) last_used: u64,
}

impl ResidentMask {
    pub(super) const fn use_order(&self) -> UseOrder {
        UseOrder {
            last_used: self.last_used,
            page: self.slot.page,
            top: self.slot.top,
            left: self.slot.left,
        }
    }
}

fn touch_resident_entry(
    entry: &mut ResidentEntry,
    index: usize,
    drawing: u64,
    unsubmitted: &mut UnsubmittedChanges,
) -> AtlasSlot {
    if entry.mask.last_used != drawing {
        unsubmitted.record_touch(index, entry.mask.last_used);
        entry.mask.last_used = drawing;
    }
    entry.mask.slot
}

impl GlyphAtlas {
    pub fn resident_mask(&mut self, key: &AtlasMaskKey) -> Option<AtlasSlot> {
        self.resident_mask_handle(key).map(|(_, slot)| slot)
    }

    pub fn resident_mask_handle(
        &mut self,
        key: &AtlasMaskKey,
    ) -> Option<(ResidentHandle, AtlasSlot)> {
        let index = *self.slots.get(key)?;
        let entry = self.residents.get_mut(index)?.as_mut()?;
        let slot = touch_resident_entry(entry, index, self.frames.drawing(), &mut self.unsubmitted);
        Some((
            ResidentHandle {
                index,
                version: entry.version,
            },
            slot,
        ))
    }

    pub fn touch_resident(&mut self, handle: ResidentHandle) -> Option<AtlasSlot> {
        let entry = self.residents.get_mut(handle.index)?.as_mut()?;
        if entry.version != handle.version {
            return None;
        }
        Some(touch_resident_entry(
            entry,
            handle.index,
            self.frames.drawing(),
            &mut self.unsubmitted,
        ))
    }
}
