// SPDX-License-Identifier: GPL-3.0-only
use super::tests::backdrops;
use super::{ExecutionPlan, FramePlanner, PassKind};
use crate::DrawError;
use crate::blend::BlendMode;
use crate::blur::BlurEdgeMode;
use crate::color::{InterpolationSpace, WorkingColor};
use crate::geometry::{
    AffineTransform, CornerRadii, PixelExtent, PixelRect, RoundedRect, VectorPoint,
};
use crate::gradient::{GradientExtend, GradientKind, GradientSpec, GradientStop, GradientStops};
use crate::paint::Paint;
use crate::scalar::{PositiveScalar, UnitInterval};
use crate::scene::{BackdropBlur, FrameSession, Group};
use crate::timing::TimingLabel;
use std::sync::Arc;

fn card() -> Result<RoundedRect, DrawError> {
    Ok(RoundedRect::new(
        PixelRect::from_edges(20.0, 20.0, 220.0, 140.0)?,
        CornerRadii::uniform(12.0)?,
    ))
}

fn backdrop_blur(
    region: RoundedRect,
    tint: Option<WorkingColor>,
) -> Result<BackdropBlur, DrawError> {
    Ok(BackdropBlur {
        region,
        sigma: PositiveScalar::new(8.0)?,
        edge_mode: BlurEdgeMode::Clamp,
        tint,
    })
}

fn plan_with(
    draw: impl FnOnce(&mut crate::scene::LeafDraft) -> Result<(), DrawError>,
) -> Result<ExecutionPlan, DrawError> {
    let mut session = FrameSession::default();
    let mut draft = session.begin(PixelExtent::new(320, 240)?);
    let background = RoundedRect::sharp(PixelRect::from_edges(0.0, 0.0, 320.0, 240.0)?);
    let mut inner_error = None;
    draft.draw(|leaf| {
        leaf.fill_rounded_rect(
            background,
            Paint::solid(WorkingColor::from_srgb_u8(40, 60, 80, 255)),
        );
        if let Err(err) = draw(leaf) {
            inner_error = Some(err);
        }
    });
    if let Some(err) = inner_error {
        return Err(err);
    }
    FramePlanner::default().plan(draft.finish_borrowed())
}

#[test]
fn backdrop_blur_followed_by_matching_solid_src_over_rounded_rect_fuses_tint()
-> Result<(), DrawError> {
    let region = card()?;
    let color = WorkingColor::from_srgb_u8(20, 40, 120, 140);
    let plan = plan_with(|leaf| {
        leaf.backdrop_blur(backdrop_blur(region, None)?);
        leaf.fill_rounded_rect(region, Paint::solid(color));
        Ok(())
    })?;
    let blurs = backdrops(&plan);
    assert_eq!(blurs.len(), 1);
    assert_eq!(blurs[0].tint(), Some(color));
    assert!(matches!(
        plan.passes().last(),
        Some(PassKind::BackdropBlur(_))
    ));
    assert_eq!(plan.ops().len(), 1);
    Ok(())
}

#[test]
fn already_tinted_different_shape_gradient_non_src_over_and_reversed_order_do_not_fuse()
-> Result<(), DrawError> {
    let region = card()?;
    let existing = WorkingColor::from_srgb_u8(255, 255, 255, 40);
    let color = WorkingColor::from_srgb_u8(20, 40, 120, 140);

    let already_tinted = plan_with(|leaf| {
        leaf.backdrop_blur(backdrop_blur(region, Some(existing))?);
        leaf.fill_rounded_rect(region, Paint::solid(color));
        Ok(())
    })?;
    assert_eq!(backdrops(&already_tinted)[0].tint(), Some(existing));
    assert!(matches!(
        already_tinted.passes().last(),
        Some(PassKind::Geometry(_))
    ));

    let different_shape = RoundedRect::new(
        PixelRect::from_edges(20.0, 20.0, 220.0, 140.0)?,
        CornerRadii::uniform(6.0)?,
    );
    let mismatched = plan_with(|leaf| {
        leaf.backdrop_blur(backdrop_blur(region, None)?);
        leaf.fill_rounded_rect(different_shape, Paint::solid(color));
        Ok(())
    })?;
    assert_eq!(backdrops(&mismatched)[0].tint(), None);
    assert!(matches!(
        mismatched.passes().last(),
        Some(PassKind::Geometry(_))
    ));

    let gradient = Arc::new(GradientSpec::new(
        GradientKind::Linear {
            start: VectorPoint::new(20.0, 20.0)?,
            end: VectorPoint::new(220.0, 140.0)?,
        },
        GradientStops::new(
            GradientStop::new(UnitInterval::ZERO, color),
            vec![GradientStop::new(UnitInterval::ONE, existing)],
        )?,
        GradientExtend::Clamp,
        InterpolationSpace::Srgb,
    )?);
    let with_gradient = plan_with(|leaf| {
        leaf.backdrop_blur(backdrop_blur(region, None)?);
        leaf.fill_rounded_rect(region, Paint::gradient(gradient));
        Ok(())
    })?;
    assert_eq!(backdrops(&with_gradient)[0].tint(), None);
    assert!(matches!(
        with_gradient.passes().last(),
        Some(PassKind::Geometry(_))
    ));

    let non_src_over = plan_with(|leaf| {
        leaf.backdrop_blur(backdrop_blur(region, None)?);
        leaf.fill_rounded_rect(region, Paint::solid(color).with_blend(BlendMode::Multiply));
        Ok(())
    })?;
    assert_eq!(backdrops(&non_src_over)[0].tint(), None);
    assert!(matches!(
        non_src_over.passes().last(),
        Some(PassKind::Geometry(_))
    ));

    let fill_first = plan_with(|leaf| {
        leaf.fill_rounded_rect(region, Paint::solid(color));
        leaf.backdrop_blur(backdrop_blur(region, None)?);
        Ok(())
    })?;
    assert_eq!(backdrops(&fill_first)[0].tint(), None);
    assert_eq!(fill_first.ops().len(), 2);
    Ok(())
}

