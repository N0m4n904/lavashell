// SPDX-License-Identifier: GPL-3.0-only
use super::{
    HoistedBackdrop, MovingFootprint, OpFootprint, PassRelation, compatible_geometry_header,
    footprint_relation_to_pass, op_footprint, ops_conflict, pass_relation, visit_op_range,
};
use crate::DrawError;
use crate::geometry::PixelRect;
use crate::planner::{ExecutionPlan, OpenedGroup, PassKind, PlannedBatch};
use crate::primitive::PrimitiveOp;
use std::ops::Range;

#[derive(Clone, Copy)]
pub(super) struct SplitPair {
    pub(super) earlier_pass: usize,
    pub(super) blocking_pass: usize,
}

#[derive(Clone, Copy)]
pub(super) struct SplitTarget {
    pub(super) pair: SplitPair,
    pub(super) insert_slot: usize,
}

pub(super) enum SplitOutcome {
    NotSplit,
    BlockingPassKept,
    BlockingPassRemoved,
}

struct SplitSelection {
    batches: Range<usize>,
    ops: Range<usize>,
    scissor: PixelRect,
    is_early: Vec<bool>,
    leaves_in_range: Vec<usize>,
}

fn build_batches(
    ops: &[PrimitiveOp],
    first_op: usize,
    scissor: PixelRect,
) -> Option<Vec<PlannedBatch>> {
    let mut batches: Vec<PlannedBatch> = Vec::new();
    for (offset, op) in ops.iter().enumerate() {
        let bounds = op.visible_bounds()?.intersect(scissor)?;
        let blend = op.blend();
        let reads_destination = op.reads_destination();
        let end = first_op + offset + 1;
        match batches.last_mut() {
            Some(last)
                if last.blend == blend
                    && (blend.coverage_folds_into_source()
                        || !last.bounds.shares_a_pixel_with(bounds)) =>
            {
                last.bounds = last.bounds.union(bounds);
                last.ops.end = end;
                last.reads_destination |= reads_destination;
            }
            _ => batches.push(PlannedBatch {
                blend,
                bounds,
                ops: end - 1..end,
                reads_destination,
            }),
        }
    }
    Some(batches)
}

pub(super) fn find_split_target(
    plan: &ExecutionPlan,
    first_pass: usize,
    blocking_pass: usize,
    hoisted: &HoistedBackdrop<'_>,
    enclosing: &[OpenedGroup],
) -> Result<Option<SplitTarget>, DrawError> {
    let PassKind::Geometry(blocking) = &plan.passes[blocking_pass] else {
        return Ok(None);
    };
    if blocking.target != hoisted.target
        || blocking.start.is_some()
        || blocking.timed != hoisted.timed
        || blocking.enclosing != enclosing
        || blocking.batches.is_empty()
    {
        return Ok(None);
    }
    let mut anchor_slot = None;
    for earlier_pass in (first_pass..blocking_pass).rev() {
        let pass = &plan.passes[earlier_pass];
        if let PassKind::BackdropBlur(anchor) = pass
            && anchor.target == hoisted.target
            && anchor.timed == hoisted.timed
            && anchor.enclosing == enclosing
        {
            anchor_slot = Some(earlier_pass + 1);
        }
        if let PassKind::Geometry(earlier) = pass
            && compatible_geometry_header(earlier, blocking)
            && earlier.batches.end == blocking.batches.start
        {
            return Ok(anchor_slot.map(|insert_slot| SplitTarget {
                pair: SplitPair {
                    earlier_pass,
                    blocking_pass,
                },
                insert_slot,
            }));
        }
        if pass_relation(plan, pass, hoisted)? == PassRelation::Dependent {
            return Ok(None);
        }
    }
    Ok(None)
}

struct SplitFootprints {
    footprints: Vec<OpFootprint>,
    is_early: Vec<bool>,
}

