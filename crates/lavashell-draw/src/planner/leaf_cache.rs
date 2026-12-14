// SPDX-License-Identifier: GPL-3.0-only
mod similarity;
mod summary;

use super::{ExecutionPlan, LoweringIdentity, OpenPass};
use crate::DrawError;
use crate::blend::BlendMode;
use crate::fast_hash::FastHashBuilder;
use crate::geometry::AffineTransform;
use crate::placement::Placement;
use crate::primitive::{
    LoweringScope, PathCache, PrimitiveOp, normalized_matrix_bits, similarity_canonical_scale,
};
use crate::scene::{
    CommandKind, LeafId, ResidentLeafId, RetainedLeaf, SceneCommands, SceneItem, SceneScope,
};
use crate::shape::{LocalShapeArena, ShapeArena};
use similarity::{
    CachedSimilarityLeaf, SimilarityLeafKey, SimilarityLeafState, SimilarityReuse,
    build_similarity_leaf, is_similarity_path_leaf, lower_similarity_paths,
};
use std::collections::HashMap;
use std::collections::hash_map::Entry;
pub use summary::LoweredLeafOps;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum CacheRetention {
    UsedThisFrame,
    IdleAfterUse,
    MissedOneFrame,
}

impl CacheRetention {
    fn advance_frame(&mut self) -> bool {
        match *self {
            Self::UsedThisFrame => {
                *self = Self::IdleAfterUse;
                true
            }
            Self::IdleAfterUse => {
                *self = Self::MissedOneFrame;
                true
            }
            Self::MissedOneFrame => false,
        }
    }
}

pub(super) struct CachedEmission {
    pub(super) lowering: Option<LoweringIdentity>,
    pub(super) cached_chunk: Option<usize>,
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
struct LoweredLeafKey {
    resident_id: ResidentLeafId,
    occurrence: u32,
    transform: [u64; 6],
    blend: BlendMode,
}

#[derive(Debug)]
pub(super) struct CachedLoweredLeaf {
    leaf_id: LeafId,
    lowered: LoweredLeafOps,
    culled_count: usize,
    retention: CacheRetention,
}

#[derive(Debug, Default)]
pub(super) struct LeafLoweringCache {
    entries: HashMap<LoweredLeafKey, CachedLoweredLeaf, FastHashBuilder>,
    similarity: HashMap<SimilarityLeafKey, CachedSimilarityLeaf, FastHashBuilder>,
    occurrences: HashMap<ResidentLeafId, u32, FastHashBuilder>,
}

impl LeafLoweringCache {
    fn next_occurrence(&mut self, resident_id: &ResidentLeafId) -> u32 {
        if let Some(count) = self.occurrences.get_mut(resident_id) {
            let current = *count;
            *count = count.saturating_add(1);
            current
        } else {
            self.occurrences.extend([(resident_id.clone(), 1)]);
            0
        }
    }

    pub(super) fn emit_cached(
        &mut self,
        leaf: &RetainedLeaf,
        inside: LoweringScope,
        paths: &mut PathCache,
        plan: &mut ExecutionPlan,
        pass: &OpenPass,
    ) -> Result<CachedEmission, DrawError> {
        let placement = inside.placement();
        let occurrence = self.next_occurrence(leaf.resident_id());
        let exact_key = LoweredLeafKey {
            resident_id: leaf.resident_id().clone(),
            occurrence,
            transform: normalized_matrix_bits(inside.transform),
            blend: inside.blend,
        };
        if let Some(cached) = self.entries.get_mut(&exact_key)
            && cached.leaf_id == *leaf.id()
        {
            cached.retention = CacheRetention::UsedThisFrame;
            return Ok(emit_lowered_leaf(cached, placement, plan, pass));
        }
        if !inside.transform.is_axis_aligned()
            && is_similarity_path_leaf(leaf.commands())
            && let Some(scale) = similarity_canonical_scale(inside.transform)
        {
            let key = SimilarityLeafKey {
                resident_id: leaf.resident_id().clone(),
                occurrence,
                scale,
                blend: inside.blend,
            };
            if let SimilarityReuse::Reused(emitted) =
                self.try_emit_similarity(key, leaf, inside, paths, plan, pass)?
            {
                return Ok(emitted);
            }
        }
        let cached = self.lower_exact(exact_key, leaf, inside.transform, inside.blend, paths)?;
        Ok(emit_lowered_leaf(cached, placement, plan, pass))
    }

