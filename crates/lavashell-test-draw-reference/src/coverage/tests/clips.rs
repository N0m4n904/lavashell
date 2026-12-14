// SPDX-License-Identifier: GPL-3.0-only
use crate::coverage::coverage_of_primitive;
use lavashell_draw::{
    Clip, ClipShape, ClipSide, DrawError, ExecutionPlan, FillRule, FramePlanner, FrameSession,
    LeafDraft, Paint, PassKind, PathCommand, PathContour, PathData, PixelExtent, PixelRect,
    PrimitiveOp, RoundedRect, ScalarError, VectorPoint, WorkingColor,
};
use std::sync::Arc;

#[derive(Debug, thiserror::Error)]
enum ClipTestFailure {
    #[error(transparent)]
    Draw(#[from] DrawError),
    #[error(transparent)]
    Scalar(#[from] ScalarError),
    #[error("the plan holds no clipped primitive")]
    NoClippedPrimitive,
}

fn triangle() -> Result<Arc<PathData>, DrawError> {
    Ok(Arc::new(PathData::from_contours(vec![PathContour::new(
        vec![
            PathCommand::MoveTo(VectorPoint::new(4.0, 4.0)?),
            PathCommand::LineTo(VectorPoint::new(28.0, 4.0)?),
            PathCommand::LineTo(VectorPoint::new(4.0, 20.0)?),
            PathCommand::Close,
        ],
    )])))
}

fn first_op(plan: &ExecutionPlan) -> Result<&PrimitiveOp, ClipTestFailure> {
    (plan.passes().iter())
        .find_map(|pass| match pass {
            PassKind::Geometry(geometry) => plan.batches_of(geometry).first(),
            PassKind::BackdropBlur(_) | PassKind::CompositeTarget(_) => None,
        })
        .and_then(|batch| plan.ops_of(batch).first())
        .ok_or(ClipTestFailure::NoClippedPrimitive)
}

fn coverage_under(
    clip: Clip,
    fill: impl FnOnce(&mut LeafDraft),
    pixels: &[(u32, u32)],
) -> Result<Vec<f64>, ClipTestFailure> {
    let mut session = FrameSession::default();
    let mut draft = session.begin(PixelExtent::new(32, 32)?);
    draft.draw(|leaf| leaf.clipped(clip, fill));
    let plan = FramePlanner::default().plan(draft.finish_borrowed())?;
    let coverage = coverage_of_primitive(first_op(&plan)?, plan.shapes())?;
    Ok((pixels.iter())
        .map(|&(x, y)| coverage.row(y).at(x))
        .collect())
}

fn clipped_coverage(clip: Clip, pixels: &[(u32, u32)]) -> Result<Vec<f64>, ClipTestFailure> {
    let card = RoundedRect::sharp(PixelRect::from_edges(0.0, 0.0, 32.0, 32.0)?);
    coverage_under(
        clip,
        |clipped| clipped.fill_rounded_rect(card, Paint::solid(WorkingColor::TRANSPARENT)),
        pixels,
    )
}

fn square(left: f64, top: f64, right: f64, bottom: f64) -> Result<Arc<PathData>, DrawError> {
    let point = |x: f64, y: f64| VectorPoint::new(x, y);
    Ok(Arc::new(PathData::from_contours(vec![PathContour::new(
        vec![
            PathCommand::MoveTo(point(left, top)?),
            PathCommand::LineTo(point(right, top)?),
            PathCommand::LineTo(point(right, bottom)?),
            PathCommand::LineTo(point(left, bottom)?),
            PathCommand::Close,
        ],
    )])))
}

#[test]
fn a_path_under_a_path_clip_of_its_own_outline_keeps_half_coverage_at_a_half_covered_edge()
-> Result<(), ClipTestFailure> {
    let outline = square(4.0, 4.0, 20.5, 20.0)?;
    let own_outline = Clip {
        shape: ClipShape::Path {
            path: Arc::clone(&outline),
            rule: FillRule::NonZero,
        },
        side: ClipSide::Inside,
    };
    let fill = |clipped: &mut LeafDraft| {
        clipped.fill_path(
            outline,
            FillRule::NonZero,
            Paint::solid(WorkingColor::TRANSPARENT),
        );
    };
    assert_eq!(
        coverage_under(own_outline, fill, &[(20, 10), (10, 10)])?,
        [0.5, 1.0]
    );
    Ok(())
}

#[test]
fn an_outside_clip_takes_the_area_inside_it_from_a_partly_covered_pixel()
-> Result<(), ClipTestFailure> {
    let outside = Clip {
        shape: ClipShape::Rect(PixelRect::from_edges(10.25, 0.0, 32.0, 32.0)?),
        side: ClipSide::Outside,
    };
    let card = square(0.0, 0.0, 10.5, 32.0)?;
    let fill = |clipped: &mut LeafDraft| {
        clipped.fill_path(
            card,
            FillRule::NonZero,
            Paint::solid(WorkingColor::TRANSPARENT),
        );
    };
    assert_eq!(coverage_under(outside, fill, &[(10, 5)])?, [0.25]);
    Ok(())
}

#[test]
fn an_outside_clip_covers_the_pixel_area_minus_the_area_inside_it() -> Result<(), ClipTestFailure> {
    let outside = Clip {
        shape: ClipShape::Rect(PixelRect::from_edges(8.5, 6.0, 12.0, 10.25)?),
        side: ClipSide::Outside,
    };
    let covered = clipped_coverage(outside, &[(9, 7), (8, 7), (9, 10), (8, 10), (20, 20)])?;
    assert_eq!(covered, [0.0, 0.5, 0.75, 1.0 - 0.5 * 0.25, 1.0]);
    Ok(())
}

#[test]
fn a_path_clip_covers_the_area_of_the_pixel_inside_the_path() -> Result<(), ClipTestFailure> {
    let inside = Clip {
        shape: ClipShape::Path {
            path: triangle()?,
            rule: FillRule::NonZero,
        },
        side: ClipSide::Inside,
    };
    let covered = clipped_coverage(inside, &[(5, 5), (3, 5), (18, 10)])?;
    assert_eq!(covered[..2], [1.0, 0.0]);
    assert!((covered[2] - 1.0 / 3.0).abs() < 1e-12);
    Ok(())
}

#[test]
fn a_path_clip_whose_edge_crosses_a_pixel_cuts_that_pixel_once() -> Result<(), ClipTestFailure> {
    let point = |x: f64, y: f64| VectorPoint::new(x, y);
    let inside = Clip {
        shape: ClipShape::Path {
            path: Arc::new(PathData::from_contours(vec![PathContour::new(vec![
                PathCommand::MoveTo(point(4.0, 4.5)?),
                PathCommand::LineTo(point(28.0, 4.5)?),
                PathCommand::LineTo(point(28.0, 20.0)?),
                PathCommand::LineTo(point(4.0, 20.0)?),
                PathCommand::Close,
            ])])),
            rule: FillRule::NonZero,
        },
        side: ClipSide::Inside,
    };
    assert_eq!(clipped_coverage(inside, &[(10, 4)])?, [0.5]);
    Ok(())
}