fn collect_split_footprints(
    plan: &ExecutionPlan,
    ops: Range<usize>,
    scissor: PixelRect,
    hoisted: &HoistedBackdrop<'_>,
) -> Result<Option<SplitFootprints>, DrawError> {
    let op_count = ops.len();
    let extent = plan.extent;
    let mut footprints = Vec::with_capacity(op_count);
    let mut is_early = vec![false; op_count];
    let mut op_offset = 0;
    let relation = visit_op_range(plan, ops, false, |op, placement| {
        let footprint = op_footprint(op, placement, scissor, extent)?;
        if footprint
            .read
            .is_some_and(|read| read.overlaps(hoisted.written))
        {
            return Ok(PassRelation::Dependent);
        }
        if footprint
            .write
            .is_some_and(|written| written.overlaps(hoisted.read))
        {
            is_early[op_offset] = true;
        }
        footprints.push(footprint);
        op_offset += 1;
        Ok(PassRelation::Independent)
    })?;
    Ok(
        (relation == PassRelation::Independent).then_some(SplitFootprints {
            footprints,
            is_early,
        }),
    )
}

fn select_early_ops(
    plan: &ExecutionPlan,
    pair: SplitPair,
    hoisted: &HoistedBackdrop<'_>,
) -> Result<Option<SplitSelection>, DrawError> {
    let PassKind::Geometry(blocking) = &plan.passes[pair.blocking_pass] else {
        return Ok(None);
    };
    let (first_batch, end_batch) = (blocking.batches.start, blocking.batches.end);
    if first_batch >= end_batch {
        return Ok(None);
    }
    let contiguous = plan.batches[first_batch..end_batch]
        .windows(2)
        .all(|pair| pair[0].ops.end == pair[1].ops.start);
    let first_op = plan.batches[first_batch].ops.start;
    let end_op = plan.batches[end_batch - 1].ops.end;
    if !contiguous || first_op >= end_op {
        return Ok(None);
    }
    let scissor = blocking.scissor;
    let Some(SplitFootprints {
        footprints,
        mut is_early,
    }) = collect_split_footprints(plan, first_op..end_op, scissor, hoisted)?
    else {
        return Ok(None);
    };
    if !is_early.iter().any(|&early| early) {
        return Ok(None);
    }
    let leaves_in_range: Vec<usize> = plan
        .leaves
        .iter()
        .enumerate()
        .filter_map(|(leaf_index, leaf)| {
            (leaf.ops.start < end_op && first_op < leaf.ops.end).then_some(leaf_index)
        })
        .collect();
    close_early_dependencies(
        plan,
        first_op..end_op,
        &footprints,
        &leaves_in_range,
        &mut is_early,
    );
    for (op_offset, &early) in is_early.iter().enumerate() {
        if !early {
            continue;
        }
        let moving = MovingFootprint {
            target: blocking.target,
            timed: &blocking.timed,
            footprint: footprints[op_offset],
        };
        for pass in &plan.passes[pair.earlier_pass + 1..pair.blocking_pass] {
            if footprint_relation_to_pass(plan, pass, &moving)? == PassRelation::Dependent {
                return Ok(None);
            }
        }
    }
    Ok(Some(SplitSelection {
        batches: first_batch..end_batch,
        ops: first_op..end_op,
        scissor,
        is_early,
        leaves_in_range,
    }))
}

fn leaf_slice_in_pass(leaf_ops: &Range<usize>, pass_ops: &Range<usize>) -> Range<usize> {
    leaf_ops.start.max(pass_ops.start)..leaf_ops.end.min(pass_ops.end)
}

fn updated_leaf_ops(
    leaf_ops: &Range<usize>,
    pass_ops: &Range<usize>,
    old_to_new: &[usize],
) -> Range<usize> {
    let slice = leaf_slice_in_pass(leaf_ops, pass_ops);
    let new_start = old_to_new[slice.start - pass_ops.start];
    let middle = new_start..new_start + slice.len();
    let before = leaf_ops.start..slice.start;
    let after = slice.end..leaf_ops.end;
    let joins_before = before.is_empty() || before.end == middle.start;
    let joins_after = after.is_empty() || middle.end == after.start;
    if joins_before && joins_after {
        let start = if before.is_empty() {
            middle.start
        } else {
            before.start
        };
        let end = if after.is_empty() {
            middle.end
        } else {
            after.end
        };
        start..end
    } else if !before.is_empty() && before.len() >= middle.len() {
        before
    } else if !after.is_empty() && after.len() >= middle.len() {
        after
    } else {
        middle
    }
}

