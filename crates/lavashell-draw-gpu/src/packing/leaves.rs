// SPDX-License-Identifier: GPL-3.0-only
use super::WorkingSpace;
use super::axis_rrect::AxisPlacementDependence;
use super::geometry::OpPiece;
use super::leaf_inputs::LeafInput;
use super::outlines::{ClipRegion, PlacementClipShape};
use super::path_mask::PathMaskClipSupport;
use super::range::{HEADER_RECORDS, RangePack, stage_words};
use super::{Packing, RangeId};
use crate::error::{CountedValue, GpuDrawError};
use crate::frame_inputs::ExternalSamplingKey;
use crate::instance_space::{InstanceSpace, LeafHeaderRecords, LeafKey, ResidentLeaf};
use lavashell_draw::{
    ExecutionPlan, FramesInFlight, LoweringIdentity, PixelRect, Placement, PlannedLeaf,
    PrimitiveOp, PrimitiveShape, ShapeArena,
};
use lavashell_draw_shaders::records::{BLOCK_WORDS, PlacementRecord, Words, words_of};
use std::ops::Range;
use std::sync::Arc;

mod affine_update;
mod pieces;

pub(super) use pieces::{LeafPiecesCursor, OpPieces};

#[derive(Clone, Copy, PartialEq, Eq)]
enum PlacementCompatibility {
    Compatible,
    Repack,
}

#[derive(Clone, Copy)]
struct LeafHeader {
    placements: [Placement; HEADER_RECORDS],
    len: usize,
}

impl LeafHeader {
    const fn from_parts(placements: [Placement; HEADER_RECORDS], len: usize) -> Self {
        Self { placements, len }
    }

    fn try_from_slice(slice: &[Placement]) -> Result<Self, GpuDrawError> {
        if slice.len() > HEADER_RECORDS {
            return Err(GpuDrawError::TooLarge {
                value: CountedValue::RecordEntries,
            });
        }
        let mut placements = [Placement::ROOT; HEADER_RECORDS];
        placements[..slice.len()].copy_from_slice(slice);
        Ok(Self {
            placements,
            len: slice.len(),
        })
    }

    fn as_slice(&self) -> &[Placement] {
        &self.placements[..self.len]
    }
}

pub(super) struct PlacedLeaf<Sampling> {
    key: LeafKey,
    blocks: Range<usize>,
    header: LeafHeader,
    pub(super) packed: Arc<PackedLeaf<Sampling>>,
    reused_in_place: bool,
}

pub(crate) struct PackedLeaf<Sampling> {
    working_space: WorkingSpace,
    lowering: Option<LoweringIdentity>,
    has_placement_dependence: bool,
    uniform_placement: Option<Placement>,
    ops: Vec<PrimitiveOp>,
    shapes: ShapeArena,
    path_mask_support: Vec<PathMaskClipSupport>,
    inputs: Vec<LeafInput<Sampling>>,
    pieces: Vec<Vec<OpPiece<Sampling>>>,
    range: RangePack,
}

pub(super) struct PackedLeafParts<Sampling> {
    pub(super) working_space: WorkingSpace,
    pub(super) lowering: Option<LoweringIdentity>,
    pub(super) ops: Vec<PrimitiveOp>,
    pub(super) shapes: ShapeArena,
    pub(super) path_mask_support: Vec<PathMaskClipSupport>,
    pub(super) inputs: Vec<LeafInput<Sampling>>,
    pub(super) pieces: Vec<Vec<OpPiece<Sampling>>>,
    pub(super) range: RangePack,
}