#[test]
fn backdrop_blur_never_fuses_across_clip_transform_group_or_timed_scope_boundaries()
-> Result<(), DrawError> {
    let region = card()?;
    let color = WorkingColor::from_srgb_u8(20, 40, 120, 140);
    let clip = RoundedRect::sharp(PixelRect::from_edges(0.0, 0.0, 320.0, 240.0)?);
    let shift = AffineTransform::translation(0.0, 0.0)?;
    let group = Group::with_opacity(UnitInterval::new(0.5)?);
    let label = TimingLabel::numbered(1);

    let clipped = plan_with(|leaf| {
        leaf.backdrop_blur(backdrop_blur(region, None)?);
        leaf.clipped(clip, |inside| {
            inside.fill_rounded_rect(region, Paint::solid(color));
        });
        Ok(())
    })?;
    assert_eq!(backdrops(&clipped)[0].tint(), None);
    assert!(matches!(
        clipped.passes().last(),
        Some(PassKind::Geometry(_))
    ));

    let transformed = plan_with(|leaf| {
        leaf.backdrop_blur(backdrop_blur(region, None)?);
        leaf.transformed(shift, |moved| {
            moved.fill_rounded_rect(region, Paint::solid(color));
        });
        Ok(())
    })?;
    assert_eq!(backdrops(&transformed)[0].tint(), None);
    assert!(matches!(
        transformed.passes().last(),
        Some(PassKind::Geometry(_))
    ));

    let grouped = plan_with(|leaf| {
        leaf.backdrop_blur(backdrop_blur(region, None)?);
        leaf.grouped(group, |inside| {
            inside.fill_rounded_rect(region, Paint::solid(color));
        });
        Ok(())
    })?;
    assert_eq!(backdrops(&grouped)[0].tint(), None);
    assert!(matches!(
        grouped.passes().last(),
        Some(PassKind::Geometry(_))
    ));

    let timed = plan_with(|leaf| {
        leaf.backdrop_blur(backdrop_blur(region, None)?);
        leaf.timed(label, |inside| {
            inside.fill_rounded_rect(region, Paint::solid(color));
        });
        Ok(())
    })?;
    assert_eq!(backdrops(&timed)[0].tint(), None);
    assert!(matches!(timed.passes().last(), Some(PassKind::Geometry(_))));
    Ok(())
}

#[test]
fn offscreen_backdrop_blur_and_matching_tint_fill_cull_together_without_leaking_fill()
-> Result<(), DrawError> {
    let offscreen = RoundedRect::new(
        PixelRect::from_edges(400.0, 400.0, 560.0, 520.0)?,
        CornerRadii::uniform(12.0)?,
    );
    let color = WorkingColor::from_srgb_u8(20, 40, 120, 140);
    let blur = backdrop_blur(offscreen, None)?;
    let mut session = FrameSession::default();
    let mut draft = session.begin(PixelExtent::new(320, 240)?);
    draft.draw(|leaf| {
        leaf.backdrop_blur(blur);
        leaf.fill_rounded_rect(offscreen, Paint::solid(color));
    });
    let plan = FramePlanner::default().plan(draft.finish_borrowed())?;
    assert_eq!(backdrops(&plan), []);
    assert_eq!(plan.ops(), []);
    assert_eq!(plan.culled_count, 1);
    assert_eq!(plan.passes().len(), 1);
    assert!(matches!(
        &plan.passes()[0],
        PassKind::Geometry(geometry) if plan.batches_of(geometry).is_empty()
    ));
    Ok(())
}

#[test]
fn overflowing_backdrop_blur_reports_error_and_still_emits_following_matching_tint_fill()
-> Result<(), DrawError> {
    let extent = PixelExtent::new(320, 240)?;
    let background = RoundedRect::sharp(PixelRect::from_edges(0.0, 0.0, 320.0, 240.0)?);
    let region = card()?;
    let color = WorkingColor::from_srgb_u8(20, 40, 120, 140);
    let overflowing = BackdropBlur {
        region,
        sigma: PositiveScalar::new(1e12)?,
        edge_mode: BlurEdgeMode::Clamp,
        tint: None,
    };
    let mut session = FrameSession::default();
    let mut draft = session.begin(extent);
    draft.draw(|leaf| {
        leaf.fill_rounded_rect(
            background,
            Paint::solid(WorkingColor::from_srgb_u8(40, 60, 80, 255)),
        );
        leaf.backdrop_blur(overflowing);
        leaf.fill_rounded_rect(region, Paint::solid(color));
    });
    let mut scratch = super::PlanningScratch::default();
    let mut paths = crate::primitive::PathCache::default();
    let mut plan = ExecutionPlan::empty(extent);
    let mut reported = Vec::new();
    scratch.plan_into_reporting(draft.finish_borrowed(), &mut paths, &mut plan, |error| {
        reported.push(matches!(
            error,
            DrawError::Lowering {
                command: crate::scene::CommandKind::BackdropBlur,
                source,
            } if matches!(source.as_ref(), DrawError::BlurTooWide { .. })
        ));
    })?;
    assert_eq!(reported, [true]);
    assert_eq!(backdrops(&plan), []);
    assert_eq!(plan.ops().len(), 2);
    assert_eq!(
        plan.ops()[1].paint(),
        &crate::primitive::PrimitivePaint::Brushed(Paint::solid(color))
    );
    assert_eq!(plan.ops()[1].bounds(), region.rect);
    Ok(())
}
