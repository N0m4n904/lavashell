// SPDX-License-Identifier: GPL-3.0-only
use crate::blend::BlendMode;
use crate::geometry::PixelRect;
use crate::planner::LoweringIdentity;
use crate::primitive::PrimitiveOp;
use crate::shape::{LocalShapeArena, ShapeArena};
use std::sync::Arc;

#[derive(Clone, Copy, Debug)]
pub(crate) struct OpsSummary {
    pub(crate) all_visible_bounds: Option<PixelRect>,
    pub(crate) min_span: f64,
    pub(crate) all_ops_non_empty: bool,
    pub(crate) all_src_over: bool,
    pub(crate) reads_destination: bool,
}

impl OpsSummary {
    fn of(ops: &[PrimitiveOp]) -> Self {
        let mut all_visible_bounds: Option<PixelRect> = None;
        let mut min_span = f64::INFINITY;
        let mut all_ops_non_empty = true;
        let mut all_src_over = true;
        let mut reads_destination = false;
        for op in ops {
            if op.blend() != BlendMode::SrcOver {
                all_src_over = false;
            }
            if op.reads_destination() {
                reads_destination = true;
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
            reads_destination,
        }
    }
}

#[derive(Debug)]
pub(super) struct SharedLoweredLeaf {
    lowering: LoweringIdentity,
    pub(super) ops: Vec<PrimitiveOp>,
    shapes: LocalShapeArena,
    summary: OpsSummary,
}

#[derive(Clone, Debug)]
pub struct LoweredLeafOps(pub(super) Arc<SharedLoweredLeaf>);

impl LoweredLeafOps {
    pub(crate) fn new(ops: Vec<PrimitiveOp>, shapes: LocalShapeArena) -> Self {
        let summary = OpsSummary::of(&ops);
        Self(Arc::new(SharedLoweredLeaf {
            lowering: LoweringIdentity::new(),
            ops,
            shapes,
            summary,
        }))
    }

    #[must_use]
    pub fn lowering(&self) -> &LoweringIdentity {
        &self.0.lowering
    }

    #[must_use]
    pub fn ops(&self) -> &[PrimitiveOp] {
        &self.0.ops
    }

    #[must_use]
    pub fn shapes(&self) -> &ShapeArena {
        self.0.shapes.as_arena()
    }

    #[must_use]
    pub fn reads_destination(&self) -> bool {
        self.0.summary.reads_destination
    }

    pub(crate) fn ops_summary(&self) -> OpsSummary {
        self.0.summary
    }

    pub(crate) fn local_shapes(&self) -> &LocalShapeArena {
        &self.0.shapes
    }
}
