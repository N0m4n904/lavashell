// SPDX-License-Identifier: GPL-3.0-only
use super::{PixelCoverage, coverage_of_primitive, coverage_of_region};
use lavashell_draw::{
    AffineTransform, ClipStack, CornerRadii, CornerRadius, DrawError, EllipseRadii, FillRule,
    FlatSegment, LoweringScope, Paint, PathCache, PathCommand, PathContour, PathData, PathShape,
    PixelRect, Placement, PositiveScalar, PrimitiveCommand, PrimitiveOp, PrimitiveShape,
    RoundedRect, RoundedRectShape, RoundedShadow, ShadowInterior, ShapeArena, VectorPoint,
    WorkingColor,
};
use std::ops::Range;
use std::sync::Arc;

mod clips;
mod inscribed_bands;
mod path_raster;

#[derive(Debug, thiserror::Error)]
enum CoverageTestFailure {
    #[error(transparent)]
    Draw(#[from] DrawError),
    #[error("the command lowered to nothing")]
    NothingLowered,
    #[error("the path fill lowered to a shape other than a path")]
    NotAPath,
}

const ROWS_PER_PIXEL: u32 = 4096;
const SUPERSAMPLED_BOUND: f64 = 1e-4;
const EXACT_BOUND: f64 = 1e-12;

fn elliptical(corners: [(f64, f64); 4]) -> Result<CornerRadii, DrawError> {
    let [top_left, top_right, bottom_right, bottom_left] = corners;
    Ok(CornerRadii::new(
        CornerRadius::elliptical(top_left.0, top_left.1)?,
        CornerRadius::elliptical(top_right.0, top_right.1)?,
        CornerRadius::elliptical(bottom_right.0, bottom_right.1)?,
        CornerRadius::elliptical(bottom_left.0, bottom_left.1)?,
    ))
}

fn circular(corners: [f64; 4]) -> Result<CornerRadii, DrawError> {
    elliptical(corners.map(|radius| (radius, radius)))
}

fn rounded(edges: [f64; 4], radii: CornerRadii) -> Result<RoundedRect, DrawError> {
    let [min_x, min_y, max_x, max_y] = edges;
    Ok(RoundedRect::new(
        PixelRect::from_edges(min_x, min_y, max_x, max_y)?,
        radii,
    ))
}

fn shape(
    edges: [f64; 4],
    radii: CornerRadii,
    transform: AffineTransform,
) -> Result<RoundedRectShape, DrawError> {
    RoundedRectShape::new(rounded(edges, radii)?, transform)
}

fn clipped_by(shapes: &mut ShapeArena, clips: &[RoundedRectShape]) -> Option<ClipStack> {
    (clips.iter()).fold(None, |outer, clip| shapes.clip_within(outer, *clip))
}

fn coverage_of_command(
    command: &PrimitiveCommand,
    transform: AffineTransform,
    clips: &[RoundedRectShape],
) -> Result<PixelCoverage, CoverageTestFailure> {
    let mut shapes = ShapeArena::default();
    let scope = LoweringScope {
        transform,
        clip: clipped_by(&mut shapes, clips),
        leaf: None,
        ..LoweringScope::ROOT
    };
    let op = PrimitiveOp::lower(command, scope, &mut shapes, &mut PathCache::default())?;
    let op = op.ok_or(CoverageTestFailure::NothingLowered)?;
    Ok(coverage_of_primitive(&op, &shapes)?)
}

fn flattened(path: &Arc<PathData>) -> Result<PathShape, CoverageTestFailure> {
    let fill = PrimitiveCommand::FillPath {
        path: Arc::clone(path),
        rule: FillRule::NonZero,
        paint: unpainted(),
    };
    let mut shapes = ShapeArena::default();
    let op = PrimitiveOp::lower(
        &fill,
        LoweringScope::ROOT,
        &mut shapes,
        &mut PathCache::default(),
    )?;
    match op.ok_or(CoverageTestFailure::NothingLowered)?.shape() {
        PrimitiveShape::Path(path) => Ok(path.clone()),
        _ => Err(CoverageTestFailure::NotAPath),
    }
}

fn coverage_inside(
    fill: &RoundedRectShape,
    clips: &[RoundedRectShape],
) -> Result<PixelCoverage, DrawError> {
    let mut shapes = ShapeArena::default();
    let clip = clipped_by(&mut shapes, clips);
    coverage_of_region(fill, clip, Placement::ROOT, &shapes)
}

fn unpainted() -> Paint {
    Paint::solid(WorkingColor::TRANSPARENT)
}

fn corner_ellipses(shape: &RoundedRectShape) -> [(EllipseRadii, f64, f64); 4] {
    let rect = shape.rect();
    let [top_left, top_right, bottom_right, bottom_left] = shape.radii().clockwise_from_top_left();
    [
        (
            top_left,
            rect.min_x() + top_left.x(),
            rect.min_y() + top_left.y(),
        ),
        (
            top_right,
            rect.max_x() - top_right.x(),
            rect.min_y() + top_right.y(),
        ),
        (
            bottom_right,
            rect.max_x() - bottom_right.x(),
            rect.max_y() - bottom_right.y(),
        ),
        (
            bottom_left,
            rect.min_x() + bottom_left.x(),
            rect.max_y() - bottom_left.y(),
        ),
    ]
}

fn inside_local(shape: &RoundedRectShape, (x, y): (f64, f64)) -> bool {
    let rect = shape.rect();
    if x < rect.min_x() || x > rect.max_x() || y < rect.min_y() || y > rect.max_y() {
        return false;
    }
    (corner_ellipses(shape).iter().enumerate()).all(|(corner, &(radii, cx, cy))| {
        let in_box = match corner {
            0 => x < cx && y < cy,
            1 => x > cx && y < cy,
            2 => x > cx && y > cy,
            _ => x < cx && y > cy,
        };
        !in_box || !radii.is_round() || {
            let (u, v) = ((x - cx) / radii.x(), (y - cy) / radii.y());
            u * u + v * v <= 1.0
        }
    })
}

fn cross_section(shape: &RoundedRectShape, y: f64) -> Result<Option<(f64, f64)>, DrawError> {
    let inverse = shape.transform().inverse()?;
    let origin = inverse.apply(0.0, y);
    let [[dx, _x_from_y], [dy, _y_from_y]] = inverse.linear();
    let local = |x: f64| (origin.0 + x * dx, origin.1 + x * dy);
    let rect = shape.rect();
    let mut breaks = Vec::new();
    let mut solve_linear = |value: f64, start: f64, slope: f64| {
        if slope != 0.0 {
            breaks.push((value - start) / slope);
        }
    };
    for radii in shape.radii().clockwise_from_top_left() {
        for local_x in [
            rect.min_x(),
            rect.max_x(),
            rect.min_x() + radii.x(),
            rect.max_x() - radii.x(),
        ] {
            solve_linear(local_x, origin.0, dx);
        }
        for local_y in [
            rect.min_y(),
            rect.max_y(),
            rect.min_y() + radii.y(),
            rect.max_y() - radii.y(),
        ] {
            solve_linear(local_y, origin.1, dy);
        }
    }
    for (radii, cx, cy) in corner_ellipses(shape) {
        if radii.is_round() {
            let (u0, u1) = ((origin.0 - cx) / radii.x(), dx / radii.x());
            let (v0, v1) = ((origin.1 - cy) / radii.y(), dy / radii.y());
            let (a, b, c) = (
                u1 * u1 + v1 * v1,
                2.0 * (u0 * u1 + v0 * v1),
                u0 * u0 + v0 * v0 - 1.0,
            );
            let discriminant = b * b - 4.0 * a * c;
            if discriminant >= 0.0 {
                let root = libm::sqrt(discriminant);
                breaks.extend([(-b - root) / (2.0 * a), (-b + root) / (2.0 * a)]);
            }
        }
    }
    breaks.sort_by(f64::total_cmp);
    Ok(breaks
        .windows(2)
        .filter(|window| inside_local(shape, local(f64::midpoint(window[0], window[1]))))
        .fold(None, |span: Option<(f64, f64)>, window| {
            Some(span.map_or((window[0], window[1]), |(low, high)| {
                (low.min(window[0]), high.max(window[1]))
            }))
        }))
}

fn intersect_intervals(a: (f64, f64), b: (f64, f64)) -> Option<(f64, f64)> {
    let low = a.0.max(b.0);
    let high = a.1.min(b.1);
    (high > low).then_some((low, high))
}

fn sections_of(shapes: &[RoundedRectShape], y: f64) -> Result<Option<(f64, f64)>, DrawError> {
    let mut span = Some((f64::NEG_INFINITY, f64::INFINITY));
    for shape in shapes {
        span = span
            .zip(cross_section(shape, y)?)
            .and_then(|(a, b)| intersect_intervals(a, b));
    }
    Ok(span)
}

fn winding_intervals(segments: &[FlatSegment], rule: FillRule, y: f64) -> Vec<(f64, f64)> {
    let mut crossings: Vec<(f64, i32)> = (segments.iter())
        .filter_map(|segment| {
            let ([x0, y0], [x1, y1]) = (segment.start(), segment.end());
            ((y0 <= y) != (y1 <= y)).then(|| {
                (
                    x0 + (y - y0) * (x1 - x0) / (y1 - y0),
                    if y1 > y0 { 1 } else { -1 },
                )
            })
        })
        .collect();
    crossings.sort_by(|a, b| a.0.total_cmp(&b.0));
    let mut winding = 0;
    crossings
        .windows(2)
        .filter_map(|pair| {
            winding += pair[0].1;
            rule.is_inside(winding).then_some((pair[0].0, pair[1].0))
        })
        .collect()
}

fn largest_supersampling_error(
    columns: Range<u32>,
    rows: Range<u32>,
    coverage: &PixelCoverage,
    intervals_at: impl Fn(f64) -> Result<Vec<(f64, f64)>, DrawError>,
) -> Result<f64, DrawError> {
    let row_height = 1.0 / f64::from(ROWS_PER_PIXEL);
    let mut largest = 0.0_f64;
    for pixel_row in rows {
        let mut sampled = vec![0.0; columns.len()];
        for row in 0..ROWS_PER_PIXEL {
            let y = f64::from(pixel_row) + (f64::from(row) + 0.5) * row_height;
            for interval in intervals_at(y)? {
                for (area, column) in sampled.iter_mut().zip(columns.clone()) {
                    let pixel_span = (f64::from(column), f64::from(column) + 1.0);
                    if let Some((low, high)) = intersect_intervals(interval, pixel_span) {
                        *area += (high - low) * row_height;
                    }
                }
            }
        }
        let exact = coverage.row(pixel_row);
        for (sampled, column) in sampled.into_iter().zip(columns.clone()) {
            largest = largest.max((exact.at(column) - sampled).abs());
        }
    }
    Ok(largest)
}

fn largest_convex_error(
    fill: &RoundedRectShape,
    clip: &RoundedRectShape,
    columns: Range<u32>,
    rows: Range<u32>,
) -> Result<f64, DrawError> {
    largest_supersampling_error(columns, rows, &coverage_inside(fill, &[*clip])?, |y| {
        Ok(sections_of(&[*fill, *clip], y)?.into_iter().collect())
    })
}

fn largest_band_error(
    outer: RoundedRect,
    inner: RoundedRect,
    transform: AffineTransform,
    columns: Range<u32>,
    rows: Range<u32>,
) -> Result<f64, CoverageTestFailure> {
    let band = PrimitiveCommand::FillBand {
        outer,
        inner,
        paint: unpainted(),
    };
    let coverage = coverage_of_command(&band, transform, &[])?;
    let (outer, inner) = (
        RoundedRectShape::new(outer, transform)?,
        RoundedRectShape::new(inner, transform)?,
    );
    Ok(largest_supersampling_error(
        columns,
        rows,
        &coverage,
        |y| {
            let Some(outside) = cross_section(&outer, y)? else {
                return Ok(Vec::new());
            };
            Ok(match cross_section(&inner, y)? {
                Some(hole) => vec![
                    (outside.0, hole.0.max(outside.0)),
                    (hole.1.min(outside.1), outside.1),
                ],
                None => vec![outside],
            })
        },
    )?)
}

fn point(x: f64, y: f64) -> Result<VectorPoint, DrawError> {
    Ok(VectorPoint::new(x, y)?)
}

#[test]
fn exact_area_of_rounded_rect_under_rounded_clip_matches_supersampled_area() -> Result<(), DrawError>
{
    let fill = shape(
        [2.3, 1.6, 31.2, 22.9],
        circular([9.0, 3.25, 0.0, 6.5])?,
        AffineTransform::IDENTITY,
    )?;
    let clip = shape(
        [5.2, -1.1, 36.7, 18.4],
        CornerRadii::uniform(11.0)?,
        AffineTransform::IDENTITY,
    )?;
    let error = largest_convex_error(&fill, &clip, 0..38, 0..25)?;
    assert!(
        error < SUPERSAMPLED_BOUND,
        "differs from the supersampled area by {error}"
    );
    Ok(())
}

#[test]
fn exact_area_of_rotated_elliptical_rounded_rect_under_skewed_rounded_clip_matches_supersampled_area()
-> Result<(), DrawError> {
    let rotated =
        AffineTransform::translation(14.0, -3.0)?.concat(AffineTransform::rotation(0.41)?)?;
    let fill = shape(
        [3.2, 2.1, 27.9, 19.4],
        elliptical([(9.0, 4.0), (3.25, 7.0), (0.0, 0.0), (6.5, 2.5)])?,
        rotated,
    )?;
    let skewed = AffineTransform::new([1.0, 0.15, 0.3, 1.0, -2.0, 1.0])?;
    let clip = shape(
        [4.0, 1.5, 30.0, 22.0],
        elliptical([(8.0, 5.0), (2.0, 9.0), (7.5, 7.5), (4.0, 1.0)])?,
        skewed,
    )?;
    let error = largest_convex_error(&fill, &clip, 0..40, 0..34)?;
    assert!(
        error < SUPERSAMPLED_BOUND,
        "differs from the supersampled area by {error}"
    );
    Ok(())
}

#[test]
fn exact_area_of_band_matches_supersampled_area() -> Result<(), CoverageTestFailure> {
    let outer = rounded([1.5, 1.5, 21.7, 17.2], CornerRadii::uniform(7.0)?)?;
    let inner = rounded([3.9, 4.2, 19.1, 14.6], circular([2.0, 5.5, 1.0, 0.0])?)?;
    let error = largest_band_error(outer, inner, AffineTransform::IDENTITY, 0..24, 0..19)?;
    assert!(
        error < SUPERSAMPLED_BOUND,
        "differs from the supersampled area by {error}"
    );
    Ok(())
}

#[test]
fn exact_area_of_rotated_elliptical_band_matches_supersampled_area()
-> Result<(), CoverageTestFailure> {
    let rotated =
        AffineTransform::translation(8.0, 14.0)?.concat(AffineTransform::rotation(-0.6)?)?;
    let outer = rounded(
        [0.0, 4.0, 22.0, 20.0],
        elliptical([(7.0, 4.0), (7.0, 4.0), (3.0, 6.0), (3.0, 6.0)])?,
    )?;
    let inner = rounded(
        [2.5, 6.0, 19.5, 17.5],
        elliptical([(4.0, 2.0), (5.5, 3.0), (1.0, 4.0), (0.0, 0.0)])?,
    )?;
    let error = largest_band_error(outer, inner, rotated, 0..40, 0..32)?;
    assert!(
        error < SUPERSAMPLED_BOUND,
        "differs from the supersampled area by {error}"
    );
    Ok(())
}

#[test]
fn exact_area_of_self_intersecting_star_with_a_curve_under_rotated_rounded_clip_matches_supersampled_winding()
-> Result<(), CoverageTestFailure> {
    let star = Arc::new(PathData::from_contours(vec![PathContour::new(vec![
        PathCommand::MoveTo(point(12.0, 1.0)?),
        PathCommand::LineTo(point(18.6, 21.3)?),
        PathCommand::LineTo(point(1.4, 8.8)?),
        PathCommand::QuadTo(point(12.0, 2.0)?, point(22.6, 8.8)?),
        PathCommand::LineTo(point(5.4, 21.3)?),
        PathCommand::Close,
    ])]));
    let flattened = flattened(&star)?;
    let clip = shape(
        [3.4, 2.9, 21.5, 19.3],
        CornerRadii::uniform(6.0)?,
        AffineTransform::rotation(0.2)?,
    )?;
    for rule in FillRule::ALL {
        let fill = PrimitiveCommand::FillPath {
            path: Arc::clone(&star),
            rule,
            paint: unpainted(),
        };
        let coverage = coverage_of_command(&fill, AffineTransform::IDENTITY, &[clip])?;
        let error = largest_supersampling_error(0..24, 0..23, &coverage, |y| {
            let Some(window) = cross_section(&clip, y)? else {
                return Ok(Vec::new());
            };
            Ok(
                (winding_intervals(flattened.segments(), rule, y).into_iter())
                    .filter_map(|interval| intersect_intervals(interval, window))
                    .collect(),
            )
        })?;
        assert!(
            error < SUPERSAMPLED_BOUND,
            "{rule:?} differs from the supersampled area by {error}"
        );
    }
    Ok(())
}

#[test]
fn circular_corner_under_scale_matches_elliptical_corner_at_scaled_radii() -> Result<(), DrawError>
{
    let scaled = shape(
        [2.0, 3.0, 12.0, 10.0],
        CornerRadii::uniform(3.0)?,
        AffineTransform::scale(2.0, 1.5)?,
    )?;
    let drawn = shape(
        [4.0, 4.5, 24.0, 15.0],
        elliptical([(6.0, 4.5); 4])?,
        AffineTransform::IDENTITY,
    )?;
    let (scaled, drawn) = (
        coverage_inside(&scaled, &[])?,
        coverage_inside(&drawn, &[])?,
    );
    for y in 0..17 {
        let (scaled, drawn) = (scaled.row(y), drawn.row(y));
        for x in 0..26 {
            let difference = (scaled.at(x) - drawn.at(x)).abs();
            assert!(
                difference < EXACT_BOUND,
                "pixel ({x}, {y}) differs by {difference}"
            );
        }
    }
    Ok(())
}

#[test]
fn clip_by_own_outline_keeps_half_coverage_at_a_half_covered_edge()
-> Result<(), CoverageTestFailure> {
    let card = rounded([10.5, 10.0, 40.0, 40.0], CornerRadii::uniform(8.0)?)?;
    let fill = PrimitiveCommand::FillRoundedRect {
        shape: card,
        paint: unpainted(),
    };
    for transform in [AffineTransform::IDENTITY, AffineTransform::rotation(0.3)?] {
        let own_outline = RoundedRectShape::new(card, transform)?;
        let alone = coverage_of_command(&fill, transform, &[])?;
        let clipped = coverage_of_command(&fill, transform, &[own_outline])?;
        for y in 0..55 {
            let (alone, clipped) = (alone.row(y), clipped.row(y));
            for x in 0..50 {
                let difference = (alone.at(x) - clipped.at(x)).abs();
                assert!(
                    difference < EXACT_BOUND,
                    "pixel ({x}, {y}) differs by {difference}"
                );
            }
        }
    }
    let edge = coverage_of_command(
        &fill,
        AffineTransform::IDENTITY,
        &[RoundedRectShape::new(card, AffineTransform::IDENTITY)?],
    )?;
    let half = edge.row(25).at(10);
    assert!(
        (half - 0.5).abs() < EXACT_BOUND,
        "clipped edge pixel {half}"
    );
    Ok(())
}

#[test]
fn overlapping_same_orientation_contours_give_exact_coverage_under_non_zero_and_even_odd_fill_rules()
-> Result<(), CoverageTestFailure> {
    let square = |width: f64| -> Result<PathContour, DrawError> {
        Ok(PathContour::new(vec![
            PathCommand::MoveTo(point(0.0, 0.0)?),
            PathCommand::LineTo(point(width, 0.0)?),
            PathCommand::LineTo(point(width, 1.0)?),
            PathCommand::LineTo(point(0.0, 1.0)?),
            PathCommand::Close,
        ]))
    };
    let area = |width: f64, rule: FillRule| -> Result<f64, CoverageTestFailure> {
        let fill = PrimitiveCommand::FillPath {
            path: Arc::new(PathData::from_contours(vec![
                square(width)?,
                square(width)?,
            ])),
            rule,
            paint: unpainted(),
        };
        Ok(coverage_of_command(&fill, AffineTransform::IDENTITY, &[])?
            .row(0)
            .at(0))
    };
    let full_non_zero = area(1.0, FillRule::NonZero)?;
    let full_even_odd = area(1.0, FillRule::EvenOdd)?;
    let half_non_zero = area(0.5, FillRule::NonZero)?;
    assert!(
        (full_non_zero - 1.0).abs() < EXACT_BOUND,
        "NonZero={full_non_zero}"
    );
    assert!(full_even_odd.abs() < EXACT_BOUND, "EvenOdd={full_even_odd}");
    assert!(
        (half_non_zero - 0.5).abs() < EXACT_BOUND,
        "half NonZero={half_non_zero}"
    );
    Ok(())
}

#[test]
fn band_coverage_is_zero_in_the_center_and_one_in_the_wall() -> Result<(), CoverageTestFailure> {
    let band = PrimitiveCommand::FillBand {
        outer: rounded([10.0, 10.0, 50.0, 50.0], CornerRadii::uniform(8.0)?)?,
        inner: rounded([14.0, 14.0, 46.0, 46.0], CornerRadii::uniform(4.0)?)?,
        paint: unpainted(),
    };
    let coverage = coverage_of_command(&band, AffineTransform::IDENTITY, &[])?;
    let row = coverage.row(30);
    let (center, wall) = (row.at(30), row.at(11));
    assert!(center.abs() < EXACT_BOUND, "center {center}");
    assert!((wall - 1.0).abs() < EXACT_BOUND, "wall {wall}");
    Ok(())
}

#[test]
fn a_shape_placed_in_a_leaf_under_a_clip_covers_what_it_covers_drawn_in_place()
-> Result<(), CoverageTestFailure> {
    let (radii, edges) = (CornerRadii::uniform(6.0)?, [0.0, 0.0, 20.0, 16.0]);
    let placed_at = AffineTransform::translation(10.25, 6.5)?;
    let clip = shape(
        [4.5, 3.25, 26.0, 18.75],
        CornerRadii::uniform(8.0)?,
        AffineTransform::IDENTITY,
    )?;
    let mut shapes = ShapeArena::default();
    let scope = LoweringScope {
        transform: placed_at,
        clip: clipped_by(&mut shapes, &[clip]),
        leaf: None,
        ..LoweringScope::ROOT
    };
    let command = PrimitiveCommand::FillRoundedRect {
        shape: rounded(edges, radii)?,
        paint: unpainted(),
    };
    let op = PrimitiveOp::lower(
        &command,
        scope.entering_leaf()?,
        &mut shapes,
        &mut PathCache::default(),
    )?;
    let placed = coverage_of_primitive(&op.ok_or(CoverageTestFailure::NothingLowered)?, &shapes)?;
    let fill = shape(edges, radii, placed_at)?;
    let in_place = coverage_inside(&fill, &[clip])?;
    let (alone, around) = (coverage_inside(&fill, &[])?, coverage_inside(&clip, &[])?);
    let mut both_edges_partial = 0_usize;
    for y in 0..32 {
        for x in 0..32 {
            let covered = placed.row(y).at(x);
            let expected = in_place.row(y).at(x);
            assert!(
                (covered - expected).abs() <= EXACT_BOUND,
                "({x}, {y}): {covered} placed, {expected} in place"
            );
            let product = alone.row(y).at(x) * around.row(y).at(x);
            both_edges_partial += usize::from((product - expected).abs() > EXACT_BOUND);
        }
    }
    assert!(both_edges_partial > 0);
    Ok(())
}

#[test]
fn a_shadow_placed_in_a_leaf_covers_what_it_covers_drawn_in_place()
-> Result<(), CoverageTestFailure> {
    let placed_at = AffineTransform::translation(10.25, 6.5)?;
    let command = PrimitiveCommand::RoundedShadow(RoundedShadow {
        caster: rounded([0.0, 0.0, 20.0, 16.0], CornerRadii::uniform(6.0)?)?,
        sigma: PositiveScalar::new(3.0)?,
        color: WorkingColor::from_srgb_u8(0, 0, 0, 255),
        interior: ShadowInterior::Drawn,
    });
    let mut shapes = ShapeArena::default();
    let scope = LoweringScope {
        transform: placed_at,
        clip: None,
        leaf: None,
        ..LoweringScope::ROOT
    };
    let op = PrimitiveOp::lower(
        &command,
        scope.entering_leaf()?,
        &mut shapes,
        &mut PathCache::default(),
    )?;
    let placed = coverage_of_primitive(&op.ok_or(CoverageTestFailure::NothingLowered)?, &shapes)?;
    let in_place = coverage_of_command(&command, placed_at, &[])?;
    for y in 0..48 {
        for x in 0..48 {
            let (covered, expected) = (placed.row(y).at(x), in_place.row(y).at(x));
            assert!(
                (covered - expected).abs() <= EXACT_BOUND,
                "({x}, {y}): {covered} placed, {expected} in place"
            );
        }
    }
    Ok(())
}
