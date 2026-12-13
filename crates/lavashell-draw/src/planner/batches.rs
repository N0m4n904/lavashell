// SPDX-License-Identifier: GPL-3.0-only
use super::{ExecutionPlan, OpenPass, PlannedBatch};
use crate::blend::BlendMode;
use crate::geometry::PixelRect;
use crate::primitive::PrimitiveOp;
use std::ops::Range;

impl ExecutionPlan {
    fn append_batch(
        &mut self,
        pass: &OpenPass,
        ops: Range<usize>,
        blend: BlendMode,
        bounds: PixelRect,
    ) {
        let batches_in_pass = self.batches.len() - pass.first_batch;
        match self.batches.last_mut() {
            Some(last)
                if batches_in_pass > 0
                    && last.blend == blend
                    && (blend.coverage_folds_into_source()
                        || !last.bounds.shares_a_pixel_with(bounds)) =>
            {
                last.bounds = last.bounds.union(bounds);
                last.ops.end = ops.end;
            }
            _ => self.batches.push(PlannedBatch { blend, bounds, ops }),
        }
    }

    pub(super) fn push_visible_op(
        &mut self,
        bounds: Option<PixelRect>,
        scissor: PixelRect,
        op: impl FnOnce() -> PrimitiveOp,
        pass: &OpenPass,
    ) {
        let Some(bounds) = bounds.and_then(|bounds| bounds.intersect(scissor)) else {
            self.culled_count += 1;
            return;
        };
        let op = op();
        let blend = op.blend();
        let start = self.ops.len();
        self.ops.push(op);
        self.append_batch(pass, start..self.ops.len(), blend, bounds);
    }

    pub(super) fn push_op(&mut self, op: PrimitiveOp, pass: &OpenPass) {
        let bounds = op.visible_bounds();
        self.push_visible_op(bounds, pass.scissor, || op, pass);
    }

    pub(super) fn extend_src_over_ops(
        &mut self,
        ops: impl IntoIterator<Item = PrimitiveOp>,
        bounds: PixelRect,
        pass: &OpenPass,
    ) {
        let start = self.ops.len();
        self.ops.extend(ops);
        let end = self.ops.len();
        if start < end {
            self.append_batch(pass, start..end, BlendMode::SrcOver, bounds);
        }
    }
}
