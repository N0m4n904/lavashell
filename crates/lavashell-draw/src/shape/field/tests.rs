// SPDX-License-Identifier: GPL-3.0-only
use super::{ExactMemberArea, FieldShape, ShapeArena};
use crate::DrawError;
use crate::field::{ContourField, FieldArea, FieldBand, FieldMember, RoundedBox, UnionField};
use crate::geometry::{AffineTransform, CornerRadii, PixelRect, RoundedRect, VectorPoint};
use crate::scalar::{FiniteScalar, NonNegativeScalar};
use crate::shape::RoundedRectShape;

#[derive(Debug, thiserror::Error)]
enum FieldShapeTestFailure {
    #[error(transparent)]
    Draw(#[from] DrawError),
    #[error("the field covers no pixel")]
    NothingReached,
}

fn rounded(edges: [f64; 4], radius: f64) -> Result<RoundedBox, DrawError> {
    let [min_x, min_y, max_x, max_y] = edges;
    RoundedBox::of(&RoundedRect::new(
        PixelRect::from_edges(min_x, min_y, max_x, max_y)?,
        CornerRadii::uniform(radius)?,
    ))
}

fn union_of(
    first: FieldMember,
    rest: Vec<FieldMember>,
    spacing: f64,
) -> Result<UnionField, DrawError> {
    UnionField::new(first, rest, NonNegativeScalar::new(spacing)?)
}

fn lowered(
    field: &UnionField,
    area: FieldArea,
    transform: AffineTransform,
) -> Result<(FieldShape, ShapeArena), FieldShapeTestFailure> {
    let mut shapes = ShapeArena::default();
    let shape = FieldShape::lowered(field, area, transform, &mut shapes)?
        .ok_or(FieldShapeTestFailure::NothingReached)?;
    Ok((shape, shapes))
}

fn untransformed(field: &UnionField, area: FieldArea) -> Result<FieldShape, FieldShapeTestFailure> {
    let (shape, _rings_left_unread) = lowered(field, area, AffineTransform::IDENTITY)?;
    Ok(shape)
}

fn below(level: f64) -> Result<FieldArea, DrawError> {
    Ok(FieldArea::Below(FiniteScalar::new(level)?))
}

fn between(inner: f64, outer: f64) -> Result<FieldArea, DrawError> {
    Ok(FieldArea::Between(FieldBand::new(
        FiniteScalar::new(inner)?,
        FiniteScalar::new(outer)?,
    )?))
}

fn ring_shapes(
    shape: &FieldShape,
    member: usize,
    shapes: &ShapeArena,
) -> Option<Vec<RoundedRectShape>> {
    match shape.members().get(member)?.exact()? {
        ExactMemberArea::Rings(rings) => rings
            .iter()
            .map(|ring| shapes.shape(*ring).copied())
            .collect(),
        ExactMemberArea::Polygon(_) => None,
    }
}

fn expected_rings(
    boxes: &[Option<RoundedBox>],
    transform: AffineTransform,
) -> Result<Vec<RoundedRectShape>, DrawError> {
    (boxes.iter().flatten())
        .map(|ring| RoundedRectShape::new(ring.rounded_rect()?, transform))
        .collect()
}

#[test]
fn a_rounded_member_below_a_level_is_its_box_grown_to_that_level()
-> Result<(), FieldShapeTestFailure> {
    let shape = rounded([4.0, 6.0, 30.0, 20.0], 5.0)?;
    let field = union_of(FieldMember::Rounded(shape), Vec::new(), 3.0)?;
    let transform = AffineTransform::rotation(0.4)?.concat(AffineTransform::scale(1.5, 0.75)?)?;
    for level in [-2.0, 0.0, 3.5] {
        let (lowered, shapes) = lowered(&field, below(level)?, transform)?;
        assert_eq!(
            ring_shapes(&lowered, 0, &shapes),
            Some(expected_rings(&[shape.grown(level)], transform)?),
        );
    }
    Ok(())
}

#[test]
fn a_rounded_member_band_keeps_its_outer_ring_once_the_inner_one_empties()
-> Result<(), FieldShapeTestFailure> {
    let shape = rounded([0.0, 0.0, 12.0, 40.0], 2.0)?;
    let field = union_of(FieldMember::Rounded(shape), Vec::new(), 0.0)?;
    let transform = AffineTransform::IDENTITY;
    let (both, shapes) = lowered(&field, between(-3.0, 1.0)?, transform)?;
    assert_eq!(
        ring_shapes(&both, 0, &shapes),
        Some(expected_rings(
            &[shape.grown(1.0), shape.grown(-3.0)],
            transform
        )?),
    );
    let (outer_only, shapes) = lowered(&field, between(-7.0, 1.0)?, transform)?;
    assert_eq!(
        ring_shapes(&outer_only, 0, &shapes),
        Some(expected_rings(&[shape.grown(1.0)], transform)?),
    );
    Ok(())
}

#[test]
fn a_hollow_member_grows_its_outer_ring_and_shrinks_its_hole() -> Result<(), FieldShapeTestFailure>
{
    let outer = rounded([0.0, 0.0, 40.0, 30.0], 8.0)?;
    let hole = rounded([10.0, 8.0, 30.0, 22.0], 3.0)?;
    let field = union_of(FieldMember::Hollow { outer, hole }, Vec::new(), 0.0)?;
    let transform = AffineTransform::translation(3.25, -1.5)?;
    let (below_level, shapes) = lowered(&field, below(2.0)?, transform)?;
    assert_eq!(
        ring_shapes(&below_level, 0, &shapes),
        Some(expected_rings(
            &[outer.grown(2.0), hole.grown(-2.0)],
            transform
        )?),
    );
    let (band, shapes) = lowered(&field, between(-1.0, 2.0)?, transform)?;
    assert_eq!(
        ring_shapes(&band, 0, &shapes),
        Some(expected_rings(
            &[
                outer.grown(2.0),
                hole.grown(-2.0),
                outer.grown(-1.0),
                hole.grown(1.0),
            ],
            transform,
        )?),
    );
    let (hole_closed, shapes) = lowered(&field, below(8.0)?, transform)?;
    assert_eq!(
        ring_shapes(&hole_closed, 0, &shapes),
        Some(expected_rings(&[outer.grown(8.0)], transform)?),
    );
    Ok(())
}

#[test]
fn a_hollow_member_whose_hole_escapes_its_outer_ring_blends() -> Result<(), FieldShapeTestFailure> {
    let outer = rounded([0.0, 0.0, 40.0, 30.0], 8.0)?;
    let hole = rounded([4.0, 4.0, 36.0, 26.0], 3.0)?;
    let field = union_of(FieldMember::Hollow { outer, hole }, Vec::new(), 0.0)?;
    let shape = untransformed(&field, below(-5.0)?)?;
    assert!(
        shape
            .members()
            .iter()
            .all(|member| member.exact().is_none())
    );
    Ok(())
}

fn triangle() -> Result<ContourField, DrawError> {
    let points = [[0.0, 0.0], [24.0, 0.0], [0.0, 18.0]]
        .map(|[x, y]| VectorPoint::new(x, y))
        .into_iter()
        .collect::<Result<Vec<_>, _>>()?;
    Ok(ContourField::new(&points))
}

#[test]
fn a_contour_member_is_exact_only_inside_its_zero_level() -> Result<(), FieldShapeTestFailure> {
    let field = union_of(FieldMember::Contour(triangle()?), Vec::new(), 0.0)?;
    let inside = untransformed(&field, FieldArea::INSIDE)?;
    assert!(matches!(
        inside.members()[0].exact(),
        Some(ExactMemberArea::Polygon(_))
    ));
    let grown = untransformed(&field, below(1.0)?)?;
    assert!(grown.members()[0].exact().is_none());
    Ok(())
}
