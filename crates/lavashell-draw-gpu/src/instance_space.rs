// SPDX-License-Identifier: GPL-3.0-only
use crate::error::{CountedValue, GpuDrawError};
use crate::packing::{HEADER_RECORDS, PackedLeaf};
use lavashell_draw::{FastHashBuilder, PlannedLeaf, ResidentLeafId};
use lavashell_draw_shaders::records::PlacementRecord;
use std::collections::HashMap;
use std::ops::Range;
use std::sync::Arc;

const EMPTY_PLACEMENT_RECORD: PlacementRecord = PlacementRecord {
    offset: [0; 4],
    clips: [0; 4],
    clip_bounds: [0.0; 4],
};

#[derive(Clone, Copy, Debug)]
pub(crate) struct LeafHeaderRecords {
    records: [PlacementRecord; HEADER_RECORDS],
    len: usize,
}

impl LeafHeaderRecords {
    pub(crate) const EMPTY: Self = Self {
        records: [EMPTY_PLACEMENT_RECORD; HEADER_RECORDS],
        len: 0,
    };

    pub(crate) fn try_push(&mut self, record: PlacementRecord) -> Result<(), GpuDrawError> {
        let slot = self
            .records
            .get_mut(self.len)
            .ok_or(GpuDrawError::TooLarge {
                value: CountedValue::RecordEntries,
            })?;
        *slot = record;
        self.len += 1;
        Ok(())
    }

    pub(crate) fn as_slice(&self) -> &[PlacementRecord] {
        &self.records[..self.len]
    }
}

