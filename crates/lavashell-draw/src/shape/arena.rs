// SPDX-License-Identifier: GPL-3.0-only
mod compare;

use super::{FieldShape, PathShape, RoundedRectShape};
use crate::DrawError;
use crate::clip::ClipSide;
use crate::geometry::PixelRect;
use std::ops::Range;
use std::sync::Arc;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct ShapeId(usize);

impl ShapeId {
    #[inline]
    pub(crate) const fn shifted(self, base: usize) -> Self {
        Self(self.0 + base)
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum ClipOutline {
    RoundedRect(ShapeId),
    Path(PathShape),
    Field(FieldShape),
}

#[derive(Clone, Debug, PartialEq)]
pub struct OutlineClip {
    outline: ClipOutline,
    side: ClipSide,
}

impl OutlineClip {
    #[must_use]
    pub const fn outline(&self) -> &ClipOutline {
        &self.outline
    }

    #[must_use]
    pub const fn side(&self) -> ClipSide {
        self.side
    }

    pub(crate) fn shifted(&self, shape_base: usize) -> Self {
        let outline = match &self.outline {
            ClipOutline::RoundedRect(id) => ClipOutline::RoundedRect(id.shifted(shape_base)),
            ClipOutline::Path(path) => ClipOutline::Path(path.clone()),
            ClipOutline::Field(field) => ClipOutline::Field(field.shifted(shape_base)),
        };
        Self {
            outline,
            side: self.side,
        }
    }
}

#[derive(Clone, Copy, Debug)]
pub struct ClipStack {
    bounds: Option<PixelRect>,
    first: usize,
    end: usize,
    first_outline: usize,
    end_outline: usize,
}

impl PartialEq for ClipStack {
    fn eq(&self, other: &Self) -> bool {
        self.identity() == other.identity()
    }
}

impl Eq for ClipStack {}

impl std::hash::Hash for ClipStack {
    fn hash<H: std::hash::Hasher>(&self, state: &mut H) {
        self.identity().hash(state);
    }
}

impl ClipStack {
    #[must_use]
    pub const fn bounds(&self) -> Option<PixelRect> {
        self.bounds
    }

    fn identity(&self) -> (Option<[u64; 4]>, usize, usize, usize, usize) {
        (
            self.bounds.map(PixelRect::edge_bits),
            self.first,
            self.end,
            self.first_outline,
            self.end_outline,
        )
    }

    pub fn shape_ids(self) -> impl ExactSizeIterator<Item = ShapeId> {
        (self.first..self.end).map(ShapeId)
    }

    #[inline]
    pub(crate) const fn shifted(self, shape_base: usize, outline_base: usize) -> Self {
        Self {
            bounds: self.bounds,
            first: self.first + shape_base,
            end: self.end + shape_base,
            first_outline: self.first_outline + outline_base,
            end_outline: self.end_outline + outline_base,
        }
    }
}

#[derive(Clone, Debug)]
enum ShapeChunk {
    Direct {
        base: usize,
        range: Range<usize>,
    },
    Shared {
        base: usize,
        shapes: Arc<[RoundedRectShape]>,
    },
}

impl ShapeChunk {
    const fn base(&self) -> usize {
        match self {
            Self::Direct { base, .. } | Self::Shared { base, .. } => *base,
        }
    }

    fn len(&self) -> usize {
        match self {
            Self::Direct { range, .. } => range.len(),
            Self::Shared { shapes, .. } => shapes.len(),
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct LocalShapeArena {
    arena: ShapeArena,
}

impl LocalShapeArena {
    pub(crate) fn build<T>(
        build: impl FnOnce(&mut ShapeArena) -> Result<T, DrawError>,
    ) -> Result<(Self, T), DrawError> {
        let mut arena = ShapeArena::default();
        let output = build(&mut arena)?;
        Ok((
            Self {
                arena: arena.into_shared(),
            },
            output,
        ))
    }

    pub(crate) const fn as_arena(&self) -> &ShapeArena {
        &self.arena
    }
}

#[derive(Clone, Debug, Default)]
pub struct ShapeArena {
    shape_base: usize,
    total_shapes: usize,
    direct_shapes: Vec<RoundedRectShape>,
    chunks: Vec<ShapeChunk>,
    outline_base: usize,
    outline_clips: Vec<OutlineClip>,
}

impl ShapeArena {
    pub(crate) fn clear(&mut self) {
        self.shape_base = 0;
        self.total_shapes = 0;
        self.direct_shapes.clear();
        self.chunks.clear();
        self.outline_base = 0;
        self.outline_clips.clear();
    }

    fn into_shared(mut self) -> Self {
        if self.direct_shapes.is_empty() && self.chunks.len() <= 1 {
            return self;
        }
        if self.chunks.len() == 1 && matches!(self.chunks[0], ShapeChunk::Direct { .. }) {
            let shapes: Arc<[RoundedRectShape]> =
                Arc::from(std::mem::take(&mut self.direct_shapes));
            let len = shapes.len();
            self.chunks.clear();
            if len > 0 {
                self.chunks.push(ShapeChunk::Shared {
                    base: self.shape_base,
                    shapes,
                });
            }
        }
        self
    }

    fn chunk_slice<'a>(&'a self, chunk: &'a ShapeChunk) -> &'a [RoundedRectShape] {
        match chunk {
            ShapeChunk::Direct { range, .. } => &self.direct_shapes[range.clone()],
            ShapeChunk::Shared { shapes, .. } => shapes,
        }
    }

    fn chunk_index_for(&self, id: usize) -> Option<usize> {
        if let [only] = self.chunks.as_slice() {
            let offset = id.checked_sub(only.base())?;
            return (offset < only.len()).then_some(0);
        }
        let next = self.chunks.partition_point(|chunk| chunk.base() <= id);
        let index = next.checked_sub(1)?;
        let chunk = &self.chunks[index];
        let offset = id.checked_sub(chunk.base())?;
        (offset < chunk.len()).then_some(index)
    }

    fn extend_direct_chunk(&mut self, base: usize, start: usize, end: usize) {
        let added = end - start;
        if added == 0 {
            return;
        }
        if let Some(ShapeChunk::Direct { range, .. }) = self.chunks.last_mut()
            && range.end == start
        {
            range.end = end;
        } else {
            self.chunks.push(ShapeChunk::Direct {
                base,
                range: start..end,
            });
        }
        self.total_shapes += added;
    }

    #[must_use]
    pub const fn shape_count(&self) -> usize {
        self.shape_base + self.total_shapes
    }

    #[must_use]
    pub const fn outline_clip_count(&self) -> usize {
        self.outline_base + self.outline_clips.len()
    }

    fn push_direct(&mut self, shape: &RoundedRectShape) {
        let id = self.shape_count();
        let start = self.direct_shapes.len();
        self.direct_shapes.push(*shape);
        self.extend_direct_chunk(id, start, start + 1);
    }

    pub fn push(&mut self, shape: RoundedRectShape) -> ShapeId {
        let id = self.shape_count();
        self.push_direct(&shape);
        ShapeId(id)
    }

    #[must_use]
    pub fn shape(&self, id: ShapeId) -> Option<&RoundedRectShape> {
        let index = self.chunk_index_for(id.0)?;
        let chunk = self.chunks.get(index)?;
        let offset = id.0.checked_sub(chunk.base())?;
        self.chunk_slice(chunk).get(offset)
    }

    #[must_use]
    pub fn clip_shapes(&self, clip: ClipStack) -> Option<&[RoundedRectShape]> {
        if clip.first == clip.end {
            return Some(&[]);
        }
        let index = self.chunk_index_for(clip.first)?;
        let chunk = self.chunks.get(index)?;
        let start = clip.first.checked_sub(chunk.base())?;
        let end = clip.end.checked_sub(chunk.base())?;
        self.chunk_slice(chunk).get(start..end)
    }

    #[must_use]
    pub fn outline_clips(&self, clip: ClipStack) -> &[OutlineClip] {
        &self.outline_clips
            [clip.first_outline - self.outline_base..clip.end_outline - self.outline_base]
    }

    #[inline]
    pub(crate) fn append(&mut self, local: &LocalShapeArena) -> (usize, usize) {
        let local = &local.arena;
        let shape_base = self.shape_count();
        let outline_base = self.outline_clip_count();
        for chunk in &local.chunks {
            let base = self.shape_count();
            match chunk {
                ShapeChunk::Shared { shapes, .. } if !shapes.is_empty() => {
                    self.total_shapes += shapes.len();
                    self.chunks.push(ShapeChunk::Shared {
                        base,
                        shapes: Arc::clone(shapes),
                    });
                }
                ShapeChunk::Direct { range, .. } if !range.is_empty() => {
                    let start = self.direct_shapes.len();
                    self.direct_shapes
                        .extend_from_slice(&local.direct_shapes[range.clone()]);
                    let end = self.direct_shapes.len();
                    self.extend_direct_chunk(base, start, end);
                }
                ShapeChunk::Shared { .. } | ShapeChunk::Direct { .. } => {}
            }
        }
        if !local.outline_clips.is_empty() {
            self.outline_clips.extend(
                local
                    .outline_clips
                    .iter()
                    .map(|clip| clip.shifted(shape_base)),
            );
        }
        (shape_base, outline_base)
    }

    fn get_outline_clips(&self, clip: ClipStack) -> Option<&[OutlineClip]> {
        let start = clip.first_outline.checked_sub(self.outline_base)?;
        let end = clip.end_outline.checked_sub(self.outline_base)?;
        self.outline_clips.get(start..end)
    }

    pub fn clip_within(
        &mut self,
        outer: Option<ClipStack>,
        shape: RoundedRectShape,
    ) -> Option<ClipStack> {
        let kept = (!shape.equals_its_bounds()).then_some(&shape);
        self.nest(outer, Some(shape.bounds()), kept, None)
    }

    pub(crate) fn clip_by_rounded_rect(
        &mut self,
        outer: Option<ClipStack>,
        shape: &RoundedRectShape,
        side: ClipSide,
    ) -> Option<ClipStack> {
        match side {
            ClipSide::Inside => self.clip_within(outer, *shape),
            ClipSide::Outside => {
                let outline = ClipOutline::RoundedRect(self.push(*shape));
                self.nest(outer, None, None, Some(OutlineClip { outline, side }))
            }
        }
    }

    pub(crate) fn clip_by_path(
        &mut self,
        outer: Option<ClipStack>,
        path: PathShape,
        side: ClipSide,
    ) -> Option<ClipStack> {
        let bounds = match side {
            ClipSide::Inside => Some(path.bounds().covered_pixels()),
            ClipSide::Outside => None,
        };
        let outline = ClipOutline::Path(path);
        self.nest(outer, bounds, None, Some(OutlineClip { outline, side }))
    }

    pub(crate) fn clip_by_field(
        &mut self,
        outer: Option<ClipStack>,
        field: FieldShape,
        side: ClipSide,
    ) -> Option<ClipStack> {
        let bounds = match side {
            ClipSide::Inside => Some(field.bounds().covered_pixels()),
            ClipSide::Outside => None,
        };
        let outline = ClipOutline::Field(field);
        self.nest(outer, bounds, None, Some(OutlineClip { outline, side }))
    }

    fn nest(
        &mut self,
        outer: Option<ClipStack>,
        bounds: Option<PixelRect>,
        shape: Option<&RoundedRectShape>,
        outline: Option<OutlineClip>,
    ) -> Option<ClipStack> {
        let bounds = match (outer.and_then(|outer| outer.bounds), bounds) {
            (Some(outer), Some(bounds)) => Some(outer.intersect(bounds)?),
            (outer, bounds) => outer.or(bounds),
        };
        let first = self.shape_count();
        let first_outline = self.outline_clip_count();
        if let Some(outer) = outer {
            if outer.first < outer.end
                && let Some(index) = self.chunk_index_for(outer.first)
            {
                let base_id = self.shape_count();
                let direct_start = self.direct_shapes.len();
                match &self.chunks[index] {
                    ShapeChunk::Direct { base, range } => {
                        let start = range.start + (outer.first - *base);
                        let end = range.start + (outer.end - *base);
                        self.direct_shapes.extend_from_within(start..end);
                    }
                    ShapeChunk::Shared { base, shapes } => {
                        let shared = Arc::clone(shapes);
                        let start = outer.first - *base;
                        let end = outer.end - *base;
                        self.direct_shapes.extend_from_slice(&shared[start..end]);
                    }
                }
                let direct_end = self.direct_shapes.len();
                self.extend_direct_chunk(base_id, direct_start, direct_end);
            }
            self.outline_clips.extend_from_within(
                outer.first_outline - self.outline_base..outer.end_outline - self.outline_base,
            );
        }
        if let Some(shape) = shape {
            self.push_direct(shape);
        }
        self.outline_clips.extend(outline);
        Some(ClipStack {
            bounds,
            first,
            end: self.shape_count(),
            first_outline,
            end_outline: self.outline_clip_count(),
        })
    }
}
