// SPDX-License-Identifier: GPL-3.0-only
use super::{ClipOutline, ClipStack, OutlineClip, ShapeArena, ShapeChunk, ShapeId};
use crate::geometry::PixelRect;
use crate::shape::{ExactMemberArea, FieldShape};
use std::ops::Range;
use std::sync::Arc;

impl PartialEq for ShapeArena {
    fn eq(&self, other: &Self) -> bool {
        if self.shape_base != other.shape_base
            || self.total_shapes != other.total_shapes
            || self.outline_base != other.outline_base
            || self.outline_clips != other.outline_clips
        {
            return false;
        }
        let mut left_chunk = 0;
        let mut left_offset = 0;
        let mut right_chunk = 0;
        let mut right_offset = 0;
        while left_chunk < self.chunks.len() && right_chunk < other.chunks.len() {
            let left = self.chunk_slice(&self.chunks[left_chunk]);
            let right = other.chunk_slice(&other.chunks[right_chunk]);
            if left_offset == 0
                && right_offset == 0
                && let (
                    ShapeChunk::Shared { shapes: ls, .. },
                    ShapeChunk::Shared { shapes: rs, .. },
                ) = (&self.chunks[left_chunk], &other.chunks[right_chunk])
                && Arc::ptr_eq(ls, rs)
            {
                left_chunk += 1;
                right_chunk += 1;
                continue;
            }
            let step = (left.len() - left_offset).min(right.len() - right_offset);
            if left[left_offset..left_offset + step] != right[right_offset..right_offset + step] {
                return false;
            }
            left_offset += step;
            right_offset += step;
            if left_offset == left.len() {
                left_chunk += 1;
                left_offset = 0;
            }
            if right_offset == right.len() {
                right_chunk += 1;
                right_offset = 0;
            }
        }
        left_chunk == self.chunks.len() && right_chunk == other.chunks.len()
    }
}

impl ShapeArena {
    #[must_use]
    pub fn snapshot(&self, shapes: Range<usize>, outline_clips: Range<usize>) -> Option<Self> {
        let outline_start = outline_clips.start.checked_sub(self.outline_base)?;
        let outline_end = outline_clips.end.checked_sub(self.outline_base)?;
        let outline_clips_vec = self.outline_clips.get(outline_start..outline_end)?.to_vec();
        if shapes.start > shapes.end
            || shapes.start < self.shape_base
            || shapes.end > self.shape_count()
        {
            return None;
        }
        if shapes.is_empty() {
            return Some(Self {
                shape_base: shapes.start,
                total_shapes: 0,
                direct_shapes: Vec::new(),
                chunks: Vec::new(),
                outline_base: outline_clips.start,
                outline_clips: outline_clips_vec,
            });
        }
        if let Some(index) = self.chunk_index_for(shapes.start)
            && let ShapeChunk::Shared {
                base,
                shapes: shared,
            } = &self.chunks[index]
            && *base == shapes.start
            && *base + shared.len() == shapes.end
        {
            return Some(Self {
                shape_base: shapes.start,
                total_shapes: shared.len(),
                direct_shapes: Vec::new(),
                chunks: vec![ShapeChunk::Shared {
                    base: shapes.start,
                    shapes: Arc::clone(shared),
                }],
                outline_base: outline_clips.start,
                outline_clips: outline_clips_vec,
            });
        }
        let mut copied = Vec::with_capacity(shapes.len());
        let mut cursor = shapes.start;
        while cursor < shapes.end {
            let index = self.chunk_index_for(cursor)?;
            let chunk = &self.chunks[index];
            let slice = self.chunk_slice(chunk);
            let offset = cursor - chunk.base();
            let take = (slice.len() - offset).min(shapes.end - cursor);
            copied.extend_from_slice(&slice[offset..offset + take]);
            cursor += take;
        }
        let len = copied.len();
        let chunks = vec![ShapeChunk::Direct {
            base: shapes.start,
            range: 0..len,
        }];
        Some(Self {
            shape_base: shapes.start,
            total_shapes: len,
            direct_shapes: copied,
            chunks,
            outline_base: outline_clips.start,
            outline_clips: outline_clips_vec,
        })
    }

    #[must_use]
    pub fn same_shape(&self, id: ShapeId, other_arena: &Self, other: ShapeId) -> bool {
        matches!(
            (self.shape(id), other_arena.shape(other)),
            (Some(left), Some(right)) if left == right
        )
    }

    #[must_use]
    pub fn same_clip(
        &self,
        clip: Option<ClipStack>,
        other_arena: &Self,
        other: Option<ClipStack>,
    ) -> bool {
        match (clip, other) {
            (None, None) => true,
            (Some(left), Some(right)) => {
                left.bounds.map(PixelRect::edge_bits) == right.bounds.map(PixelRect::edge_bits)
                    && matches!(
                        (
                            self.clip_shapes(left),
                            other_arena.clip_shapes(right),
                            self.get_outline_clips(left),
                            other_arena.get_outline_clips(right),
                        ),
                        (Some(ls), Some(rs), Some(lo), Some(ro))
                            if ls == rs
                                && lo.len() == ro.len()
                                && lo
                                    .iter()
                                    .zip(ro)
                                    .all(|(a, b)| self.same_outline_clip(a, other_arena, b))
                    )
            }
            (Some(_), None) | (None, Some(_)) => false,
        }
    }

    #[must_use]
    pub fn same_field(&self, field: &FieldShape, other_arena: &Self, other: &FieldShape) -> bool {
        field.field() == other.field()
            && field.area() == other.area()
            && field.local_from_device() == other.local_from_device()
            && field.reached() == other.reached()
            && field.bounds() == other.bounds()
            && field.members().len() == other.members().len()
            && field.members().iter().zip(other.members()).all(|(a, b)| {
                a.reach() == b.reach()
                    && match (a.exact(), b.exact()) {
                        (None, None) => true,
                        (Some(ExactMemberArea::Rings(la)), Some(ExactMemberArea::Rings(rb))) => {
                            la.len() == rb.len()
                                && la.iter().zip(rb).all(|(&id, &other_id)| {
                                    self.same_shape(id, other_arena, other_id)
                                })
                        }
                        (
                            Some(ExactMemberArea::Polygon(la)),
                            Some(ExactMemberArea::Polygon(rb)),
                        ) => la == rb,
                        (None, Some(_))
                        | (Some(_), None)
                        | (Some(ExactMemberArea::Rings(_)), Some(ExactMemberArea::Polygon(_)))
                        | (Some(ExactMemberArea::Polygon(_)), Some(ExactMemberArea::Rings(_))) => {
                            false
                        }
                    }
            })
    }

    fn same_outline_clip(
        &self,
        clip: &OutlineClip,
        other_arena: &Self,
        other: &OutlineClip,
    ) -> bool {
        if clip.side != other.side {
            return false;
        }
        match (&clip.outline, &other.outline) {
            (ClipOutline::RoundedRect(a), ClipOutline::RoundedRect(b)) => {
                self.same_shape(*a, other_arena, *b)
            }
            (ClipOutline::Path(a), ClipOutline::Path(b)) => a == b,
            (ClipOutline::Field(a), ClipOutline::Field(b)) => self.same_field(a, other_arena, b),
            (ClipOutline::RoundedRect(_), ClipOutline::Path(_) | ClipOutline::Field(_))
            | (ClipOutline::Path(_), ClipOutline::RoundedRect(_) | ClipOutline::Field(_))
            | (ClipOutline::Field(_), ClipOutline::RoundedRect(_) | ClipOutline::Path(_)) => false,
        }
    }
}