fn close_early_dependencies(
    plan: &ExecutionPlan,
    pass_ops: Range<usize>,
    footprints: &[OpFootprint],
    leaves_in_range: &[usize],
    is_early: &mut [bool],
) {
    let first_op = pass_ops.start;
    let mut leaf_of_op = vec![None; footprints.len()];
    for &leaf_index in leaves_in_range {
        let slice = leaf_slice_in_pass(&plan.leaves[leaf_index].ops, &pass_ops);
        let leaf_offsets = (slice.start - first_op)..(slice.end - first_op);
        leaf_of_op[leaf_offsets].fill(Some(leaf_index));
    }
    let mut pending: Vec<usize> = (0..footprints.len())
        .filter(|&op_offset| is_early[op_offset])
        .collect();
    let mark = |op_offset: usize, is_early: &mut [bool], pending: &mut Vec<usize>| {
        if !is_early[op_offset] {
            is_early[op_offset] = true;
            pending.push(op_offset);
        }
    };
    while let Some(later) = pending.pop() {
        if let Some(leaf_index) = leaf_of_op[later] {
            let slice = leaf_slice_in_pass(&plan.leaves[leaf_index].ops, &pass_ops);
            for sibling in (slice.start - first_op)..(slice.end - first_op) {
                mark(sibling, is_early, &mut pending);
            }
        }
        for earlier in 0..later {
            if !is_early[earlier] && ops_conflict(footprints[earlier], footprints[later]) {
                mark(earlier, is_early, &mut pending);
            }
        }
    }
}

fn apply_geometry_split(
    plan: &mut ExecutionPlan,
    pair: SplitPair,
    selection: &SplitSelection,
) -> SplitOutcome {
    let (first_batch, end_batch) = (selection.batches.start, selection.batches.end);
    let (first_op, end_op) = (selection.ops.start, selection.ops.end);
    let op_count = end_op - first_op;
    let early_count = selection.is_early.iter().filter(|&&early| early).count();
    let mut early_ops = Vec::with_capacity(early_count);
    let mut late_ops = Vec::with_capacity(op_count - early_count);
    let mut old_to_new = vec![0; op_count];
    let ops = plan.materialize_into_direct();
    for (op_offset, op) in ops[first_op..end_op].iter().enumerate() {
        if selection.is_early[op_offset] {
            old_to_new[op_offset] = first_op + early_ops.len();
            early_ops.push(op.clone());
        } else {
            old_to_new[op_offset] = first_op + early_count + late_ops.len();
            late_ops.push(op.clone());
        }
    }
    let (Some(early_batches), Some(late_batches)) = (
        build_batches(&early_ops, first_op, selection.scissor),
        build_batches(&late_ops, first_op + early_count, selection.scissor),
    ) else {
        return SplitOutcome::NotSplit;
    };
    let early_reads_destination = early_batches.iter().any(|batch| batch.reads_destination);
    let late_reads_destination = late_batches.iter().any(|batch| batch.reads_destination);
    let early_batch_count = early_batches.len();
    let late_batch_count = late_batches.len();
    for (slot, op) in ops[first_op..end_op]
        .iter_mut()
        .zip(early_ops.into_iter().chain(late_ops))
    {
        *slot = op;
    }
    for &leaf_index in &selection.leaves_in_range {
        let leaf = &mut plan.leaves[leaf_index];
        let old_len = leaf.ops.len();
        leaf.ops = updated_leaf_ops(&leaf.ops, &selection.ops, &old_to_new);
        if leaf.ops.len() != old_len {
            leaf.lowering = None;
        }
    }
    if !selection.leaves_in_range.is_empty() {
        plan.leaves
            .sort_by_key(|leaf| (leaf.ops.start, leaf.ops.end));
    }
    let old_batch_count = end_batch - first_batch;
    let new_batch_count = early_batch_count + late_batch_count;
    drop(plan.batches.splice(
        first_batch..end_batch,
        early_batches.into_iter().chain(late_batches),
    ));
    if let PassKind::Geometry(earlier) = &mut plan.passes[pair.earlier_pass] {
        earlier.batches.end = first_batch + early_batch_count;
        earlier.reads_destination |= early_reads_destination;
    }
    if let PassKind::Geometry(blocking) = &mut plan.passes[pair.blocking_pass] {
        blocking.batches = (first_batch + early_batch_count)..(first_batch + new_batch_count);
        blocking.reads_destination = late_reads_destination;
    }
    for (pass_index, pass) in plan.passes.iter_mut().enumerate() {
        if pass_index == pair.earlier_pass || pass_index == pair.blocking_pass {
            continue;
        }
        if let PassKind::Geometry(geometry) = pass
            && geometry.batches.start >= end_batch
        {
            geometry.batches = (geometry.batches.start - old_batch_count + new_batch_count)
                ..(geometry.batches.end - old_batch_count + new_batch_count);
        }
    }
    if late_batch_count == 0 {
        drop(plan.passes.remove(pair.blocking_pass));
        SplitOutcome::BlockingPassRemoved
    } else {
        SplitOutcome::BlockingPassKept
    }
}