impl<Sampling> PackedLeaf<Sampling> {
    pub(super) fn new(parts: PackedLeafParts<Sampling>) -> Self {
        let has_placement_dependence = parts
            .ops
            .iter()
            .any(|op| matches!(op.shape(), PrimitiveShape::Path(_)))
            || parts
                .pieces
                .iter()
                .flatten()
                .any(|piece| piece.axis_placement != AxisPlacementDependence::None);
        let uniform_placement = match parts.range.header.as_slice() {
            [only]
                if parts.range.placement_at.len() == 1
                    && !parts.ops.is_empty()
                    && parts.ops.iter().all(|op| op.placement() == *only) =>
            {
                Some(*only)
            }
            _ => None,
        };
        Self {
            working_space: parts.working_space,
            lowering: parts.lowering,
            has_placement_dependence,
            uniform_placement,
            ops: parts.ops,
            shapes: parts.shapes,
            path_mask_support: parts.path_mask_support,
            inputs: parts.inputs,
            pieces: parts.pieces,
            range: parts.range,
        }
    }
}

impl<Sampling: ExternalSamplingKey> PlacedLeaf<Sampling> {
    pub(super) fn range(&self) -> &RangePack {
        &self.packed.range
    }
}

impl<Sampling: ExternalSamplingKey> Packing<'_, Sampling> {
    pub(super) fn place_leaves<Buffer: Clone>(
        &mut self,
        plan: &ExecutionPlan,
        space: &mut InstanceSpace<Sampling, Buffer>,
    ) -> Result<(), GpuDrawError> {
        let mut keys = space.take_leaf_keys();
        space.keep_planned_leaves(plan.leaves(), &mut keys);
        for (index, (leaf, key)) in plan.leaves().iter().zip(keys.drain(..)).enumerate() {
            let held_blocks = if let Some(resident) = space.leaf(&key) {
                let blocks = resident.blocks.clone();
                let packed = Arc::clone(&resident.packed);
                if let Some(header) = self.match_reused_header(&packed, plan, leaf)? {
                    self.use_inputs(&packed.inputs);
                    self.data.leaves.push(PlacedLeaf {
                        key,
                        blocks,
                        header,
                        packed,
                        reused_in_place: true,
                    });
                    continue;
                }
                if let Some((updated, header)) =
                    self.try_update_affine_path_leaf(&packed, plan, leaf)?
                {
                    self.use_inputs(&updated.inputs);
                    self.data.leaves.push(PlacedLeaf {
                        key,
                        blocks,
                        header,
                        packed: Arc::new(updated),
                        reused_in_place: true,
                    });
                    continue;
                }
                Some(blocks)
            } else {
                None
            };
            let first = held_blocks
                .as_ref()
                .map_or(space.end(), |blocks| blocks.start);
            let mut pieces = self.pack_leaf(plan, leaf, index, first)?;
            let blocks = self.data.leaf_range.end_block() - first;
            let (assigned_blocks, reused_in_place) = match held_blocks {
                Some(held) if blocks <= held.len() => (held, true),
                outgrown => {
                    if let Some(outgrown) = outgrown {
                        space.release(outgrown);
                    }
                    let at = space.allocate(blocks);
                    if at != first {
                        pieces = self.pack_leaf(plan, leaf, index, at)?;
                    }
                    (at..at + blocks, false)
                }
            };
            let ops = &plan.ops()[leaf.ops()];
            let header = LeafHeader::try_from_slice(&self.data.leaf_range.header)?;
            let path_mask_support = (ops.iter())
                .map(|op| self.op_path_mask_support(op))
                .collect::<Result<Vec<_>, _>>()?;
            let inputs = std::mem::take(&mut self.inputs)
                .into_iter()
                .filter(|input| {
                    !matches!(
                        input,
                        LeafInput::Shape { .. } | LeafInput::OutlineClips { .. }
                    )
                })
                .collect();
            let packed = PackedLeaf::new(PackedLeafParts {
                working_space: self.working_space,
                lowering: leaf.lowering().cloned(),
                ops: ops.to_vec(),
                shapes: plan.shapes().snapshot(leaf.shapes(), leaf.outline_clips()),
                path_mask_support,
                inputs,
                pieces,
                range: std::mem::take(&mut self.data.leaf_range),
            });
            self.data.leaves.push(PlacedLeaf {
                key,
                blocks: assigned_blocks,
                header,
                packed: Arc::new(packed),
                reused_in_place,
            });
        }
        space.return_leaf_keys(keys);
        Ok(())
    }

    fn op_path_mask_support(&self, op: &PrimitiveOp) -> Result<PathMaskClipSupport, GpuDrawError> {
        if !matches!(op.shape(), PrimitiveShape::Path(_)) {
            return Ok(PathMaskClipSupport::Allowed);
        }
        let Some(quad) = op.visible_local_bounds().map(PixelRect::covered_pixels) else {
            return Ok(PathMaskClipSupport::Allowed);
        };
        self.placement_clip_path_mask_support(op.placement(), quad)
    }

    fn match_reused_header(
        &mut self,
        packed: &PackedLeaf<Sampling>,
        plan: &ExecutionPlan,
        leaf: &PlannedLeaf,
    ) -> Result<Option<LeafHeader>, GpuDrawError> {
        let ops = &plan.ops()[leaf.ops()];
        if packed.working_space != self.working_space || packed.ops.len() != ops.len() {
            return Ok(None);
        }
        let old_header = &packed.range.header;
        if old_header.len() > HEADER_RECORDS {
            return Ok(None);
        }
        let same_lowering =
            packed.lowering.is_some() && packed.lowering.as_ref() == leaf.lowering();
        if same_lowering
            && let Some(old_placement) = packed.uniform_placement
            && (!packed.has_placement_dependence
                || (old_placement.clip().is_none() && leaf.placement().clip().is_none()))
        {
            if !self.reads_the_same(&packed.inputs) {
                return Ok(None);
            }
            let mut placements = [Placement::ROOT; HEADER_RECORDS];
            placements[0] = leaf.placement();
            return Ok(Some(LeafHeader::from_parts(placements, 1)));
        }
        let has_body_placements = packed.range.placement_at.len() > old_header.len();
        let mut mapped = [None; HEADER_RECORDS];
        for (op_index, (old_op, new_op)) in packed.ops.iter().zip(ops).enumerate() {
            if !same_lowering
                && !old_op.same_without_placement_in(&packed.shapes, new_op, self.shapes)
            {
                return Ok(None);
            }
            for piece in &packed.pieces[op_index] {
                let compatible = match piece.axis_placement {
                    AxisPlacementDependence::None => true,
                    AxisPlacementDependence::RequiresBoxPlacementClip(region) => {
                        self.placement_clip_shape_within(new_op.placement(), region)?
                            == PlacementClipShape::BoxOnly
                    }
                    AxisPlacementDependence::BlockedByCurvedPlacementClip(region) => {
                        self.placement_clip_shape_within(new_op.placement(), region)?
                            == PlacementClipShape::Curved
                    }
                    AxisPlacementDependence::PromotedPlacementClip(region) => {
                        self.placement_clip_matches_baked(new_op.placement(), region)?
                            == PlacementCompatibility::Compatible
                    }
                };
                if !compatible {
                    return Ok(None);
                }
            }
            if matches!(old_op.shape(), PrimitiveShape::Path(_))
                && let Some(quad) = new_op.visible_local_bounds().map(PixelRect::covered_pixels)
            {
                let used_mask = packed.pieces[op_index]
                    .iter()
                    .any(|piece| piece.mask.is_some());
                let clip_allows_mask = self
                    .placement_clip_path_mask_support(new_op.placement(), quad)?
                    == PathMaskClipSupport::Allowed;
                if (used_mask && !clip_allows_mask)
                    || (!used_mask
                        && clip_allows_mask
                        && packed.path_mask_support[op_index] != PathMaskClipSupport::Allowed)
                {
                    return Ok(None);
                }
            }
            if let Some(slot) = old_header.iter().position(|&p| p == old_op.placement()) {
                match mapped[slot] {
                    None => mapped[slot] = Some(new_op.placement()),
                    Some(existing) if existing == new_op.placement() => {}
                    Some(_) => return Ok(None),
                }
            } else if has_body_placements
                && (old_op.placement().offset() != new_op.placement().offset()
                    || old_op.placement().clip().is_some()
                    || new_op.placement().clip().is_some())
            {
                return Ok(None);
            }
        }
        if !self.reads_the_same(&packed.inputs) {
            return Ok(None);
        }
        let mut placements = [Placement::ROOT; HEADER_RECORDS];
        for (slot, mapped_placement) in mapped.iter().take(old_header.len()).enumerate() {
            let Some(placement) = *mapped_placement else {
                return Ok(None);
            };
            placements[slot] = placement;
        }
        Ok(Some(LeafHeader {
            placements,
            len: old_header.len(),
        }))
    }

    fn placement_clip_matches_baked(
        &self,
        placement: Placement,
        region: ClipRegion,
    ) -> Result<PlacementCompatibility, GpuDrawError> {
        let (Some(mut clips), Some(baked_local_clip)) = (
            self.placement_local_axis_clips(placement),
            region.axis_shape,
        ) else {
            return Ok(PlacementCompatibility::Repack);
        };
        if clips.any(|(_, local)| local == baked_local_clip)
            && self.placement_clip_shape_within(placement, region)? == PlacementClipShape::BoxOnly
        {
            Ok(PlacementCompatibility::Compatible)
        } else {
            Ok(PlacementCompatibility::Repack)
        }
    }

    fn pack_leaf(
        &mut self,
        plan: &ExecutionPlan,
        leaf: &PlannedLeaf,
        index: usize,
        block: usize,
    ) -> Result<Vec<Vec<OpPiece<Sampling>>>, GpuDrawError> {
        self.target = RangeId::Leaf(index);
        self.inputs.clear();
        self.range().restart_leaf(block)?;
        let pieces = (plan.ops()[leaf.ops()].iter())
            .map(|op| self.op_pieces(op))
            .collect();
        self.target = RangeId::Frame;
        pieces
    }

    pub(super) fn leaf_headers(
        &mut self,
        leaves: &[PlacedLeaf<Sampling>],
    ) -> Result<Vec<LeafHeaderRecords>, GpuDrawError> {
        let mut headers = Vec::with_capacity(leaves.len());
        for leaf in leaves {
            let mut records = LeafHeaderRecords::EMPTY;
            for &placement in leaf.header.as_slice() {
                records.try_push(self.placement_record(placement)?)?;
            }
            headers.push(records);
        }
        Ok(headers)
    }

    pub(super) fn stage_leaves<Buffer: Clone>(
        &mut self,
        leaves: &mut Vec<PlacedLeaf<Sampling>>,
        headers: Vec<LeafHeaderRecords>,
        space: &mut InstanceSpace<Sampling, Buffer>,
        progress: FramesInFlight,
    ) -> Result<(), GpuDrawError> {
        for (leaf, header) in leaves.drain(..).zip(headers) {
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
                        stage_words(
                            staged,
                            writes,
                            at,
                            record_words(std::slice::from_ref(record)),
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
                    let header_words = (record_words(header.as_slice()))
                        .chain(std::iter::repeat([0; 4]))
                        .take(BLOCK_WORDS);
                    stage_words(staged, writes, at, header_words.chain(packed.range.body()))?;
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
                let header_words = (record_words(header.as_slice()))
                    .chain(std::iter::repeat([0; 4]))
                    .take(BLOCK_WORDS);
                stage_words(staged, writes, at, header_words.chain(packed.range.body()))?;
                space.hold_leaf(
                    key,
                    ResidentLeaf::with_body(blocks, header, packed, Some(progress.drawing())),
                );
            }
        }
        Ok(())
    }
}

fn record_words(records: &[PlacementRecord]) -> impl Iterator<Item = Words> {
    bytemuck::cast_slice(records).iter().copied()
}

#[cfg(test)]
mod tests;
