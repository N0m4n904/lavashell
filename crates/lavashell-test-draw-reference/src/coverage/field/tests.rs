// SPDX-License-Identifier: GPL-3.0-only
use super::{FieldRegion, FieldResolution, resolve_field_at, tangent_share_below};
use crate::coverage::{CoverageRegion, PixelCoverage};
use lavashell_draw::{
    AffineTransform, Clip, ClipShape, ClipSide, ContourField, CornerRadii, DrawError, ExactField,
    FieldArea, FieldMember, FieldShape, FiniteScalar, LoweringScope, NonNegativeScalar, Paint,
    PathCache, PixelRect, Placement, PrimitiveCommand, PrimitiveOp, PrimitiveShape, RoundedBox,
    RoundedRect, RoundedRectShape, SMOOTH_MIN_QUADRATIC_FACTOR, ShapeArena, UnionField,
    VectorPoint, WorkingColor,
};
use std::f64::consts::FRAC_PI_4;
use std::sync::Arc;

#[derive(Debug, thiserror::Error)]
enum FieldCoverageTestFailure {
    #[error(transparent)]
    Draw(#[from] DrawError),
    #[error("the field covers no pixel")]
    NothingReached,
}

fn square_area_below(normal: [f64; 2], reach: f64) -> f64 {
    let corners = [[-0.5, -0.5], [0.5, -0.5], [0.5, 0.5], [-0.5, 0.5]];
    let along = |[x, y]: [f64; 2]| normal[0] * x + normal[1] * y - reach;
    let mut kept = Vec::new();
    for (index, &corner) in corners.iter().enumerate() {
        let next = corners[(index + 1) % corners.len()];
        let (here, there) = (along(corner), along(next));
        if here <= 0.0 {
            kept.push(corner);
        }
        if (here < 0.0) != (there < 0.0) && here != 0.0 && there != 0.0 {
            let t = here / (here - there);
            kept.push([0, 1].map(|axis| corner[axis] + t * (next[axis] - corner[axis])));
        }
    }
    let twice: f64 = (0..kept.len())
        .map(|index| {
            let ([x0, y0], [x1, y1]) = (kept[index], kept[(index + 1) % kept.len()]);
            x0 * y1 - x1 * y0
        })
        .sum();
    twice.abs() / 2.0
}

#[test]
fn the_tangent_share_is_the_square_area_below_the_tangent_line_at_every_orientation() {
    let field = ExactField {
        gradient: [0.0, 0.0],
        distance: 0.25,
    };
    for turn in 0..8 {
        for lean in [0.0, 0.3] {
            let angle = f64::from(turn) * FRAC_PI_4 + lean;
            let normal = [libm::cos(angle), libm::sin(angle)];
            for length in [0.5, 1.0, 3.0] {
                let gradient = normal.map(|axis| axis * length);
                for step in -24..=24 {
                    let reach = f64::from(step) / 24.0;
                    let level = field.distance + reach * length;
                    let share = tangent_share_below(level, field, gradient);
                    let expected = square_area_below(normal, reach);
                    assert!(
                        (share - expected).abs() < 1e-12,
                        "{angle} {length} {reach}: {share} != {expected}"
                    );
                }
            }
        }
    }
}

#[test]
fn a_flat_field_steps_at_its_level() {
    let field = ExactField {
        gradient: [0.0, 0.0],
        distance: 1.0,
    };
    assert_eq!(tangent_share_below(1.5, field, [0.0, 0.0]), 1.0);
    assert_eq!(tangent_share_below(1.0, field, [0.0, 0.0]), 0.0);
    assert_eq!(tangent_share_below(0.5, field, [0.0, 0.0]), 0.0);
}

fn rounded_rect(edges: [f64; 4], radius: f64) -> Result<RoundedRect, DrawError> {
    let [min_x, min_y, max_x, max_y] = edges;
    Ok(RoundedRect::new(
        PixelRect::from_edges(min_x, min_y, max_x, max_y)?,
        CornerRadii::uniform(radius)?,
    ))
}

fn rounded(edges: [f64; 4], radius: f64) -> Result<RoundedBox, DrawError> {
    RoundedBox::of(&rounded_rect(edges, radius)?)
}

fn union_of(
    first: FieldMember,
    rest: Vec<FieldMember>,
    spacing: f64,
) -> Result<UnionField, DrawError> {
    UnionField::new(first, rest, NonNegativeScalar::new(spacing)?)
}

fn lone_member(shape: &RoundedRect) -> Result<UnionField, DrawError> {
    UnionField::new(
        FieldMember::Rounded(RoundedBox::of(shape)?),
        Vec::new(),
        NonNegativeScalar::new(2.0)?,
    )
}

fn lowered(
    field: &UnionField,
    area: FieldArea,
    transform: AffineTransform,
    shapes: &mut ShapeArena,
) -> Result<FieldShape, FieldCoverageTestFailure> {
    let command = PrimitiveCommand::FillField {
        field: Arc::new(field.clone()),
        area,
        paint: Paint::solid(WorkingColor::TRANSPARENT),
    };
    let scope = LoweringScope {
        transform,
        ..LoweringScope::ROOT
    };
    let op = PrimitiveOp::lower(&command, scope, shapes, &mut PathCache::default())?
        .ok_or(FieldCoverageTestFailure::NothingReached)?;
    match op.shape() {
        PrimitiveShape::Field(shape) => Ok(shape.clone()),
        _ => Err(FieldCoverageTestFailure::NothingReached),
    }
}

fn untransformed(
    field: &UnionField,
    area: FieldArea,
) -> Result<FieldShape, FieldCoverageTestFailure> {
    let mut shapes = ShapeArena::default();
    lowered(field, area, AffineTransform::IDENTITY, &mut shapes)
}

fn below(level: f64) -> Result<FieldArea, DrawError> {
    Ok(FieldArea::Below(FiniteScalar::new(level)?))
}

#[test]
fn a_lone_member_fills_exactly_like_its_rounded_rect() -> Result<(), FieldCoverageTestFailure> {
    let shape = rounded_rect([3.0, 2.0, 27.0, 17.0], 6.0)?;
    let field = lone_member(&shape)?;
    let transforms = [
        AffineTransform::IDENTITY,
        AffineTransform::translation(0.375, 0.625)?,
        AffineTransform::translation(16.0, 2.0)?
            .concat(AffineTransform::rotation(0.35)?)?
            .concat(AffineTransform::scale(1.25, 0.8)?)?,
    ];
    for transform in transforms {
        for level in [0.0, 1.5, -2.25] {
            let mut shapes = ShapeArena::default();
            let area = below(level)?;
            let lowered = lowered(&field, area, transform, &mut shapes)?;
            let grown = RoundedBox::of(&shape)?
                .grown(level)
                .ok_or(FieldCoverageTestFailure::NothingReached)?;
            let rect = RoundedRectShape::new(grown.rounded_rect()?, transform)?;
            let by_field = PixelCoverage::new(
                Vec::new(),
                Some(&lowered),
                None,
                None,
                Placement::ROOT,
                &shapes,
            )?;
            let by_rect = PixelCoverage::new(
                vec![CoverageRegion::convex(&rect, ClipSide::Inside)],
                None,
                None,
                None,
                Placement::ROOT,
                &shapes,
            )?;
            let mut covered = 0;
            for y in 0..48 {
                let (field_row, rect_row) = (by_field.row(y), by_rect.row(y));
                for x in 0..64 {
                    assert_eq!(
                        field_row.at(x).to_bits(),
                        rect_row.at(x).to_bits(),
                        "{x} {y}"
                    );
                    covered += usize::from(rect_row.at(x) > 0.0);
                }
            }
            assert!(covered > 0);
        }
    }
    Ok(())
}

fn fused_pair() -> Result<UnionField, DrawError> {
    let left = RoundedBox::of(&rounded_rect([0.0, 0.0, 14.0, 14.0], 4.0)?)?;
    let right = RoundedBox::of(&rounded_rect([16.0, 3.0, 30.0, 17.0], 4.0)?)?;
    UnionField::new(
        FieldMember::Rounded(left),
        vec![FieldMember::Rounded(right)],
        NonNegativeScalar::new(3.0)?,
    )
}

#[test]
fn inside_and_outside_shares_of_a_blend_make_a_whole_pixel() -> Result<(), FieldCoverageTestFailure>
{
    let field = fused_pair()?;
    let mut shapes = ShapeArena::default();
    let transform = AffineTransform::rotation(0.2)?;
    let shape = lowered(&field, FieldArea::INSIDE, transform, &mut shapes)?;
    let inside = FieldRegion::new(&shape, ClipSide::Inside, [0.0, 0.0], &shapes)?;
    let outside = FieldRegion::new(&shape, ClipSide::Outside, [0.0, 0.0], &shapes)?;
    let mut partial = 0;
    for y in -4..24 {
        for x in -6..34 {
            let pixel = [f64::from(x), f64::from(y)];
            let held = inside.share_at(pixel);
            assert!((held + outside.share_at(pixel) - 1.0).abs() < 1e-15);
            partial += usize::from(0.0 < held && held < 1.0);
        }
    }
    assert!(partial > 0);
    Ok(())
}

#[test]
fn a_rect_clipped_inside_and_outside_a_field_adds_up_to_the_unclipped_rect()
-> Result<(), FieldCoverageTestFailure> {
    let field = Arc::new(fused_pair()?);
    let transform =
        AffineTransform::translation(4.0, 6.0)?.concat(AffineTransform::rotation(0.2)?)?;
    let card = RoundedRectShape::new(rounded_rect([2.5, 1.25, 30.75, 22.5], 3.0)?, transform)?;
    let coverage = |side: Option<ClipSide>| -> Result<_, FieldCoverageTestFailure> {
        let mut shapes = ShapeArena::default();
        let clip = match side {
            Some(side) => {
                let scope = LoweringScope {
                    transform,
                    ..LoweringScope::ROOT
                };
                let clipped = scope
                    .clipped_by(
                        &Clip {
                            shape: ClipShape::Field(Arc::clone(&field)),
                            side,
                        },
                        &mut shapes,
                        &mut PathCache::default(),
                    )?
                    .ok_or(FieldCoverageTestFailure::NothingReached)?;
                clipped.clip
            }
            None => None,
        };
        let coverage = PixelCoverage::new(
            vec![CoverageRegion::convex(&card, ClipSide::Inside)],
            None,
            None,
            clip,
            Placement::ROOT,
            &shapes,
        )?;
        Ok((0..40)
            .flat_map(|y| {
                let row = coverage.row(y);
                (0..44).map(move |x| row.at(x))
            })
            .collect::<Vec<_>>())
    };
    let (inside, outside, whole) = (
        coverage(Some(ClipSide::Inside))?,
        coverage(Some(ClipSide::Outside))?,
        coverage(None)?,
    );
    let cut = (inside.iter().zip(&outside))
        .filter(|(inside, outside)| **inside > 0.0 && **outside > 0.0)
        .count();
    assert!(cut > 0);
    for ((inside, outside), whole) in inside.iter().zip(&outside).zip(&whole) {
        assert!(
            (inside + outside - whole).abs() < 1e-12,
            "{inside} + {outside} != {whole}"
        );
    }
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
fn a_hollow_member_whose_hole_escapes_its_outer_ring_resolves_as_blended()
-> Result<(), FieldCoverageTestFailure> {
    let outer = rounded([0.0, 0.0, 40.0, 30.0], 8.0)?;
    let hole = rounded([4.0, 4.0, 36.0, 26.0], 3.0)?;
    let field = union_of(FieldMember::Hollow { outer, hole }, Vec::new(), 0.0)?;
    let shape = untransformed(&field, below(-5.0)?)?;
    assert_eq!(
        resolve_field_at(&shape, [1.0, 1.0]),
        FieldResolution::Blended
    );
    Ok(())
}

#[test]
fn a_contour_member_resolves_as_member_only_inside_its_zero_level()
-> Result<(), FieldCoverageTestFailure> {
    let field = union_of(FieldMember::Contour(triangle()?), Vec::new(), 0.0)?;
    let inside = untransformed(&field, FieldArea::INSIDE)?;
    assert_eq!(
        resolve_field_at(&inside, [4.0, 4.0]),
        FieldResolution::Member(0)
    );
    let grown = untransformed(&field, below(1.0)?)?;
    assert_eq!(
        resolve_field_at(&grown, [4.0, 4.0]),
        FieldResolution::Blended
    );
    Ok(())
}

#[test]
fn pixels_reached_by_one_member_take_its_rings_and_by_two_blend()
-> Result<(), FieldCoverageTestFailure> {
    let left = rounded([0.0, 0.0, 20.0, 20.0], 4.0)?;
    let right = rounded([24.0, 0.0, 44.0, 20.0], 4.0)?;
    let field = union_of(
        FieldMember::Rounded(left),
        vec![FieldMember::Rounded(right)],
        2.0,
    )?;
    let shape = untransformed(&field, FieldArea::INSIDE)?;
    let reach = 2.0 * field.blend();
    assert_eq!(
        resolve_field_at(&shape, [1.0, 10.0]),
        FieldResolution::Member(0)
    );
    assert_eq!(
        resolve_field_at(&shape, [42.0, 10.0]),
        FieldResolution::Member(1)
    );
    assert_eq!(
        resolve_field_at(&shape, [22.0, 10.0]),
        FieldResolution::Blended
    );
    assert_eq!(
        resolve_field_at(&shape, [44.0 + reach, 10.0]),
        FieldResolution::Clear
    );
    assert_eq!(
        resolve_field_at(&shape, [43.0 + reach, 10.0]),
        FieldResolution::Member(1)
    );
    Ok(())
}

#[test]
fn member_pixels_hold_the_union_level_exactly_beside_coincident_blended_members()
-> Result<(), FieldCoverageTestFailure> {
    let near = rounded([0.0, 0.0, 19.5, 20.0], 0.0)?;
    let far = rounded([25.0, 0.0, 45.0, 20.0], 0.0)?;
    let members = (std::iter::repeat_n(FieldMember::Rounded(far), 11))
        .chain(std::iter::once(FieldMember::Rounded(near)))
        .collect();
    let field = union_of(FieldMember::Rounded(far), members, 2.0)?;
    let blend = field.blend();
    let witness = [19.55, 10.0];
    assert!(field.distance(witness) < 0.0);
    assert!(near.distance(witness) > 0.0);
    assert!(far.distance(witness) > (1.0 + SMOOTH_MIN_QUADRATIC_FACTOR) * blend);
    let shape = untransformed(&field, FieldArea::INSIDE)?;
    let mut member_pixels = 0;
    for y in -12..32 {
        for x in -12..58 {
            let pixel = [f64::from(x), f64::from(y)];
            let FieldResolution::Member(member) = resolve_field_at(&shape, pixel) else {
                continue;
            };
            member_pixels += 1;
            let alone = field
                .members()
                .nth(member)
                .ok_or(FieldCoverageTestFailure::NothingReached)?;
            for step in 0..64 {
                let sample = [
                    pixel[0] + (f64::from(step % 8) + 0.5) / 8.0,
                    pixel[1] + (f64::from(step / 8) + 0.5) / 8.0,
                ];
                assert_eq!(
                    field.distance(sample) < 0.0,
                    alone.exact(sample).distance < 0.0,
                    "{sample:?}"
                );
            }
        }
    }
    assert!(member_pixels > 0);
    Ok(())
}
