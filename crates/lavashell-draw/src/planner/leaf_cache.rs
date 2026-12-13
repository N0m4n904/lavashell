// SPDX-License-Identifier: GPL-3.0-only
mod similarity;

use super::{ExecutionPlan, LoweringIdentity, OpenPass};
use crate::DrawError;
use crate::blend::BlendMode;
use crate::fast_hash::FastHashBuilder;
use crate::geometry::{AffineTransform, PixelRect};
use crate::placement::Placement;
use crate::primitive::{
    LoweringScope, PathCache, PrimitiveOp, normalized_matrix_bits, similarity_canonical_scale,
};
use crate::scene::{CommandKind, LeafId, RetainedLeaf, SceneCommands, SceneItem, SceneScope};
use crate::shape::{LocalShapeArena, ShapeArena};
use similarity::{
    CachedSimilarityLeaf, SimilarityLeafKey, SimilarityLeafState, SimilarityReuse,
    build_similarity_leaf, is_similarity_path_leaf, lower_similarity_paths,
};
use std::collections::HashMap;
use std::collections::hash_map::Entry;

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
struct LoweredLeafKey {
    id: LeafId,
    transform: [u64; 6],
    blend: BlendMode,
}

#[derive(Clone, Copy, Debug)]
struct OpsSummary {
    all_visible_bounds: Option<PixelRect>,
    min_span: f64,
    all_ops_non_empty: bool,
    all_src_over: bool,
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
    ops: Vec<PrimitiveOp>,
    summary: OpsSummary,
}

impl SummarizedOps {
    pub(super) fn new(ops: Vec<PrimitiveOp>) -> Self {
        let summary = OpsSummary::of(&ops);
        Self { ops, summary }
    }

    fn ops(&self) -> &[PrimitiveOp] {
        &self.ops
    }

    const fn summary(&self) -> OpsSummary {
        self.summary
    }
}

#[derive(Debug)]
pub(super) struct CachedLoweredLeaf {
    lowering: LoweringIdentity,
    ops: SummarizedOps,
    shapes: LocalShapeArena,
    culled_count: usize,
    used: bool,
}

#[derive(Debug, Default)]
pub(super) struct LeafLoweringCache {
    entries: HashMap<LoweredLeafKey, CachedLoweredLeaf, FastHashBuilder>,
    similarity: HashMap<SimilarityLeafKey, CachedSimilarityLeaf, FastHashBuilder>,
}

impl LeafLoweringCache {
    pub(super) fn emit_cached(
        &mut self,
        leaf: &RetainedLeaf,
        inside: LoweringScope,
        paths: &mut PathCache,
        plan: &mut ExecutionPlan,
        pass: &OpenPass,
    ) -> Result<Option<LoweringIdentity>, DrawError> {
        let placement = inside.placement();
        let exact_key = LoweredLeafKey {
            id: leaf.id().clone(),
            transform: normalized_matrix_bits(inside.transform),
            blend: inside.blend,
        };
        if let Some(cached) = self.entries.get_mut(&exact_key) {
            cached.used = true;
            return Ok(emit_lowered_leaf(cached, placement, plan, pass));
        }
        if !inside.transform.is_axis_aligned()
            && is_similarity_path_leaf(leaf.commands())
            && let Some(scale) = similarity_canonical_scale(inside.transform)
            && let SimilarityReuse::Reused(lowering) =
                self.try_emit_similarity(leaf, inside, scale, paths, plan, pass)?
        {
            return Ok(lowering);
        }
        let cached = self.lower_exact(exact_key, leaf, inside.transform, inside.blend, paths)?;
        Ok(emit_lowered_leaf(cached, placement, plan, pass))
    }

