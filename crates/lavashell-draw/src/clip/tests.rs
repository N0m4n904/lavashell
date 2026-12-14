// SPDX-License-Identifier: GPL-3.0-only
use super::{Clip, ClipShape, ClipSide};
use crate::DrawError;
use crate::blur::BlurEdgeMode;
use crate::color::WorkingColor;
use crate::geometry::{PixelExtent, PixelRect, RoundedRect, VectorPoint};
use crate::paint::Paint;
use crate::path::{FillRule, PathCommand, PathContour, PathData};
use crate::planner::{ExecutionPlan, FramePlanner, PassKind};
use crate::primitive::PrimitiveOp;
use crate::scalar::ScalarError;
use crate::scalar::{PositiveScalar, UnitInterval};
use crate::scene::{BackdropBlur, FrameSession, Group};
use crate::shape::ClipOutline;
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

#[test]
fn path_and_outside_clips_stay_on_the_clip_stack_and_only_inside_ones_bound_it()
-> Result<(), ClipTestFailure> {
    let inside_path = Clip {
        shape: ClipShape::Path {
            path: triangle()?,
            rule: FillRule::NonZero,
        },
        side: ClipSide::Inside,
    };
    let outside_rect = Clip {
        shape: ClipShape::Rect(PixelRect::from_edges(8.0, 6.0, 12.0, 10.0)?),
        side: ClipSide::Outside,
    };
    let card = RoundedRect::sharp(PixelRect::from_edges(0.0, 0.0, 32.0, 32.0)?);
    let mut session = FrameSession::default();
    let mut draft = session.begin(PixelExtent::new(32, 32)?);
    draft.draw(|leaf| {
        leaf.clipped(inside_path, |inside| {
            inside.clipped(outside_rect, |outside| {
                outside.fill_rounded_rect(card, Paint::solid(WorkingColor::TRANSPARENT));
            });
        });
    });
    let plan = FramePlanner::default().plan(draft.finish_borrowed())?;
    let op = first_op(&plan)?;
    let clip = op.clip().ok_or(ClipTestFailure::NoClippedPrimitive)?;
    assert_eq!(
        clip.bounds(),
        Some(PixelRect::from_edges(4.0, 4.0, 28.0, 20.0)?)
    );
    assert_eq!(plan.shapes().clip_shapes(clip), Some(&[][..]));
    let outlines = plan.shapes().outline_clips(clip);
    assert!(matches!(
        outlines
            .iter()
            .map(|clip| (clip.outline(), clip.side()))
            .collect::<Vec<_>>()[..],
        [
            (ClipOutline::Path(_), ClipSide::Inside),
            (ClipOutline::RoundedRect(_), ClipSide::Outside)
        ]
    ));
    Ok(())
}

#[test]
fn an_outside_clip_alone_bounds_nothing_left_of_or_above_the_origin() -> Result<(), ClipTestFailure>
{
    let outside_rect = Clip {
        shape: ClipShape::Rect(PixelRect::from_edges(8.0, 6.0, 12.0, 10.0)?),
        side: ClipSide::Outside,
    };
    let reaching_past_the_origin = PixelRect::from_edges(-6.0, -4.0, 4.0, 2.0)?;
    let mut session = FrameSession::default();
    let mut draft = session.begin(PixelExtent::new(32, 32)?);
    draft.draw(|leaf| {
        leaf.clipped(outside_rect, |outside| {
            outside.fill_rounded_rect(
                RoundedRect::sharp(reaching_past_the_origin),
                Paint::solid(WorkingColor::TRANSPARENT),
            );
        });
    });
    let plan = FramePlanner::default().plan(draft.finish_borrowed())?;
    let op = first_op(&plan)?;
    assert_eq!(op.clip().and_then(|clip| clip.bounds()), None);
    assert_eq!(op.visible_local_bounds(), Some(reaching_past_the_origin));
    Ok(())
}

fn assert_group_clipped_inside_path_plans_no_primitive(
    path: PathData,
) -> Result<(), ClipTestFailure> {
    let pointless = Clip {
        shape: ClipShape::Path {
            path: Arc::new(path),
            rule: FillRule::NonZero,
        },
        side: ClipSide::Inside,
    };
    let half = Group::with_opacity(UnitInterval::new(0.5)?);
    let card = RoundedRect::sharp(PixelRect::from_edges(4.0, 4.0, 20.0, 20.0)?);
    let frost = BackdropBlur {
        region: card,
        sigma: PositiveScalar::new(2.0)?,
        edge_mode: BlurEdgeMode::Clamp,
        tint: None,
    };
    let mut session = FrameSession::default();
    let mut draft = session.begin(PixelExtent::new(32, 32)?);
    draft.draw(|leaf| {
        leaf.grouped(half, |grouped| {
            grouped.clipped(pointless, |clipped| {
                clipped.fill_rounded_rect(
                    card,
                    Paint::solid(WorkingColor::from_srgb_u8(9, 9, 9, 255)),
                );
            });
            grouped.backdrop_blur(frost);
        });
    });
    let plan = FramePlanner::default().plan(draft.finish_borrowed())?;
    let composited = (plan.passes().iter())
        .filter(|pass| matches!(pass, PassKind::CompositeTarget(_)))
        .count();
    assert_eq!(composited, 1);
    assert_eq!(plan.ops(), []);
    Ok(())
}

#[test]
fn a_group_holding_an_inside_clip_along_a_path_without_contours_plans_nothing_for_the_group()
-> Result<(), ClipTestFailure> {
    assert_group_clipped_inside_path_plans_no_primitive(PathData::default())
}

#[test]
fn a_group_holding_an_inside_clip_along_a_contour_that_only_closes_plans_nothing_for_the_group()
-> Result<(), ClipTestFailure> {
    assert_group_clipped_inside_path_plans_no_primitive(PathData::from_contours(vec![
        PathContour::new(vec![PathCommand::Close]),
    ]))
}
