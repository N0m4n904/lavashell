// SPDX-License-Identifier: GPL-3.0-only
use super::{PathShape, RoundedRectShape, ShapeArena, ShapeId};
use crate::DrawError;
use crate::field::{FieldArea, FieldMember, RoundedBox, UnionField, narrowed};
use crate::geometry::{AffineTransform, PixelRect};
use crate::path::{FillRule, FlatSegment};
use crate::scalar::{NonNegativeScalar, narrow_f64_to_f32};
use std::sync::Arc;

const REACH_IN_BLEND_WIDTHS: f64 = 2.0;
const RINGS_BELOW_A_LEVEL: usize = 2;
const LEVELS_OF_A_BAND: usize = 2;

type RingsBelow = [Option<RoundedBox>; RINGS_BELOW_A_LEVEL];

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ReachBox {
    edges: [f32; 4],
}

#[derive(Clone, Debug, PartialEq)]
pub enum ExactMemberArea {
    Rings(Vec<ShapeId>),
    Polygon(PathShape),
}

#[derive(Clone, Debug, PartialEq)]
pub struct LoweredMember {
    reach: ReachBox,
    exact: Option<ExactMemberArea>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct FieldShape {
    field: Arc<UnionField>,
    area: FieldArea,
    local_from_device: AffineTransform,
    members: Arc<[LoweredMember]>,
    reached: PixelRect,
    bounds: PixelRect,
}

fn narrowed_down(value: f64) -> Result<f32, DrawError> {
    let narrowed = narrow_f64_to_f32(value)?;
    Ok(if f64::from(narrowed) > value {
        narrowed.next_down()
    } else {
        narrowed
    })
}

fn narrowed_up(value: f64) -> Result<f32, DrawError> {
    let narrowed = narrow_f64_to_f32(value)?;
    Ok(if f64::from(narrowed) < value {
        narrowed.next_up()
    } else {
        narrowed
    })
}

impl ReachBox {
    fn around(rect: PixelRect) -> Result<Self, DrawError> {
        Ok(Self {
            edges: [
                narrowed_down(rect.min_x())?,
                narrowed_down(rect.min_y())?,
                narrowed_up(rect.max_x())?,
                narrowed_up(rect.max_y())?,
            ],
        })
    }

    #[must_use]
    pub const fn edges(self) -> [f32; 4] {
        self.edges
    }

    #[must_use]
    pub fn reaches_pixel(self, [x, y]: [f64; 2]) -> bool {
        let [min_x, min_y, max_x, max_y] = self.edges.map(f64::from);
        min_x < x + 1.0 && max_x > x && min_y < y + 1.0 && max_y > y
    }

    fn rect(self) -> Result<PixelRect, DrawError> {
        let [min_x, min_y, max_x, max_y] = self.edges.map(f64::from);
        PixelRect::from_edges(min_x, min_y, max_x, max_y)
    }
}

fn rings_below(member: &FieldMember, level: f64) -> Option<RingsBelow> {
    match member {
        FieldMember::Rounded(shape) => Some([shape.grown(level), None]),
        FieldMember::Hollow { outer, hole } => {
            let Some(outer) = outer.grown(level) else {
                return Some([None, None]);
            };
            match hole.grown(-level) {
                None => Some([Some(outer), None]),
                Some(hole) => outer.encloses(hole).then_some([Some(outer), Some(hole)]),
            }
        }
        FieldMember::Contour(_) => None,
    }
}

fn exact_rings(member: &FieldMember, area: FieldArea) -> Option<[RingsBelow; LEVELS_OF_A_BAND]> {
    Some(match area {
        FieldArea::Below(level) => [rings_below(member, level.get())?, [None, None]],
        FieldArea::Between(band) => [
            rings_below(member, band.outer().get())?,
            rings_below(member, band.inner().get())?,
        ],
    })
}

fn transformed_polygon(
    segments: &[FlatSegment],
    transform: AffineTransform,
) -> Result<Option<PathShape>, DrawError> {
    let moved = |[x, y]: [f64; 2]| {
        let (x, y) = transform.apply(x, y);
        [x, y]
    };
    let segments = (segments.iter())
        .map(|segment| FlatSegment::new(moved(segment.start()), moved(segment.end())))
        .collect::<Result<Arc<[FlatSegment]>, DrawError>>()?;
    PathShape::of_segments(segments, FillRule::EvenOdd)
}

impl ExactMemberArea {
    fn of(
        member: &FieldMember,
        area: FieldArea,
        transform: AffineTransform,
        shapes: &mut ShapeArena,
    ) -> Result<Option<Self>, DrawError> {
        if let FieldMember::Contour(contour) = member
            && area == FieldArea::INSIDE
        {
            return Ok(Some(
                transformed_polygon(contour.outward_segments(), transform)?
                    .map_or_else(|| Self::Rings(Vec::new()), Self::Polygon),
            ));
        }
        let Some(rings) = exact_rings(member, area) else {
            return Ok(None);
        };
        let ids = (rings.into_iter().flatten().flatten())
            .map(|ring| {
                let shape = RoundedRectShape::new(ring.rounded_rect()?, transform)?;
                Ok(shapes.push(shape))
            })
            .collect::<Result<Vec<_>, DrawError>>()?;
        Ok(Some(Self::Rings(ids)))
    }