    fn try_emit_similarity(
        &mut self,
        leaf: &RetainedLeaf,
        inside: LoweringScope,
        scale: u64,
        paths: &mut PathCache,
        plan: &mut ExecutionPlan,
        pass: &OpenPass,
    ) -> Result<SimilarityReuse, DrawError> {
        let key = SimilarityLeafKey {
            id: leaf.id().clone(),
            scale,
            blend: inside.blend,
        };
        let transform_bits = normalized_matrix_bits(inside.transform);
        let placement = inside.placement();
        if let Some(entry) = self.similarity.get_mut(&key) {
            entry.used = true;
            let SimilarityLeafState::Eligible {
                paths: cached_paths,
                last_transform,
                last_ops,
                last_lowering,
            } = &mut entry.state
            else {
                return Ok(SimilarityReuse::Fallback);
            };
            if *last_transform != transform_bits {
                let Some(ops) = lower_similarity_paths(cached_paths, inside.transform)? else {
                    return Ok(SimilarityReuse::Fallback);
                };
                *last_transform = transform_bits;
                *last_ops = SummarizedOps::new(ops);
                *last_lowering = LoweringIdentity::new();
            }
            return Ok(SimilarityReuse::Reused(emit_ops_with_lowering(
                EmittedOps {
                    ops: last_ops,
                    shape_base: 0,
                    outline_base: 0,
                    lowering: last_lowering,
                },
                placement,
                plan,
                pass,
            )));
        }
        let state = build_similarity_leaf(leaf.commands(), inside.transform, paths)?;
        let reuse = match &state {
            SimilarityLeafState::Eligible {
                last_ops,
                last_lowering,
                ..
            } => SimilarityReuse::Reused(emit_ops_with_lowering(
                EmittedOps {
                    ops: last_ops,
                    shape_base: 0,
                    outline_base: 0,
                    lowering: last_lowering,
                },
                placement,
                plan,
                pass,
            )),
            SimilarityLeafState::Ineligible => SimilarityReuse::Fallback,
        };
        self.similarity
            .extend([(key, CachedSimilarityLeaf { state, used: true })]);
        Ok(reuse)
    }

    fn lower_exact(
        &mut self,
        key: LoweredLeafKey,
        leaf: &RetainedLeaf,
        transform: AffineTransform,
        blend: BlendMode,
        paths: &mut PathCache,
    ) -> Result<&CachedLoweredLeaf, DrawError> {
        match self.entries.entry(key) {
            Entry::Occupied(occupied) => {
                let entry = occupied.into_mut();
                entry.used = true;
                Ok(entry)
            }
            Entry::Vacant(vacant) => {
                let scope = LoweringScope {
                    transform,
                    clip: None,
                    leaf: Some(Placement::ROOT),
                    blend,
                };
                let (shapes, (ops, culled_count)) = LocalShapeArena::build(|shapes| {
                    let mut ops = Vec::new();
                    let mut culled_count = 0;
                    lower_leaf_commands(
                        leaf.commands(),
                        scope,
                        shapes,
                        paths,
                        &mut ops,
                        &mut culled_count,
                    )?;
                    Ok((ops, culled_count))
                })?;
                Ok(vacant.insert(CachedLoweredLeaf {
                    lowering: LoweringIdentity::new(),
                    ops: SummarizedOps::new(ops),
                    shapes,
                    culled_count,
                    used: true,
                }))
            }
        }
    }

    pub(super) fn forget_unused(&mut self) {
        self.entries
            .retain(|_key, cached| std::mem::take(&mut cached.used));
        self.similarity
            .retain(|_key, cached| std::mem::take(&mut cached.used));
    }
}

#[derive(Clone, Copy)]
struct EmittedOps<'a> {
    ops: &'a SummarizedOps,
    shape_base: usize,
    outline_base: usize,
    lowering: &'a LoweringIdentity,
}

