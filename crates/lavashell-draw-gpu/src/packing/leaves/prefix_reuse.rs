// SPDX-License-Identifier: GPL-3.0-only
use super::{LeafHeader, PackedLeaf, PackedLeafParts, PlacedLeaf, PlacementCompatibility};
use crate::error::GpuDrawError;
use crate::frame_inputs::ExternalSamplingKey;
use crate::instance_space::{InstanceSpace, LeafKey};
use crate::packing::geometry::OpPiece;
use crate::packing::range::HEADER_RECORDS;
use crate::packing::{Packing, RangeId};
use lavashell_draw::{ExecutionPlan, Placement, PlannedLeaf, PrimitiveOp, PrimitivePaint};
use lavashell_draw_shaders::records::BLOCK_WORDS;
use std::ops::Range;
use std::sync::Arc;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct OpPackEnd {
    pub(super) words: usize,
    pub(super) instances: usize,
    pub(super) inputs: usize,
    pub(super) header: usize,
    pub(super) has_geometry_tables: bool,
    pub(super) has_shared_geometry_tables: bool,
    pub(super) used_optional_fallback: bool,
}

pub(super) struct PackedLeafOps<Sampling> {
    pub(super) pieces: Vec<Vec<OpPiece<Sampling>>>,
    pub(super) op_ends: Vec<OpPackEnd>,
}

pub(super) struct HeldLeaf<Sampling> {
    pub(super) blocks: Range<usize>,
    pub(super) packed: Arc<PackedLeaf<Sampling>>,
}

struct ReusedPrefix {
    len: usize,
    end: OpPackEnd,
    header: LeafHeader,
}

struct HeldReuse<'held, Sampling> {
    blocks: &'held Range<usize>,
    packed: &'held PackedLeaf<Sampling>,
    prefix: Option<ReusedPrefix>,
}