impl PartialEq for LeafHeaderRecords {
    fn eq(&self, other: &Self) -> bool {
        self.as_slice() == other.as_slice()
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub(crate) struct LeafKey {
    pub(crate) resident_id: ResidentLeafId,
    pub(crate) occurrence: usize,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum RetentionState {
    Active,
    MissedOnce,
}

pub(crate) struct ResidentLeaf<Sampling> {
    pub(crate) blocks: Range<usize>,
    pub(crate) header: LeafHeaderRecords,
    pub(crate) packed: Arc<PackedLeaf<Sampling>>,
    body_written_in: Option<u64>,
    retention: RetentionState,
}

enum LeafUndo<Sampling> {
    Entry {
        key: LeafKey,
        previous: Option<ResidentLeaf<Sampling>>,
    },
    Header {
        key: LeafKey,
        header: LeafHeaderRecords,
        body_written_in: Option<u64>,
    },
    Retention {
        key: LeafKey,
        retention: RetentionState,
    },
}

pub struct InstanceSpace<Sampling, Buffer> {
    submitted_buffer: Buffer,
    drawing_buffer: Buffer,
    leaves: HashMap<LeafKey, ResidentLeaf<Sampling>, FastHashBuilder>,
    free: Vec<Range<usize>>,
    end: usize,
    undo_leaves: Vec<LeafUndo<Sampling>>,
    saved_layout: Option<(Vec<Range<usize>>, usize)>,
    occurrences: HashMap<ResidentLeafId, usize, FastHashBuilder>,
    released_scratch: Vec<Range<usize>>,
    keys_scratch: Vec<LeafKey>,
    in_frame: bool,
}

impl<Sampling> ResidentLeaf<Sampling> {
    pub(crate) const fn with_body(
        blocks: Range<usize>,
        header: LeafHeaderRecords,
        packed: Arc<PackedLeaf<Sampling>>,
        body_written_in: Option<u64>,
    ) -> Self {
        Self {
            blocks,
            header,
            packed,
            body_written_in,
            retention: RetentionState::Active,
        }
    }

    pub(crate) const fn next_body_written_in(&self, body_kept: bool, frame: u64) -> Option<u64> {
        if !body_kept || self.body_written_in.is_none() {
            Some(frame)
        } else {
            self.body_written_in
        }
    }

    pub(crate) fn body_written_before(&self, frame: u64) -> bool {
        self.body_written_in.is_some_and(|written| written < frame)
    }

    pub(crate) const fn body_written_in(&self) -> Option<u64> {
        self.body_written_in
    }

    pub(crate) fn same_packed(&self, packed: &Arc<PackedLeaf<Sampling>>) -> bool {
        Arc::ptr_eq(&self.packed, packed)
    }
}

impl<Sampling, Buffer: Clone> InstanceSpace<Sampling, Buffer> {
    pub fn new(buffer: Buffer) -> Self {
        let hasher = FastHashBuilder::new();
        Self {
            submitted_buffer: buffer.clone(),
            drawing_buffer: buffer,
            leaves: HashMap::with_hasher(hasher),
            free: Vec::new(),
            end: 0,
            undo_leaves: Vec::new(),
            saved_layout: None,
            occurrences: HashMap::with_hasher(hasher),
            released_scratch: Vec::new(),
            keys_scratch: Vec::new(),
            in_frame: false,
        }
    }

    pub fn start_frame(&mut self) {
        if self.in_frame {
            self.rollback_frame();
        }
        self.in_frame = true;
    }

    pub fn commit_frame(&mut self) {
        self.submitted_buffer.clone_from(&self.drawing_buffer);
        self.undo_leaves.clear();
        self.saved_layout = None;
        self.in_frame = false;
    }

    fn rollback_frame(&mut self) {
        for undo in self.undo_leaves.drain(..).rev() {
            match undo {
                LeafUndo::Entry {
                    key,
                    previous: Some(leaf),
                } => {
                    self.leaves.extend([(key, leaf)]);
                }
                LeafUndo::Entry {
                    key,
                    previous: None,
                } => {
                    drop(self.leaves.remove(&key));
                }
                LeafUndo::Header {
                    key,
                    header,
                    body_written_in,
                } => {
                    if let Some(leaf) = self.leaves.get_mut(&key) {
                        leaf.header = header;
                        leaf.body_written_in = body_written_in;
                    }
                }
                LeafUndo::Retention { key, retention } => {
                    if let Some(leaf) = self.leaves.get_mut(&key) {
                        leaf.retention = retention;
                    }
                }
            }
        }
        if let Some((free, end)) = self.saved_layout.take() {
            self.free = free;
            self.end = end;
        }
        self.drawing_buffer.clone_from(&self.submitted_buffer);
    }

    fn save_layout_for_rollback(&mut self) {
        if self.in_frame && self.saved_layout.is_none() {
            self.saved_layout = Some((self.free.clone(), self.end));
        }
    }

    pub(crate) const fn end(&self) -> usize {
        self.end
    }

    pub(crate) fn take_leaf_keys(&mut self) -> Vec<LeafKey> {
        let mut keys = std::mem::take(&mut self.keys_scratch);
        keys.clear();
        keys
    }

    pub(crate) fn return_leaf_keys(&mut self, mut keys: Vec<LeafKey>) {
        keys.clear();
        self.keys_scratch = keys;
    }

    pub(crate) fn keep_planned_leaves(&mut self, leaves: &[PlannedLeaf], keys: &mut Vec<LeafKey>) {
        keys.clear();
        self.occurrences.clear();
        for leaf in leaves {
            let resident_id = leaf.resident_id();
            let occurrence = if let Some(count) = self.occurrences.get_mut(resident_id) {
                let current = *count;
                *count += 1;
                current
            } else {
                self.occurrences.extend([(resident_id.clone(), 1)]);
                0
            };
            keys.push(LeafKey {
                resident_id: resident_id.clone(),
                occurrence,
            });
        }
        self.released_scratch.clear();
        let occurrences = &self.occurrences;
        let in_frame = self.in_frame;
        let undo_leaves = &mut self.undo_leaves;
        let evicted: Vec<_> = self
            .leaves
            .extract_if(|key, leaf| {
                let present = occurrences
                    .get(&key.resident_id)
                    .is_some_and(|&count| key.occurrence < count);
                if present {
                    if leaf.retention != RetentionState::Active {
                        if in_frame {
                            undo_leaves.push(LeafUndo::Retention {
                                key: key.clone(),
                                retention: leaf.retention,
                            });
                        }
                        leaf.retention = RetentionState::Active;
                    }
                    false
                } else {
                    match leaf.retention {
                        RetentionState::Active => {
                            if in_frame {
                                undo_leaves.push(LeafUndo::Retention {
                                    key: key.clone(),
                                    retention: RetentionState::Active,
                                });
                            }
                            leaf.retention = RetentionState::MissedOnce;
                            false
                        }
                        RetentionState::MissedOnce => true,
                    }
                }
            })
            .collect();
        for (key, leaf) in evicted {
            self.released_scratch.push(leaf.blocks.clone());
            if in_frame {
                self.undo_leaves.push(LeafUndo::Entry {
                    key,
                    previous: Some(leaf),
                });
            }
        }
        self.occurrences.clear();
        let mut released = std::mem::take(&mut self.released_scratch);
        for blocks in released.drain(..) {
            self.release(blocks);
        }
        self.released_scratch = released;
    }

    pub(crate) fn leaf(&self, key: &LeafKey) -> Option<&ResidentLeaf<Sampling>> {
        self.leaves.get(key)
    }

    pub(crate) fn update_leaf_header(
        &mut self,
        key: LeafKey,
        header: LeafHeaderRecords,
        body_written_in: Option<u64>,
    ) {
        if let Some(leaf) = self.leaves.get_mut(&key) {
            let old_header = std::mem::replace(&mut leaf.header, header);
            let old_written = std::mem::replace(&mut leaf.body_written_in, body_written_in);
            if self.in_frame {
                self.undo_leaves.push(LeafUndo::Header {
                    key,
                    header: old_header,
                    body_written_in: old_written,
                });
            }
        }
    }

    pub(crate) fn hold_leaf(&mut self, key: LeafKey, leaf: ResidentLeaf<Sampling>) {
        let previous = self.leaves.insert(key.clone(), leaf);
        if self.in_frame {
            self.undo_leaves.push(LeafUndo::Entry { key, previous });
        }
    }

    pub(crate) fn preferred_block(&self) -> usize {
        self.free
            .iter()
            .max_by_key(|hole| hole.len())
            .map_or(self.end, |hole| hole.start)
    }

    pub(crate) fn allocate_preferring(&mut self, preferred: usize, blocks: usize) -> usize {
        if let Some(at) = self
            .free
            .iter()
            .position(|hole| hole.start == preferred && hole.len() >= blocks)
        {
            self.save_layout_for_rollback();
            self.free[at].start += blocks;
            self.free.retain(|hole| !hole.is_empty());
            return preferred;
        }
        self.allocate(blocks)
    }

    pub(crate) fn allocate(&mut self, blocks: usize) -> usize {
        self.save_layout_for_rollback();
        let Some(at) = self.free.iter().position(|hole| hole.len() >= blocks) else {
            let start = self.end;
            self.end += blocks;
            return start;
        };
        let start = self.free[at].start;
        self.free[at].start += blocks;
        self.free.retain(|hole| !hole.is_empty());
        start
    }

    pub(crate) fn release(&mut self, blocks: Range<usize>) {
        self.save_layout_for_rollback();
        let at = self.free.partition_point(|hole| hole.start < blocks.start);
        self.free.insert(at, blocks);
        self.free.dedup_by(|later, earlier| {
            let adjacent = earlier.end == later.start;
            if adjacent {
                earlier.end = later.end;
            }
            adjacent
        });
        if let Some(last) = self.free.pop_if(|hole| hole.end == self.end) {
            self.end = last.start;
        }
    }

    pub const fn drawing_buffer(&mut self) -> &mut Buffer {
        &mut self.drawing_buffer
    }
}

#[cfg(test)]
mod tests;