    fn shifted(&self, shape_base: usize) -> Self {
        match self {
            Self::Rings(rings) => {
                Self::Rings(rings.iter().map(|id| id.shifted(shape_base)).collect())
            }
            Self::Polygon(path) => Self::Polygon(path.clone()),
        }
    }
}

impl LoweredMember {
    fn of(
        member: &FieldMember,
        area: FieldArea,
        reach: NonNegativeScalar,
        transform: AffineTransform,
        shapes: &mut ShapeArena,
    ) -> Result<Self, DrawError> {
        let reached = transform.transform_rect_bounds(member.bounds()?.grown(reach)?)?;
        Ok(Self {
            reach: ReachBox::around(reached)?,
            exact: ExactMemberArea::of(member, area, transform, shapes)?,
        })
    }

    fn shifted(&self, shape_base: usize) -> Self {
        Self {
            reach: self.reach,
            exact: self.exact.as_ref().map(|exact| exact.shifted(shape_base)),
        }
    }

    #[must_use]
    pub const fn reach(&self) -> ReachBox {
        self.reach
    }

    #[must_use]
    pub const fn exact(&self) -> Option<&ExactMemberArea> {
        self.exact.as_ref()
    }
}

impl FieldShape {
    pub(crate) fn lowered(
        field: &UnionField,
        area: FieldArea,
        transform: AffineTransform,
        shapes: &mut ShapeArena,
    ) -> Result<Option<Self>, DrawError> {
        let beyond = NonNegativeScalar::new(area.outermost_level().max(0.0))?;
        let reach = NonNegativeScalar::new(REACH_IN_BLEND_WIDTHS * field.blend() + beyond.get())?;
        let members = (field.members())
            .map(|member| LoweredMember::of(member, area, reach, transform, shapes))
            .collect::<Result<Arc<[_]>, _>>()?;
        let reached = (members.iter())
            .map(|member| member.reach.rect())
            .reduce(|reached, rect| Ok(reached?.union(rect?)))
            .transpose()?;
        let level_bounds = transform.transform_rect_bounds(field.extent().grown(beyond)?)?;
        let Some((reached, bounds)) =
            reached.and_then(|reached| Some((reached, reached.intersect(level_bounds)?)))
        else {
            return Ok(None);
        };
        Ok(Some(Self {
            field: Arc::new(field.narrowed()?),
            area: area.narrowed()?,
            local_from_device: AffineTransform::new(narrowed(transform.inverse()?.matrix())?)?,
            members,
            reached,
            bounds,
        }))
    }

    #[must_use]
    pub fn field(&self) -> &UnionField {
        &self.field
    }

    #[must_use]
    pub const fn area(&self) -> FieldArea {
        self.area
    }

    #[must_use]
    pub const fn local_from_device(&self) -> AffineTransform {
        self.local_from_device
    }

    #[must_use]
    pub fn members(&self) -> &[LoweredMember] {
        &self.members
    }

    #[must_use]
    pub const fn reached(&self) -> PixelRect {
        self.reached
    }

    #[must_use]
    pub const fn bounds(&self) -> PixelRect {
        self.bounds
    }

    pub(crate) fn shifted(&self, shape_base: usize) -> Self {
        Self {
            field: Arc::clone(&self.field),
            area: self.area,
            local_from_device: self.local_from_device,
            members: self
                .members
                .iter()
                .map(|member| member.shifted(shape_base))
                .collect(),
            reached: self.reached,
            bounds: self.bounds,
        }
    }
}

#[cfg(test)]
mod tests;