impl<Sampling: ExternalSamplingKey> Packing<'_, Sampling> {
    pub(super) fn pack_or_repack_leaf<Buffer: Clone>(
        &mut self,
        plan: &ExecutionPlan,
        leaf: &PlannedLeaf,
        key: LeafKey,
        index: usize,
        held: Option<&HeldLeaf<Sampling>>,
        space: &mut InstanceSpace<Sampling, Buffer>,
    ) -> Result<PlacedLeaf<Sampling>, GpuDrawError> {
        let first = match held {
            Some(held) => held.blocks.start,
            None => space.preferred_block(),
        };
        let mut reuse = match held {
            Some(held) => Some(HeldReuse {
                blocks: &held.blocks,
                packed: &held.packed,
                prefix: self.match_reused_prefix(&held.packed, plan, leaf)?,
            }),
            None => None,
        };
        let mut packed_ops = if let Some(HeldReuse {
            packed,
            prefix: Some(prefix),
            ..
        }) = &reuse
        {
            self.pack_leaf_with_prefix(packed, prefix, plan, leaf, index, first)?
        } else {
            self.pack_leaf(plan, leaf, index, first)?
        };
        let blocks = self.data.leaf_range.end_block() - first;
        let (assigned_blocks, reused_in_place) = match &mut reuse {
            Some(HeldReuse {
                blocks: held_blocks,
                ..
            }) if blocks <= held_blocks.len() => ((*held_blocks).clone(), true),
            Some(HeldReuse {
                blocks: held_blocks,
                prefix,
                ..
            }) => {
                space.release((*held_blocks).clone());
                let at = space.allocate_preferring(first, blocks);
                if at != first {
                    *prefix = None;
                    packed_ops = self.pack_leaf(plan, leaf, index, at)?;
                }
                (at..at + blocks, false)
            }
            None => {
                let at = space.allocate_preferring(first, blocks);
                if at != first {
                    packed_ops = self.pack_leaf(plan, leaf, index, at)?;
                }
                (at..at + blocks, false)
            }
        };
        let ops = &plan.ops()[leaf.ops()];
        let header = LeafHeader::try_from_slice(&self.data.leaf_range.header)?;
        let path_mask_support = if let Some(HeldReuse {
            packed,
            prefix: Some(prefix),
            ..
        }) = &reuse
        {
            self.use_inputs(&packed.inputs[..prefix.end.inputs]);
            let mut support = Vec::with_capacity(ops.len());
            support.extend_from_slice(&packed.path_mask_support[..prefix.len]);
            for op in &ops[prefix.len..] {
                support.push(self.op_path_mask_support(op)?);
            }
            support
        } else {
            let mut support = Vec::with_capacity(ops.len());
            for op in ops {
                support.push(self.op_path_mask_support(op)?);
            }
            support
        };
        let inputs = std::mem::take(&mut self.inputs);
        let packed = PackedLeaf::new(PackedLeafParts {
            working_space: self.working_space,
            lowering: leaf.lowering().cloned(),
            ops: ops.to_vec(),
            shapes: plan.shapes().snapshot(leaf.shapes(), leaf.outline_clips()),
            path_mask_support,
            inputs,
            pieces: packed_ops.pieces,
            op_ends: packed_ops.op_ends,
            range: self.data.leaf_range.take_packed_leaf(),
        });
        Ok(PlacedLeaf {
            key,
            blocks: assigned_blocks,
            header,
            packed: Arc::new(packed),
            reused_in_place,
        })
    }

    pub(super) fn pack_leaf_op(
        &mut self,
        op: &PrimitiveOp,
    ) -> Result<(Vec<OpPiece<Sampling>>, OpPackEnd), GpuDrawError> {
        self.op_used_optional_fallback = false;
        let pieces = self.op_pieces(op)?;
        let range = self.range_ref();
        let end = OpPackEnd {
            words: range.words.as_slice().len(),
            instances: range.instances.len(),
            inputs: self.inputs.len(),
            header: range.header.len(),
            has_geometry_tables: range.has_geometry_tables(),
            has_shared_geometry_tables: range.has_shared_geometry_tables() || op.clip().is_some(),
            used_optional_fallback: self.op_used_optional_fallback,
        };
        Ok((pieces, end))
    }

    fn match_reused_prefix(
        &mut self,
        packed: &PackedLeaf<Sampling>,
        plan: &ExecutionPlan,
        leaf: &PlannedLeaf,
    ) -> Result<Option<ReusedPrefix>, GpuDrawError> {
        let ops = &plan.ops()[leaf.ops()];
        let old_header = &packed.range.header;
        if packed.working_space != self.working_space
            || ops.is_empty()
            || packed.ops.is_empty()
            || packed.range.placement_count() != old_header.len()
        {
            return Ok(None);
        }
        let mut mapped = [false; HEADER_RECORDS];
        let mut placements = [Placement::ROOT; HEADER_RECORDS];
        let mut prefix_len = 0;
        let mut prev_inputs = 0;
        let mut prev_header = 0;
        for (op_index, (old_op, new_op)) in packed.ops.iter().zip(ops).enumerate() {
            let end = packed.op_ends[op_index];
            if end.has_shared_geometry_tables || end.used_optional_fallback {
                break;
            }
            if !old_op.same_without_placement_in(&packed.shapes, new_op, self.shapes) {
                break;
            }
            if let PrimitivePaint::Program(call) = new_op.paint()
                && !self.programs.draws_program(call.call().program())
            {
                break;
            }
            if self.op_placement_compatible(packed, op_index, old_op, new_op)?
                != PlacementCompatibility::Compatible
            {
                break;
            }
            let mut next_mapped = mapped;
            let mut next_placements = placements;
            if let Some(slot) = old_header[..end.header]
                .iter()
                .position(|&placement| placement == old_op.placement())
            {
                if next_mapped[slot] {
                    if next_placements[slot] != new_op.placement() {
                        break;
                    }
                } else {
                    let already_used = (0..end.header).any(|existing| {
                        next_mapped[existing] && next_placements[existing] == new_op.placement()
                    });
                    if already_used {
                        break;
                    }
                    next_mapped[slot] = true;
                    next_placements[slot] = new_op.placement();
                }
            } else if !packed.pieces[op_index].is_empty() || end.header != prev_header {
                break;
            }
            if !next_mapped[..end.header].iter().all(|&filled| filled) {
                break;
            }
            if !self.reads_the_same(&packed.inputs[prev_inputs..end.inputs]) {
                break;
            }
            mapped = next_mapped;
            placements = next_placements;
            prefix_len = op_index + 1;
            prev_inputs = end.inputs;
            prev_header = end.header;
        }
        if prefix_len == 0 {
            return Ok(None);
        }
        Ok(Some(ReusedPrefix {
            len: prefix_len,
            end: packed.op_ends[prefix_len - 1],
            header: LeafHeader::from_parts(placements, prev_header),
        }))
    }

    fn pack_leaf_with_prefix(
        &mut self,
        packed: &PackedLeaf<Sampling>,
        prefix: &ReusedPrefix,
        plan: &ExecutionPlan,
        leaf: &PlannedLeaf,
        index: usize,
        block: usize,
    ) -> Result<PackedLeafOps<Sampling>, GpuDrawError> {
        self.target = RangeId::Leaf(index);
        self.inputs.clear();
        let result = self.fill_leaf_with_prefix(packed, prefix, plan, leaf, index, block);
        self.target = RangeId::Frame;
        result
    }

    fn fill_leaf_with_prefix(
        &mut self,
        packed: &PackedLeaf<Sampling>,
        prefix: &ReusedPrefix,
        plan: &ExecutionPlan,
        leaf: &PlannedLeaf,
        index: usize,
        block: usize,
    ) -> Result<PackedLeafOps<Sampling>, GpuDrawError> {
        self.range().restart_leaf(block)?;
        if prefix.end.has_geometry_tables {
            self.range().mark_geometry_tables();
        }
        self.range().words.extend_record_body(
            packed.range.words.as_slice()[BLOCK_WORDS..prefix.end.words]
                .iter()
                .copied(),
        );
        self.range()
            .instances
            .extend_from_slice(&packed.range.instances[..prefix.end.instances]);
        self.range().restore_header(prefix.header.as_slice())?;
        self.inputs
            .extend(packed.inputs[..prefix.end.inputs].iter().cloned());
        let ops = &plan.ops()[leaf.ops()];
        let mut pieces = Vec::with_capacity(ops.len());
        for op_pieces in &packed.pieces[..prefix.len] {
            pieces.push(
                op_pieces
                    .iter()
                    .map(|piece| OpPiece {
                        range: RangeId::Leaf(index),
                        ..piece.clone()
                    })
                    .collect(),
            );
        }
        let mut op_ends = Vec::with_capacity(ops.len());
        op_ends.extend_from_slice(&packed.op_ends[..prefix.len]);
        for op in &ops[prefix.len..] {
            let (op_pieces, op_end) = self.pack_leaf_op(op)?;
            pieces.push(op_pieces);
            op_ends.push(op_end);
        }
        Ok(PackedLeafOps { pieces, op_ends })
    }
}