pub(super) fn try_split_geometry_pass(
    plan: &mut ExecutionPlan,
    pair: SplitPair,
    hoisted: &HoistedBackdrop<'_>,
) -> Result<SplitOutcome, DrawError> {
    let Some(selection) = select_early_ops(plan, pair, hoisted)? else {
        return Ok(SplitOutcome::NotSplit);
    };
    Ok(apply_geometry_split(plan, pair, &selection))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::blur::BlurEdgeMode;
    use crate::color::WorkingColor;
    use crate::geometry::{PixelExtent, PixelRect, RoundedRect};
    use crate::paint::Paint;
    use crate::planner::{FramePlanner, LoweringIdentity, WorkingTargetId};
    use crate::scalar::PositiveScalar;
    use crate::scene::{BackdropBlur, FrameSession, RetainedLeaf};

    #[test]
    fn apply_geometry_split_clears_lowering_only_when_leaf_range_shrinks() -> Result<(), DrawError>
    {
        let extent = PixelExtent::new(1440, 3120)?;
        let background = RoundedRect::sharp(PixelRect::from_edges(0.0, 0.0, 1440.0, 3120.0)?);
        let top_header = RoundedRect::sharp(PixelRect::from_edges(40.0, 20.0, 1400.0, 360.0)?);
        let header_badge = RoundedRect::sharp(PixelRect::from_edges(80.0, 80.0, 220.0, 220.0)?);
        let dock_base = RoundedRect::sharp(PixelRect::from_edges(40.0, 2714.0, 1400.0, 3078.0)?);
        let dock_ring = RoundedRect::sharp(PixelRect::from_edges(60.0, 2724.0, 1380.0, 3068.0)?);
        let paint = Paint::solid(WorkingColor::from_srgb_u8(40, 90, 180, 255));
        let top_blur = BackdropBlur {
            region: top_header,
            sigma: PositiveScalar::new(18.0)?,
            edge_mode: BlurEdgeMode::Clamp,
            tint: None,
        };
        let kept_leaf = RetainedLeaf::record(|leaf| {
            leaf.fill_rounded_rect(header_badge, paint.clone());
        })?;
        let trimmed_leaf = RetainedLeaf::record(|leaf| {
            leaf.fill_rounded_rect(dock_base, paint.clone());
            leaf.fill_rounded_rect(dock_ring, paint.clone());
        })?;
        let mut session = FrameSession::default();
        let mut draft = session.begin(extent);
        draft.draw(|leaf| {
            leaf.fill_rounded_rect(background, paint.clone());
            leaf.backdrop_blur(top_blur);
            leaf.place_retained(&kept_leaf);
            leaf.place_retained(&trimmed_leaf);
        });
        let mut plan = FramePlanner::default().plan(draft.finish_borrowed())?;
        assert_eq!(plan.leaves.len(), 2);
        assert!(plan.leaves[0].lowering().is_some());
        assert!(plan.leaves[1].lowering().is_some());

        plan.leaves[1].ops = 2..5;
        plan.leaves[1].lowering = Some(LoweringIdentity::new());
        let kept_lowering = plan.leaves[0].lowering().cloned();

        let hoisted = HoistedBackdrop {
            target: WorkingTargetId::ROOT,
            timed: &[],
            written: dock_base.rect,
            read: dock_base.rect,
        };
        let outcome = try_split_geometry_pass(
            &mut plan,
            SplitPair {
                earlier_pass: 0,
                blocking_pass: 2,
            },
            &hoisted,
        )?;
        assert!(matches!(outcome, SplitOutcome::BlockingPassKept));
        let trimmed = plan
            .leaves
            .iter()
            .find(|leaf| leaf.id() == trimmed_leaf.id());
        let kept = plan.leaves.iter().find(|leaf| leaf.id() == kept_leaf.id());
        assert_eq!(trimmed.and_then(crate::PlannedLeaf::lowering), None);
        assert_eq!(
            kept.and_then(crate::PlannedLeaf::lowering),
            kept_lowering.as_ref()
        );
        Ok(())
    }
}
