// SPDX-License-Identifier: GPL-3.0-only
use crate::blend::BlendMode;
use crate::geometry::PixelRect;
use crate::primitive::PrimitiveOp;

#[derive(Clone, Copy, Debug)]
pub(super) struct OpsSummary {
    pub(super) all_visible_bounds: Option<PixelRect>,
    pub(super) min_span: f64,
    pub(super) all_ops_non_empty: bool,
    pub(super) all_src_over: bool,
}

impl OpsSummary {
    fn of(ops: &[PrimitiveOp]) -> Self {
        let mut all_visible_bounds: Option<PixelRect> = None;
        let mut min_span = f64::INFINITY;
        let mut all_ops_non_empty = true;
        let mut all_src_over = true;
        for op in ops {
            if op.blend() != BlendMode::SrcOver {
                all_src_over = false;
            }
            match op.visible_local_bounds() {
                Some(bounds) => {
                    min_span = min_span.min(bounds.width().min(bounds.height()));
                    all_visible_bounds = Some(match all_visible_bounds {
                        Some(union) => union.union(bounds),
                        None => bounds,
                    });
                }
                None => all_ops_non_empty = false,
            }
        }
        Self {
            all_visible_bounds,
            min_span,
            all_ops_non_empty,
            all_src_over,
        }
    }
}

#[derive(Debug)]
pub(super) struct SummarizedOps {
    pub(super) ops: Vec<PrimitiveOp>,
    summary: OpsSummary,
}

impl SummarizedOps {
    pub(super) fn new(ops: Vec<PrimitiveOp>) -> Self {
        let summary = OpsSummary::of(&ops);
        Self { ops, summary }
    }

    pub(super) fn ops(&self) -> &[PrimitiveOp] {
        &self.ops
    }

    pub(super) fn take_cleared(&mut self) -> Vec<PrimitiveOp> {
        let mut ops = std::mem::take(&mut self.ops);
        ops.clear();
        ops
    }

    pub(super) const fn summary(&self) -> OpsSummary {
        self.summary
    }
}
