// SPDX-License-Identifier: GPL-3.0-only
use super::SummarizedOps;
use crate::DrawError;
use crate::blend::BlendMode;
use crate::geometry::AffineTransform;
use crate::paint::Paint;
use crate::path::FillRule;
use crate::placement::Placement;
use crate::planner::LoweringIdentity;
use crate::primitive::{
    PathCache, PrimitiveOp, UniformLocalPath, UniformPathStep, normalized_matrix_bits,
};
use crate::scene::{
    CommandKind, LeafId, PrimitiveCommand, ResidentLeafId, SceneCommands, SceneItem, SceneScope,
};

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub(super) struct SimilarityLeafKey {
    pub(super) resident_id: ResidentLeafId,
    pub(super) occurrence: u32,
    pub(super) scale: u64,
    pub(super) blend: BlendMode,
}

#[derive(Debug)]
pub(super) struct CachedSimilarityPath {
    inner_transforms: Box<[AffineTransform]>,
    local: UniformLocalPath,
    rule: FillRule,
    paint: Paint,
    kind: CommandKind,
}

pub(super) enum SimilarityReuse {
    Reused(Option<LoweringIdentity>),
    Fallback,
}

impl CachedSimilarityPath {
    fn push_lowered(
        &self,
        leaf_transform: AffineTransform,
        ops: &mut Vec<PrimitiveOp>,
    ) -> Result<UniformPathStep, DrawError> {
        let mut transform = leaf_transform;
        for &inner in &self.inner_transforms {
            transform = transform
                .concat(inner)
                .map_err(DrawError::lowering(CommandKind::Transform))?;
        }
        self.local
            .push_lowered(transform, self.rule, &self.paint, Placement::ROOT, ops)
            .map_err(DrawError::lowering(self.kind))
    }
}

#[derive(Debug)]
pub(super) enum SimilarityLeafState {
    Eligible {
        paths: Vec<CachedSimilarityPath>,
        last_transform: [u64; 6],
        last_ops: SummarizedOps,
        last_lowering: LoweringIdentity,
    },
    Ineligible,
}

#[derive(Debug)]
pub(super) struct CachedSimilarityLeaf {
    pub(super) leaf_id: LeafId,
    pub(super) state: SimilarityLeafState,
    pub(super) used: bool,
}

pub(super) fn is_similarity_path_leaf(commands: SceneCommands<'_>) -> bool {
    commands.items().all(|item| match item {
        SceneItem::Primitive(
            PrimitiveCommand::FillPath { .. } | PrimitiveCommand::StrokePath { .. },
        ) => true,
        SceneItem::Scoped {
            scope: SceneScope::Transform(_),
            commands,
        } => is_similarity_path_leaf(commands),
        SceneItem::Primitive(_)
        | SceneItem::Scoped { .. }
        | SceneItem::BackdropBlur(_)
        | SceneItem::Retained(_) => false,
    })
}

pub(super) fn lower_similarity_paths(
    paths: &[CachedSimilarityPath],
    leaf_transform: AffineTransform,
) -> Result<Option<Vec<PrimitiveOp>>, DrawError> {
    let mut ops = Vec::with_capacity(paths.len());
    for item in paths {
        match item.push_lowered(leaf_transform, &mut ops)? {
            UniformPathStep::Lowered => {}
            UniformPathStep::Incompatible => return Ok(None),
        }
    }
    Ok(Some(ops))
}

pub(super) fn build_similarity_leaf(
    commands: SceneCommands<'_>,
    leaf_transform: AffineTransform,
    paths: &mut PathCache,
) -> Result<SimilarityLeafState, DrawError> {
    let mut collected = Vec::new();
    let mut ops = Vec::new();
    let mut transform_stack = Vec::new();
    match collect_similarity_paths(
        commands,
        leaf_transform,
        &mut transform_stack,
        paths,
        &mut collected,
        &mut ops,
    )? {
        UniformPathStep::Lowered => Ok(SimilarityLeafState::Eligible {
            paths: collected,
            last_transform: normalized_matrix_bits(leaf_transform),
            last_ops: SummarizedOps::new(ops),
            last_lowering: LoweringIdentity::new(),
        }),
        UniformPathStep::Incompatible => Ok(SimilarityLeafState::Ineligible),
    }
}

fn collect_similarity_paths(
    commands: SceneCommands<'_>,
    current_transform: AffineTransform,
    transform_stack: &mut Vec<AffineTransform>,
    paths: &mut PathCache,
    collected: &mut Vec<CachedSimilarityPath>,
    ops: &mut Vec<PrimitiveOp>,
) -> Result<UniformPathStep, DrawError> {
    for item in commands.items() {
        match item {
            SceneItem::Primitive(primitive) => {
                let (path, stroke, rule, paint, kind) = match primitive {
                    PrimitiveCommand::FillPath { path, rule, paint } => {
                        (path, None, *rule, paint, CommandKind::FillPath)
                    }
                    PrimitiveCommand::StrokePath {
                        path,
                        stroke,
                        paint,
                    } => (
                        path,
                        Some(*stroke),
                        FillRule::NonZero,
                        paint,
                        CommandKind::StrokePath,
                    ),
                    PrimitiveCommand::FillRoundedRect { .. }
                    | PrimitiveCommand::FillBand { .. }
                    | PrimitiveCommand::FillField { .. }
                    | PrimitiveCommand::RoundedShadow(_)
                    | PrimitiveCommand::DrawImage(_)
                    | PrimitiveCommand::DrawGlyphs { .. }
                    | PrimitiveCommand::RunProgram { .. } => {
                        return Ok(UniformPathStep::Incompatible);
                    }
                };
                let Some(local) = paths
                    .uniform_local_path(path, stroke, current_transform)
                    .map_err(DrawError::lowering(kind))?
                else {
                    return Ok(UniformPathStep::Incompatible);
                };
                match local
                    .push_lowered(current_transform, rule, paint, Placement::ROOT, ops)
                    .map_err(DrawError::lowering(kind))?
                {
                    UniformPathStep::Lowered => {}
                    UniformPathStep::Incompatible => {
                        return Ok(UniformPathStep::Incompatible);
                    }
                }
                collected.push(CachedSimilarityPath {
                    inner_transforms: transform_stack.as_slice().into(),
                    local,
                    rule,
                    paint: paint.clone(),
                    kind,
                });
            }
            SceneItem::Scoped {
                scope: SceneScope::Transform(nested),
                commands,
            } => {
                let next_transform = current_transform
                    .concat(*nested)
                    .map_err(DrawError::lowering(CommandKind::Transform))?;
                transform_stack.push(*nested);
                let step = collect_similarity_paths(
                    commands,
                    next_transform,
                    transform_stack,
                    paths,
                    collected,
                    ops,
                )?;
                transform_stack.truncate(transform_stack.len() - 1);
                if matches!(step, UniformPathStep::Incompatible) {
                    return Ok(UniformPathStep::Incompatible);
                }
            }
            SceneItem::Scoped { .. } | SceneItem::BackdropBlur(_) | SceneItem::Retained(_) => {
                return Ok(UniformPathStep::Incompatible);
            }
        }
    }
    Ok(UniformPathStep::Lowered)
}
