// SPDX-License-Identifier: GPL-3.0-only
use super::{PrimitiveOp, PrimitivePaint, PrimitiveShape};
use crate::DrawError;
use crate::geometry::{PixelExtent, PixelRect};
use crate::placement::Placement;
use crate::program::DeviceProgramRead;
use crate::shape::ShapeArena;

impl PrimitiveShape {
    pub(crate) fn same_in(
        &self,
        shapes: &ShapeArena,
        other: &Self,
        other_shapes: &ShapeArena,
    ) -> bool {
        match (self, other) {
            (Self::RoundedRect(a), Self::RoundedRect(b)) => shapes.same_shape(*a, other_shapes, *b),
            (
                Self::Band { outer, inner },
                Self::Band {
                    outer: other_outer,
                    inner: other_inner,
                },
            ) => {
                shapes.same_shape(*outer, other_shapes, *other_outer)
                    && shapes.same_shape(*inner, other_shapes, *other_inner)
            }
            (Self::Field(a), Self::Field(b)) => shapes.same_field(a, other_shapes, b),
            (Self::Path(a), Self::Path(b)) => a == b,
            (
                Self::Shadow { caster, params },
                Self::Shadow {
                    caster: other_caster,
                    params: other_params,
                },
            ) => params == other_params && shapes.same_shape(*caster, other_shapes, *other_caster),
            (Self::Glyphs(a), Self::Glyphs(b)) => a == b,
            (
                Self::RoundedRect(_),
                Self::Band { .. }
                | Self::Field(_)
                | Self::Path(_)
                | Self::Shadow { .. }
                | Self::Glyphs(_),
            )
            | (
                Self::Band { .. },
                Self::RoundedRect(_)
                | Self::Field(_)
                | Self::Path(_)
                | Self::Shadow { .. }
                | Self::Glyphs(_),
            )
            | (
                Self::Field(_),
                Self::RoundedRect(_)
                | Self::Band { .. }
                | Self::Path(_)
                | Self::Shadow { .. }
                | Self::Glyphs(_),
            )
            | (
                Self::Path(_),
                Self::RoundedRect(_)
                | Self::Band { .. }
                | Self::Field(_)
                | Self::Shadow { .. }
                | Self::Glyphs(_),
            )
            | (
                Self::Shadow { .. },
                Self::RoundedRect(_)
                | Self::Band { .. }
                | Self::Field(_)
                | Self::Path(_)
                | Self::Glyphs(_),
            )
            | (
                Self::Glyphs(_),
                Self::RoundedRect(_)
                | Self::Band { .. }
                | Self::Field(_)
                | Self::Path(_)
                | Self::Shadow { .. },
            ) => false,
        }
    }

    #[inline]
    pub(crate) fn shifted(&self, shape_base: usize) -> Self {
        match self {
            Self::RoundedRect(id) => Self::RoundedRect(id.shifted(shape_base)),
            Self::Band { outer, inner } => Self::Band {
                outer: outer.shifted(shape_base),
                inner: inner.shifted(shape_base),
            },
            Self::Field(field) => Self::Field(field.shifted(shape_base)),
            Self::Path(path) => Self::Path(path.clone()),
            Self::Shadow { caster, params } => Self::Shadow {
                caster: caster.shifted(shape_base),
                params: *params,
            },
            Self::Glyphs(glyphs) => Self::Glyphs(glyphs.clone()),
        }
    }
}

impl PrimitiveOp {
    #[must_use]
    pub fn same_without_placement_in(
        &self,
        shapes: &ShapeArena,
        other: &Self,
        other_shapes: &ShapeArena,
    ) -> bool {
        let Self {
            shape,
            paint,
            paint_from_local,
            clip,
            placement: _compared_separately,
            group_opacity,
            bounds,
        } = self;
        *bounds == other.bounds
            && *group_opacity == other.group_opacity
            && *paint_from_local == other.paint_from_local
            && shape.same_in(shapes, &other.shape, other_shapes)
            && *paint == other.paint
            && shapes.same_clip(*clip, other_shapes, other.clip)
    }

    #[must_use]
    pub fn visible_bounds(&self) -> Option<PixelRect> {
        self.visible_bounds_with_placement(self.placement)
    }

    #[must_use]
    pub(crate) fn visible_bounds_with_placement(&self, placement: Placement) -> Option<PixelRect> {
        placement.visible(self.visible_local_bounds()?)
    }

    pub(crate) fn reads_destination(&self) -> bool {
        matches!(
            &self.paint,
            PrimitivePaint::Program(call)
                if matches!(call.read(), DeviceProgramRead::Destination { .. })
        )
    }

    pub(crate) fn needed_before_with_placement(
        &self,
        placement: Placement,
        needed: PixelRect,
        scissor: PixelRect,
        extent: PixelExtent,
    ) -> Result<PixelRect, DrawError> {
        let PrimitivePaint::Program(call) = &self.paint else {
            return Ok(needed);
        };
        let Some(reach) = call.read().destination_reach(extent)? else {
            return Ok(needed);
        };
        let written = self
            .visible_bounds_with_placement(placement)
            .and_then(|bounds| bounds.intersect(scissor))
            .and_then(|bounds| bounds.intersect(needed));
        match written {
            Some(written) => Ok(needed.union(written.grown_within(reach, extent)?)),
            None => Ok(needed),
        }
    }

    #[inline]
    #[must_use]
    pub fn rebased(&self, shape_base: usize, outline_base: usize, placement: Placement) -> Self {
        Self {
            shape: self.shape.shifted(shape_base),
            paint: self.paint.clone(),
            paint_from_local: self.paint_from_local,
            clip: self.clip.map(|clip| clip.shifted(shape_base, outline_base)),
            placement,
            group_opacity: self.group_opacity,
            bounds: self.bounds,
        }
    }
}
