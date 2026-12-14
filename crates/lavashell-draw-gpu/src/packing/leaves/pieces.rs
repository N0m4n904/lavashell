// SPDX-License-Identifier: GPL-3.0-only
use super::PackedLeaf;
use crate::error::GpuDrawError;
use crate::frame_inputs::ExternalSamplingKey;
use crate::packing::geometry::OpPiece;
use crate::packing::needs::PieceNeeds;
use crate::packing::outlines::{ClipRegion, encloses};
use crate::packing::{Packing, RangeId};
use lavashell_draw::{ExecutionPlan, Placement};
use std::ops::Range;
use std::sync::Arc;

#[derive(Clone, Copy)]
pub(in crate::packing) enum LeafClipInterior {
    PerPiece,
    ZeroNeeds {
        placement: Placement,
        encloses_box: bool,
    },
}

impl LeafClipInterior {
    pub(in crate::packing) fn fast_for(self, target: Placement) -> Option<(Placement, bool)> {
        match self {
            Self::ZeroNeeds {
                placement,
                encloses_box,
            } if target == placement => Some((placement, encloses_box)),
            Self::PerPiece | Self::ZeroNeeds { .. } => None,
        }
    }
}

pub(in crate::packing) struct LeafPiecesCursor<Sampling> {
    index: usize,
    ops: Range<usize>,
    packed: Arc<PackedLeaf<Sampling>>,
    clip_interior: LeafClipInterior,
}

pub(in crate::packing) enum OpPieces<'pieces, Sampling> {
    Leaf {
        range: RangeId,
        pieces: &'pieces [OpPiece<Sampling>],
    },
    Frame(Vec<OpPiece<Sampling>>),
}

impl<Sampling: ExternalSamplingKey> LeafPiecesCursor<Sampling> {
    pub(in crate::packing) fn select<'cursor>(
        cursor: &'cursor mut Option<Self>,
        packing: &mut Packing<'_, Sampling>,
        plan: &ExecutionPlan,
        op: usize,
    ) -> Result<Option<(OpPieces<'cursor, Sampling>, LeafClipInterior)>, GpuDrawError> {
        if !cursor.as_ref().is_some_and(|held| held.ops.contains(&op)) {
            let hint = cursor.as_ref().map(|held| held.index + 1);
            *cursor = Self::for_op(packing, plan, op, hint)?;
        }
        let Some(held) = cursor.as_ref() else {
            return Ok(None);
        };
        let Some(pieces) = held.packed.pieces.get(op - held.ops.start) else {
            return Ok(None);
        };
        Ok(Some((
            OpPieces::Leaf {
                range: RangeId::Leaf(held.index),
                pieces: pieces.as_slice(),
            },
            held.clip_interior,
        )))
    }

    fn for_op(
        packing: &mut Packing<'_, Sampling>,
        plan: &ExecutionPlan,
        op: usize,
        hint: Option<usize>,
    ) -> Result<Option<Self>, GpuDrawError> {
        let leaves = plan.leaves();
        let index =
            match hint.filter(|&i| leaves.get(i).is_some_and(|leaf| leaf.ops().contains(&op))) {
                Some(i) => i,
                None => leaves.partition_point(|leaf| leaf.ops().end <= op),
            };
        let Some(leaf) = leaves.get(index).filter(|leaf| leaf.ops().contains(&op)) else {
            return Ok(None);
        };
        let Some(placed) = packing.data.leaves.get(index) else {
            return Ok(None);
        };
        let packed = Arc::clone(&placed.packed);
        let clip_interior = leaf_clip_interior(packing, &packed, leaf.placement())?;
        Ok(Some(Self {
            index,
            ops: leaf.ops(),
            packed,
            clip_interior,
        }))
    }
}

pub(in crate::packing) fn leaf_clip_interior<Sampling: ExternalSamplingKey>(
    packing: &mut Packing<'_, Sampling>,
    packed: &PackedLeaf<Sampling>,
    placement: Placement,
) -> Result<LeafClipInterior, GpuDrawError> {
    let Some(local_bounds) = packed.local_drawn_bounds else {
        return Ok(LeafClipInterior::ZeroNeeds {
            placement,
            encloses_box: true,
        });
    };
    let Some(clip) = placement.clip() else {
        return Ok(LeafClipInterior::ZeroNeeds {
            placement,
            encloses_box: true,
        });
    };
    let placed_bounds = placement.device_rect(local_bounds);
    let needs = packing.clip_needs_within(Some(clip), ClipRegion::rect(placed_bounds))?;
    if needs != PieceNeeds::default() {
        return Ok(LeafClipInterior::PerPiece);
    }
    let encloses_box = packed.all_drawn_non_empty
        && clip
            .bounds()
            .is_none_or(|bounds| encloses(bounds, placed_bounds));
    Ok(LeafClipInterior::ZeroNeeds {
        placement,
        encloses_box,
    })
}

impl<Sampling: ExternalSamplingKey> OpPieces<'_, Sampling> {
    pub(in crate::packing) const fn is_empty(&self) -> bool {
        match self {
            Self::Leaf { pieces, .. } => pieces.is_empty(),
            Self::Frame(pieces) => pieces.is_empty(),
        }
    }

    pub(in crate::packing) fn iter(&self) -> impl Iterator<Item = (RangeId, &OpPiece<Sampling>)> {
        let (pieces, override_range) = match self {
            Self::Leaf { range, pieces } => (*pieces, Some(*range)),
            Self::Frame(pieces) => (pieces.as_slice(), None),
        };
        pieces
            .iter()
            .map(move |piece| (override_range.unwrap_or(piece.range), piece))
    }

    pub(in crate::packing) fn into_owned_pieces(self) -> Vec<OpPiece<Sampling>> {
        match self {
            Self::Frame(pieces) => pieces,
            Self::Leaf { range, pieces } => pieces
                .iter()
                .map(|piece| OpPiece {
                    range,
                    ..piece.clone()
                })
                .collect(),
        }
    }

    pub(in crate::packing) fn with_patched_slice<T>(
        &self,
        use_slice: impl FnOnce(&[OpPiece<Sampling>]) -> T,
    ) -> T {
        match self {
            Self::Frame(pieces) => use_slice(pieces.as_slice()),
            Self::Leaf {
                range,
                pieces: [piece],
            } => use_slice(&[OpPiece {
                range: *range,
                ..piece.clone()
            }]),
            Self::Leaf { pieces: [], .. } => use_slice(&[]),
            Self::Leaf { range, pieces } => {
                let owned: Vec<_> = pieces
                    .iter()
                    .map(|piece| OpPiece {
                        range: *range,
                        ..piece.clone()
                    })
                    .collect();
                use_slice(&owned)
            }
        }
    }
}
