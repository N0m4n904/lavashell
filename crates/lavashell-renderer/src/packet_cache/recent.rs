// SPDX-License-Identifier: GPL-3.0-only
use super::RetainedEntry;
use super::content::{RecentCommands, RecentPacketKey};
use crate::bridge::LeafPlacement;
use lavashell_core::scene::DrawCommand;
use lavashell_draw::FrameCache;

struct RecentPacketEntry {
    commands: RecentCommands,
    entry: RetainedEntry,
}

#[derive(Default)]
pub(super) struct RecentPackets {
    buckets: FrameCache<RecentPacketKey, Vec<RecentPacketEntry>>,
    this_frame_non_empty: bool,
    last_frame_non_empty: bool,
}

impl RecentPackets {
    pub(super) fn start_frame(&mut self) {
        self.buckets.start_frame();
        self.last_frame_non_empty = self.this_frame_non_empty;
        self.this_frame_non_empty = false;
    }

    pub(super) fn insert(
        &mut self,
        key: RecentPacketKey,
        commands: RecentCommands,
        entry: RetainedEntry,
    ) {
        self.this_frame_non_empty = true;
        let item = RecentPacketEntry { commands, entry };
        match self.buckets.get_mut(&key) {
            Some(entries) => entries.push(item),
            None => self.buckets.insert(key, vec![item]),
        }
    }

    pub(super) fn take(
        &mut self,
        key: RecentPacketKey,
        wanted: &[DrawCommand],
        placement: LeafPlacement,
    ) -> Option<RetainedEntry> {
        let entries = self.buckets.get_mut(&key)?;
        let taken = entries
            .iter()
            .position(|candidate| {
                candidate.entry.recorded_scale.fits(placement)
                    && candidate.commands.slice() == wanted
            })
            .map(|index| entries.swap_remove(index).entry);
        if !entries.is_empty() {
            self.this_frame_non_empty = true;
        }
        taken
    }

    pub(super) const fn is_empty(&self) -> bool {
        !self.this_frame_non_empty && !self.last_frame_non_empty
    }
}
