// SPDX-License-Identifier: GPL-3.0-only
use super::{ExactMemberArea, FieldShape, PathShape, RoundedRectShape};
use crate::DrawError;
use crate::clip::ClipSide;
use crate::geometry::PixelRect;
use std::ops::Range;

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

#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct LocalShapeArena {
    shapes: Vec<RoundedRectShape>,
    outline_clips: Vec<OutlineClip>,
}

impl LocalShapeArena {
    pub(crate) fn build<T>(
        build: impl FnOnce(&mut ShapeArena) -> Result<T, DrawError>,
    ) -> Result<(Self, T), DrawError> {
        let mut arena = ShapeArena::default();
        let output = build(&mut arena)?;
        Ok((
            Self {
                shapes: arena.shapes,
                outline_clips: arena.outline_clips,
            },
            output,
        ))
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct ShapeArena {
    shape_base: usize,
    shapes: Vec<RoundedRectShape>,
    outline_base: usize,
    outline_clips: Vec<OutlineClip>,
}

impl ShapeArena {
    pub(crate) fn clear(&mut self) {
        self.shape_base = 0;
        self.shapes.clear();
        self.outline_base = 0;
        self.outline_clips.clear();
    }

    #[must_use]
    pub const fn shape_count(&self) -> usize {
        self.shape_base + self.shapes.len()
    }

    #[must_use]
    pub const fn outline_clip_count(&self) -> usize {
        self.outline_base + self.outline_clips.len()
    }

    pub fn push(&mut self, shape: RoundedRectShape) -> ShapeId {
        self.shapes.push(shape);
        ShapeId(self.shape_base + self.shapes.len() - 1)
    }

    #[must_use]
    pub fn shape(&self, id: ShapeId) -> &RoundedRectShape {
        &self.shapes[id.0 - self.shape_base]
    }

    #[must_use]
    pub fn clip_shapes(&self, clip: ClipStack) -> &[RoundedRectShape] {
        &self.shapes[clip.first - self.shape_base..clip.end - self.shape_base]
    }

    #[must_use]
    pub fn outline_clips(&self, clip: ClipStack) -> &[OutlineClip] {
        &self.outline_clips
            [clip.first_outline - self.outline_base..clip.end_outline - self.outline_base]
    }

    #[must_use]
    pub fn snapshot(&self, shapes: Range<usize>, outline_clips: Range<usize>) -> Self {
        let shape_range = shapes.start - self.shape_base..shapes.end - self.shape_base;
        let outline_range =
            outline_clips.start - self.outline_base..outline_clips.end - self.outline_base;
        Self {
            shape_base: shapes.start,
            shapes: self.shapes[shape_range].to_vec(),
            outline_base: outline_clips.start,
            outline_clips: self.outline_clips[outline_range].to_vec(),
        }
    }

    #[inline]
    pub(crate) fn append(&mut self, local: &LocalShapeArena) -> (usize, usize) {
        let shape_base = self.shape_count();
        let outline_base = self.outline_clip_count();
        self.shapes.extend_from_slice(&local.shapes);
        self.outline_clips.extend(
            local
                .outline_clips
                .iter()
                .map(|clip| clip.shifted(shape_base)),
        );
        (shape_base, outline_base)
    }

    fn get_shape(&self, id: ShapeId) -> Option<&RoundedRectShape> {
        self.shapes.get(id.0.checked_sub(self.shape_base)?)
    }

    fn get_clip_shapes(&self, clip: ClipStack) -> Option<&[RoundedRectShape]> {
        let start = clip.first.checked_sub(self.shape_base)?;
        let end = clip.end.checked_sub(self.shape_base)?;
        self.shapes.get(start..end)
    }

    fn get_outline_clips(&self, clip: ClipStack) -> Option<&[OutlineClip]> {
        let start = clip.first_outline.checked_sub(self.outline_base)?;
        let end = clip.end_outline.checked_sub(self.outline_base)?;
        self.outline_clips.get(start..end)
    }

    #[must_use]
    pub fn same_shape(&self, id: ShapeId, other_arena: &Self, other: ShapeId) -> bool {
        matches!(
            (self.get_shape(id), other_arena.get_shape(other)),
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
                            self.get_clip_shapes(left),
                            other_arena.get_clip_shapes(right),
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
            self.shapes
                .extend_from_within(outer.first - self.shape_base..outer.end - self.shape_base);
            self.outline_clips.extend_from_within(
                outer.first_outline - self.outline_base..outer.end_outline - self.outline_base,
            );
        }
        self.shapes.extend(shape.copied());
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
