// SPDX-License-Identifier: GPL-3.0-only
use super::PlacedLeaf;
use crate::error::GpuDrawError;
use crate::frame_inputs::ExternalSamplingKey;
use crate::instance_space::{InstanceSpace, LeafHeaderRecords, ResidentLeaf};
use crate::packing::Packing;
use crate::packing::range::stage_word_slice;
use lavashell_draw::FramesInFlight;
use lavashell_draw_shaders::records::{BLOCK_WORDS, PlacementRecord, words_of};

impl<Sampling: ExternalSamplingKey> Packing<'_, Sampling> {
    pub(in crate::packing) fn fill_leaf_headers(
        &mut self,
        leaves: &[PlacedLeaf<Sampling>],
        headers: &mut Vec<LeafHeaderRecords>,
    ) -> Result<(), GpuDrawError> {
        headers.clear();
        headers.reserve(leaves.len());
        for leaf in leaves {
            let mut records = LeafHeaderRecords::EMPTY;
            for &placement in leaf.header.as_slice() {
                records.try_push(self.placement_record(placement)?)?;
            }
            headers.push(records);
        }
        Ok(())
    }

    pub(in crate::packing) fn stage_leaves<Buffer: Clone>(
        &mut self,
        leaves: &mut Vec<PlacedLeaf<Sampling>>,
        headers: &mut Vec<LeafHeaderRecords>,
        space: &mut InstanceSpace<Sampling, Buffer>,
        progress: FramesInFlight,
    ) -> Result<(), GpuDrawError> {
        for (leaf, header) in leaves.drain(..).zip(headers.drain(..)) {
            let PlacedLeaf {
                key,
                blocks,
                packed,
                reused_in_place,
                ..
            } = leaf;
            let at = blocks.start * BLOCK_WORDS;
            let (staged, writes) = (&mut self.data.staged_bytes, &mut self.data.space_writes);
            if reused_in_place && let Some(resident) = space.leaf(&key) {
                let same_arc = resident.same_packed(&packed);
                let body_kept = same_arc || resident.packed.range.body_eq(&packed.range);
                if body_kept && resident.body_written_before(progress.first_unfinished()) {
                    let resident_header = resident.header;
                    let header_changed = resident_header != header;
                    let body_written_in = resident.body_written_in();
                    let moved = (header.as_slice().iter().enumerate()).filter(|(slot, record)| {
                        resident_header.as_slice().get(*slot) != Some(record)
                    });
                    for (slot, record) in moved {
                        let at = at + slot * words_of::<PlacementRecord>();
                        stage_word_slice(
                            staged,
                            writes,
                            at,
                            bytemuck::cast_slice(std::slice::from_ref(record)),
                        )?;
                    }
                    if same_arc {
                        if header_changed {
                            space.update_leaf_header(key, header, body_written_in);
                        }
                    } else {
                        space.hold_leaf(
                            key,
                            ResidentLeaf::with_body(blocks, header, packed, body_written_in),
                        );
                    }
                } else {
                    packed
                        .range
                        .stage_with_header(staged, writes, at, &header)?;
                    let body_written_in =
                        resident.next_body_written_in(body_kept, progress.drawing());
                    if same_arc {
                        if resident.header != header
                            || resident.body_written_in() != body_written_in
                        {
                            space.update_leaf_header(key, header, body_written_in);
                        }
                    } else {
                        space.hold_leaf(
                            key,
                            ResidentLeaf::with_body(blocks, header, packed, body_written_in),
                        );
                    }
                }
            } else {
                packed
                    .range
                    .stage_with_header(staged, writes, at, &header)?;
                space.hold_leaf(
                    key,
                    ResidentLeaf::with_body(blocks, header, packed, Some(progress.drawing())),
                );
            }
        }
        Ok(())
    }
}