    fn try_emit_similarity(
        &mut self,
        key: SimilarityLeafKey,
        leaf: &RetainedLeaf,
        inside: LoweringScope,
        paths: &mut PathCache,
        plan: &mut ExecutionPlan,
        pass: &OpenPass,
    ) -> Result<SimilarityReuse, DrawError> {
        let transform_bits = normalized_matrix_bits(inside.transform);
        let placement = inside.placement();
        match self.similarity.entry(key) {
            Entry::Occupied(occupied) => {
                if occupied.get().leaf_id == *leaf.id() {
                    let entry = occupied.into_mut();
                    entry.retention = CacheRetention::UsedThisFrame;
                    let SimilarityLeafState::Eligible {
                        paths: cached_paths,
                        last_transform,
                        last_ops,
                    } = &mut entry.state
                    else {
                        return Ok(SimilarityReuse::Fallback);
                    };
                    if *last_transform != transform_bits {
                        let Some(ops) = lower_similarity_paths(cached_paths, inside.transform)?
                        else {
                            return Ok(SimilarityReuse::Fallback);
                        };
                        *last_transform = transform_bits;
                        *last_ops = LoweredLeafOps::new(ops, LocalShapeArena::default());
                    }
                    return Ok(SimilarityReuse::Reused(emit_ops_with_lowering(
                        EmittedOps {
                            lowered: last_ops,
                            shape_base: 0,
                            outline_base: 0,
                        },
                        placement,
                        plan,
                        pass,
                    )));
                }
                match build_similarity_leaf(leaf.commands(), inside.transform, paths) {
                    Ok(state) => {
                        let reuse = emit_similarity_state(&state, placement, plan, pass);
                        let entry = occupied.into_mut();
                        entry.leaf_id = leaf.id().clone();
                        entry.state = state;
                        entry.retention = CacheRetention::UsedThisFrame;
                        Ok(reuse)
                    }
                    Err(failure) => {
                        drop(occupied.remove());
                        Err(failure)
                    }
                }
            }
            Entry::Vacant(vacant) => {
                let state = build_similarity_leaf(leaf.commands(), inside.transform, paths)?;
                let inserted = vacant.insert(CachedSimilarityLeaf {
                    leaf_id: leaf.id().clone(),
                    state,
                    retention: CacheRetention::UsedThisFrame,
                });
                Ok(emit_similarity_state(
                    &inserted.state,
                    placement,
                    plan,
                    pass,
                ))
            }
        }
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
                if occupied.get().leaf_id == *leaf.id() {
                    let entry = occupied.into_mut();
                    entry.retention = CacheRetention::UsedThisFrame;
                    return Ok(entry);
                }
                let mut ops = Vec::new();
                match lower_leaf_into(leaf, transform, blend, paths, &mut ops) {
                    Ok((shapes, culled_count)) => {
                        let entry = occupied.into_mut();
                        entry.leaf_id = leaf.id().clone();
                        entry.lowered = LoweredLeafOps::new(ops, shapes);
                        entry.culled_count = culled_count;
                        entry.retention = CacheRetention::UsedThisFrame;
                        Ok(entry)
                    }
                    Err(failure) => {
                        drop(occupied.remove());
                        Err(failure)
                    }
                }
            }
            Entry::Vacant(vacant) => {
                let mut ops = Vec::new();
                let (shapes, culled_count) =
                    lower_leaf_into(leaf, transform, blend, paths, &mut ops)?;
                Ok(vacant.insert(CachedLoweredLeaf {
                    leaf_id: leaf.id().clone(),
                    lowered: LoweredLeafOps::new(ops, shapes),
                    culled_count,
                    retention: CacheRetention::UsedThisFrame,
                }))
            }
        }
    }

    pub(super) fn forget_unused(&mut self) {
        self.occurrences.clear();
        self.entries
            .retain(|_key, cached| cached.retention.advance_frame());
        self.similarity
            .retain(|_key, cached| cached.retention.advance_frame());
    }
}