fn emit_ops_with_lowering(
    emitted: EmittedOps<'_>,
    placement: Placement,
    plan: &mut ExecutionPlan,
    pass: &OpenPass,
) -> Option<LoweringIdentity> {
    let EmittedOps {
        ops: summarized,
        shape_base,
        outline_base,
        lowering,
    } = emitted;
    let ops = summarized.ops();
    let summary = summarized.summary();
    if ops.is_empty() {
        return Some(lowering.clone());
    }
    let scissor = match placement.clip().and_then(|clip| clip.bounds()) {
        Some(clip) => pass.scissor.intersect(clip),
        None => Some(pass.scissor),
    };
    let Some(scissor) = scissor else {
        plan.culled_count += ops.len();
        return None;
    };
    let Some(local_union) = summary.all_visible_bounds else {
        plan.culled_count += ops.len();
        return None;
    };
    let placed_union = placement.device_rect(local_union);
    let Some(clipped_union) = placed_union.intersect(scissor) else {
        plan.culled_count += ops.len();
        return None;
    };
    let max_coord = placed_union
        .min_x()
        .abs()
        .max(placed_union.max_x().abs())
        .max(placed_union.min_y().abs())
        .max(placed_union.max_y().abs());
    if scissor.encloses(placed_union)
        && summary.all_ops_non_empty
        && summary.all_src_over
        && max_coord * f64::EPSILON < summary.min_span
    {
        plan.extend_src_over_ops(
            ops.iter()
                .map(|op| op.rebased(shape_base, outline_base, placement)),
            clipped_union,
            pass,
        );
        return Some(lowering.clone());
    }
    let ops_before = plan.ops.len();
    for op in ops {
        let bounds = op
            .visible_local_bounds()
            .map(|local| placement.device_rect(local));
        plan.push_visible_op(
            bounds,
            scissor,
            || op.rebased(shape_base, outline_base, placement),
            pass,
        );
    }
    (plan.ops.len() - ops_before == ops.len()).then(|| lowering.clone())
}

fn emit_lowered_leaf(
    cached: &CachedLoweredLeaf,
    placement: Placement,
    plan: &mut ExecutionPlan,
    pass: &OpenPass,
) -> Option<LoweringIdentity> {
    let (shape_base, outline_base) = plan.shapes.append(&cached.shapes);
    plan.culled_count += cached.culled_count;
    emit_ops_with_lowering(
        EmittedOps {
            ops: &cached.ops,
            shape_base,
            outline_base,
            lowering: &cached.lowering,
        },
        placement,
        plan,
        pass,
    )
}

pub(super) fn is_cacheable_leaf(commands: SceneCommands<'_>) -> bool {
    commands.items().all(|item| match item {
        SceneItem::Primitive(_) => true,
        SceneItem::Scoped {
            scope: SceneScope::Clip(_) | SceneScope::Transform(_),
            commands,
        } => is_cacheable_leaf(commands),
        SceneItem::Scoped {
            scope: SceneScope::Group(_) | SceneScope::Timed(_) | SceneScope::Discarded,
            ..
        }
        | SceneItem::BackdropBlur(_)
        | SceneItem::Retained(_) => false,
    })
}

fn lower_leaf_commands(
    commands: SceneCommands<'_>,
    scope: LoweringScope,
    shapes: &mut ShapeArena,
    paths: &mut PathCache,
    ops: &mut Vec<PrimitiveOp>,
    culled_count: &mut usize,
) -> Result<(), DrawError> {
    for item in commands.items() {
        match item {
            SceneItem::Primitive(primitive) => {
                if let Some(op) = PrimitiveOp::lower(primitive, scope, shapes, paths)? {
                    ops.push(op);
                }
            }
            SceneItem::Scoped {
                scope: SceneScope::Clip(clip),
                commands,
            } => {
                let clipped = scope
                    .clipped_by(clip, shapes, paths)
                    .map_err(DrawError::lowering(CommandKind::Clip))?;
                if let Some(clipped) = clipped {
                    lower_leaf_commands(commands, clipped, shapes, paths, ops, culled_count)?;
                } else {
                    *culled_count += 1;
                }
            }
            SceneItem::Scoped {
                scope: SceneScope::Transform(inner),
                commands,
            } => {
                let transform = scope
                    .transform
                    .concat(*inner)
                    .map_err(DrawError::lowering(CommandKind::Transform))?;
                lower_leaf_commands(
                    commands,
                    LoweringScope { transform, ..scope },
                    shapes,
                    paths,
                    ops,
                    culled_count,
                )?;
            }
            SceneItem::Scoped {
                scope: SceneScope::Group(_) | SceneScope::Timed(_) | SceneScope::Discarded,
                ..
            }
            | SceneItem::BackdropBlur(_)
            | SceneItem::Retained(_) => {}
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests;