#[derive(Clone, Copy)]
struct EmittedOps<'a> {
    lowered: &'a LoweredLeafOps,
    shape_base: usize,
    outline_base: usize,
}

fn emit_ops_with_lowering(
    emitted: EmittedOps<'_>,
    placement: Placement,
    plan: &mut ExecutionPlan,
    pass: &OpenPass,
) -> CachedEmission {
    let EmittedOps {
        lowered,
        shape_base,
        outline_base,
    } = emitted;
    let lowering = lowered.lowering();
    let ops = lowered.ops();
    let summary = lowered.ops_summary();
    if ops.is_empty() {
        return CachedEmission {
            lowering: Some(lowering.clone()),
            cached_chunk: None,
        };
    }
    let scissor = match placement.clip().and_then(|clip| clip.bounds()) {
        Some(clip) => pass.scissor.intersect(clip),
        None => Some(pass.scissor),
    };
    let Some(scissor) = scissor else {
        plan.culled_count += ops.len();
        return CachedEmission {
            lowering: None,
            cached_chunk: None,
        };
    };
    let Some(local_union) = summary.all_visible_bounds else {
        plan.culled_count += ops.len();
        return CachedEmission {
            lowering: None,
            cached_chunk: None,
        };
    };
    let placed_union = placement.device_rect(local_union);
    let Some(clipped_union) = placed_union.intersect(scissor) else {
        plan.culled_count += ops.len();
        return CachedEmission {
            lowering: None,
            cached_chunk: None,
        };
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
        let cached_chunk = plan.push_cached_src_over_leaf(
            lowered.clone(),
            shape_base,
            outline_base,
            placement,
            clipped_union,
            pass,
        );
        return CachedEmission {
            lowering: Some(lowering.clone()),
            cached_chunk,
        };
    }
    let ops_before = plan.op_count;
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
    CachedEmission {
        lowering: (plan.op_count - ops_before == ops.len()).then(|| lowering.clone()),
        cached_chunk: None,
    }
}

fn emit_lowered_leaf(
    cached: &CachedLoweredLeaf,
    placement: Placement,
    plan: &mut ExecutionPlan,
    pass: &OpenPass,
) -> CachedEmission {
    let (shape_base, outline_base) = plan.shapes.append(cached.lowered.local_shapes());
    plan.culled_count += cached.culled_count;
    emit_ops_with_lowering(
        EmittedOps {
            lowered: &cached.lowered,
            shape_base,
            outline_base,
        },
        placement,
        plan,
        pass,
    )
}

fn emit_similarity_state(
    state: &SimilarityLeafState,
    placement: Placement,
    plan: &mut ExecutionPlan,
    pass: &OpenPass,
) -> SimilarityReuse {
    match state {
        SimilarityLeafState::Eligible { last_ops, .. } => {
            SimilarityReuse::Reused(emit_ops_with_lowering(
                EmittedOps {
                    lowered: last_ops,
                    shape_base: 0,
                    outline_base: 0,
                },
                placement,
                plan,
                pass,
            ))
        }
        SimilarityLeafState::Ineligible => SimilarityReuse::Fallback,
    }
}

fn lower_leaf_into(
    leaf: &RetainedLeaf,
    transform: AffineTransform,
    blend: BlendMode,
    paths: &mut PathCache,
    ops: &mut Vec<PrimitiveOp>,
) -> Result<(LocalShapeArena, usize), DrawError> {
    let scope = LoweringScope {
        transform,
        clip: None,
        leaf: Some(Placement::ROOT),
        blend,
    };
    LocalShapeArena::build(|shapes| {
        let mut culled_count = 0;
        lower_leaf_commands(
            leaf.commands(),
            scope,
            shapes,
            paths,
            ops,
            &mut culled_count,
        )?;
        Ok(culled_count)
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
