// SPDX-License-Identifier: GPL-3.0-only
use super::{
    BackdropBlurPass, CompositePass, ExecutionPlan, FramePlanner, PassKind, PlannerMetrics,
    TargetStart, WorkingTargetId,
};
use crate::DrawError;
use crate::blend::BlendMode;
use crate::blur::{BlurEdgeMode, BlurPyramidPlan};
use crate::color::WorkingColor;
use crate::geometry::{AffineTransform, CornerRadii, PixelExtent, PixelRect, RoundedRect};
use crate::paint::Paint;
use crate::program::{DestinationBlur, Program, ProgramCall, ReadsDestination};
use crate::scalar::{NonNegativeScalar, PositiveScalar, UnitInterval};
use crate::scene::{BackdropBlur, FrameSession, Group, LeafDraft, RetainedLeaf};
use crate::shape::RoundedRectShape;
use crate::timing::TimingLabel;

pub(super) struct ReadsBlurredDestination;

impl Program for ReadsBlurredDestination {
    type Parameters = ();
    type Element = ();
    type Reads = ReadsDestination;
}

struct ReadsItsOwnPixels;

impl Program for ReadsItsOwnPixels {
    type Parameters = ();
    type Element = ();
    type Reads = ReadsDestination;
}

#[derive(Debug, thiserror::Error)]
pub(super) enum PlanTestFailure {
    #[error(transparent)]
    Draw(#[from] DrawError),
    #[error("the plan holds other passes than the test expects")]
    UnexpectedPasses,
}

pub(super) fn rect(min_x: f64, min_y: f64, max_x: f64, max_y: f64) -> Result<PixelRect, DrawError> {
    PixelRect::from_edges(min_x, min_y, max_x, max_y)
}

pub(super) fn sharp(
    min_x: f64,
    min_y: f64,
    max_x: f64,
    max_y: f64,
) -> Result<RoundedRect, DrawError> {
    Ok(RoundedRect::sharp(rect(min_x, min_y, max_x, max_y)?))
}

pub(super) fn red() -> Paint {
    Paint::solid(WorkingColor::from_srgb_u8(200, 40, 40, 255))
}

pub(super) fn plan_of(
    extent: PixelExtent,
    damage: Option<PixelRect>,
    build: impl FnOnce(&mut LeafDraft),
) -> Result<ExecutionPlan, DrawError> {
    let mut session = FrameSession::default();
    let mut draft = session.begin(extent);
    if let Some(damage) = damage {
        draft.set_damage(damage);
    }
    draft.draw(build);
    FramePlanner::default().plan(draft.finish_borrowed())
}

fn plan_of_group(children: [RoundedRect; 2]) -> Result<ExecutionPlan, DrawError> {
    let half = Group::with_opacity(UnitInterval::new(0.5)?);
    plan_of(PixelExtent::new(100, 100)?, None, |leaf| {
        leaf.grouped(half, |grouped| {
            for child in children {
                grouped.fill_rounded_rect(child, red());
            }
        });
    })
}

pub(super) fn composites(plan: &ExecutionPlan) -> Vec<CompositePass> {
    (plan.passes().iter())
        .filter_map(|pass| match pass {
            PassKind::CompositeTarget(composite) => Some(composite.clone()),
            PassKind::Geometry(_) | PassKind::BackdropBlur(_) => None,
        })
        .collect()
}

fn only_composite(plan: &ExecutionPlan) -> Result<CompositePass, PlanTestFailure> {
    let [composite] = composites(plan)
        .try_into()
        .map_err(|_others| PlanTestFailure::UnexpectedPasses)?;
    Ok(composite)
}

#[test]
fn planner_folds_disjoint_opacity_groups_and_renders_overlapping_ones_offscreen()
-> Result<(), PlanTestFailure> {
    let disjoint = plan_of_group([sharp(0.0, 0.0, 20.0, 20.0)?, sharp(40.0, 0.0, 60.0, 20.0)?])?;
    assert_eq!(disjoint.metrics().folded_groups, 1);
    assert_eq!(disjoint.metrics().offscreen_targets, 0);
    assert!(
        (disjoint.ops().iter()).all(|op| op.group_opacity().map(UnitInterval::get) == Some(0.5)),
        "folded ops keep the group opacity apart from their paint"
    );

    let sharing_a_pixel =
        plan_of_group([sharp(0.0, 0.0, 20.3, 20.0)?, sharp(20.6, 0.0, 40.0, 20.0)?])?;
    assert_eq!(sharing_a_pixel.metrics().folded_groups, 0);
    assert_eq!(sharing_a_pixel.metrics().offscreen_targets, 1);

    let overlapping = plan_of_group([sharp(0.0, 0.0, 30.0, 30.0)?, sharp(15.0, 0.0, 45.0, 30.0)?])?;
    assert_eq!(overlapping.metrics().folded_groups, 0);
    assert_eq!(overlapping.metrics().offscreen_targets, 1);
    assert!((overlapping.ops().iter()).all(|op| op.group_opacity().is_none()));
    assert_eq!(
        only_composite(&overlapping)?.bounds(),
        rect(0.0, 0.0, 45.0, 30.0)?
    );
    Ok(())
}

#[test]
fn group_composite_is_bounded_by_its_children_and_culled_when_they_miss_the_damage()
-> Result<(), PlanTestFailure> {
    let extent = PixelExtent::new(100, 100)?;
    let sigma = PositiveScalar::new(2.0)?;
    let blurred = Group {
        blur: Some(sigma),
        ..Group::with_opacity(UnitInterval::ONE)
    };
    let card = sharp(40.0, 40.0, 50.0, 50.0)?;
    let clip = sharp(10.0, 10.0, 80.0, 45.0)?;
    let drawn = plan_of(extent, None, |leaf| {
        leaf.clipped(clip, |clipped| {
            clipped.grouped(blurred.clone(), |grouped| {
                grouped.fill_rounded_rect(card, red());
            });
        });
    })?;
    let composite = only_composite(&drawn)?;
    let children_and_reach =
        card.rect
            .grown(NonNegativeScalar::new(BlurPyramidPlan::largest_reach(
                sigma,
            )?)?)?;
    assert!(composite.clip().is_some());
    assert_eq!(
        Some(composite.bounds()),
        children_and_reach
            .intersect(clip.rect)
            .map(PixelRect::covered_pixels)
    );

    let missed = plan_of(extent, Some(rect(0.0, 80.0, 20.0, 100.0)?), |leaf| {
        leaf.grouped(blurred, |grouped| grouped.fill_rounded_rect(card, red()));
    })?;
    assert_eq!(composites(&missed), []);
    assert_eq!(missed.metrics().culled_count, 1);

    let replacing = Group {
        blend: BlendMode::SrcIn,
        ..Group::with_opacity(UnitInterval::ONE)
    };
    let everywhere = plan_of(extent, Some(rect(0.0, 80.0, 20.0, 100.0)?), |leaf| {
        leaf.grouped(replacing, |grouped| grouped.fill_rounded_rect(card, red()));
    })?;
    assert_eq!(
        only_composite(&everywhere)?.bounds(),
        rect(0.0, 80.0, 20.0, 100.0)?
    );
    Ok(())
}

pub(super) fn scissors_of(plan: &ExecutionPlan, target: WorkingTargetId) -> Vec<PixelRect> {
    (plan.passes().iter())
        .filter_map(|pass| match pass {
            PassKind::Geometry(geometry) if geometry.target() == target => Some(geometry.scissor()),
            PassKind::Geometry(_) | PassKind::BackdropBlur(_) | PassKind::CompositeTarget(_) => {
                None
            }
        })
        .collect()
}

#[test]
fn a_program_reading_the_blurred_destination_grows_its_group_target_by_what_it_reads()
-> Result<(), PlanTestFailure> {
    let extent = PixelExtent::new(100, 100)?;
    let sigma = PositiveScalar::new(2.0)?;
    let blur = DestinationBlur {
        sigma,
        edge: BlurEdgeMode::Clamp,
    };
    let read = ReadsDestination {
        reach: NonNegativeScalar::new(3.0)?,
        blur: Some(blur),
    };
    let half = Group::with_opacity(UnitInterval::new(0.5)?);
    let cards = [
        sharp(40.0, 40.0, 50.0, 50.0)?,
        sharp(42.0, 42.0, 52.0, 52.0)?,
    ];
    let plan = plan_of(extent, None, |leaf| {
        leaf.grouped(half, |grouped| {
            for card in cards {
                grouped.fill_rounded_rect(card, red());
            }
            grouped.run_program(
                cards[0],
                ProgramCall::<ReadsBlurredDestination>::new((), [], read),
            );
        });
    })?;
    let scissors = scissors_of(&plan, WorkingTargetId::ROOT.nested());
    let blurred_reach = BlurPyramidPlan::plan(sigma, blur.edge, extent)?.reach();
    let drawn = rect(40.0, 40.0, 52.0, 52.0)?;
    let read_area = drawn
        .grown(NonNegativeScalar::new(read.reach.get() + blurred_reach)?)?
        .covered_pixels();
    assert_eq!(scissors, [read_area]);
    Ok(())
}

#[test]
fn a_fade_around_an_isolated_group_holding_a_backdrop_keeps_its_target_to_its_content()
-> Result<(), PlanTestFailure> {
    let extent = PixelExtent::new(100, 100)?;
    let half = Group::with_opacity(UnitInterval::new(0.5)?);
    let multiply = Group {
        blend: BlendMode::Multiply,
        ..Group::with_opacity(UnitInterval::ONE)
    };
    let card = sharp(35.0, 35.0, 50.0, 50.0)?;
    let region = sharp(30.0, 30.0, 60.0, 60.0)?;
    let backdrop = BackdropBlur {
        region,
        sigma: PositiveScalar::new(4.0)?,
        edge_mode: BlurEdgeMode::Clamp,
        tint: None,
    };
    let plan = plan_of(extent, None, |leaf| {
        leaf.grouped(half, |fade| {
            fade.grouped(multiply, |isolated| {
                isolated.fill_rounded_rect(card, red());
                isolated.backdrop_blur(backdrop);
            });
        });
    })?;
    let fade = WorkingTargetId::ROOT.nested();
    assert_eq!(scissors_of(&plan, fade), [region.rect]);
    Ok(())
}

#[test]
fn damage_that_misses_the_target_plans_nothing_and_fractional_damage_scissors_its_covered_pixels()
-> Result<(), PlanTestFailure> {
    let extent = PixelExtent::new(64, 64)?;
    let card = sharp(0.0, 0.0, 64.0, 64.0)?;
    let missed = plan_of(extent, Some(rect(70.0, 70.0, 90.0, 90.0)?), |leaf| {
        leaf.fill_rounded_rect(card, red());
    })?;
    assert_eq!(missed, ExecutionPlan::empty(extent));
    let fractional = plan_of(extent, Some(rect(10.4, 20.6, 30.2, 70.0)?), |leaf| {
        leaf.fill_rounded_rect(card, red());
    })?;
    assert_eq!(fractional.scissor(), Some(rect(10.0, 20.0, 31.0, 64.0)?));
    let [PassKind::Geometry(pass)] = fractional.passes() else {
        return Err(PlanTestFailure::UnexpectedPasses);
    };
    assert_eq!(pass.scissor(), rect(10.0, 20.0, 31.0, 64.0)?);
    Ok(())
}

#[test]
fn overlapping_instances_share_a_batch_only_where_coverage_folds_into_the_source()
-> Result<(), DrawError> {
    let extent = PixelExtent::new(64, 64)?;
    let cards = [0.0, 10.0, 40.0]
        .map(|offset| sharp(offset, 0.0, offset + 20.0, 20.0))
        .into_iter()
        .collect::<Result<Vec<_>, _>>()?;
    let color = WorkingColor::from_srgb_u8(90, 160, 220, 200);
    let mut session = FrameSession::default();
    let mut planner = FramePlanner::default();
    for mode in BlendMode::ALL {
        let mut draft = session.begin(extent);
        draft.draw(|leaf| {
            for card in &cards {
                leaf.fill_rounded_rect(*card, Paint::solid(color).with_blend(mode));
            }
        });
        let batches = planner.plan(draft.finish_borrowed())?.metrics().batch_count;
        let expected = if mode.coverage_folds_into_source() {
            1
        } else {
            2
        };
        assert_eq!(batches, expected, "{mode:?}");
    }
    Ok(())
}

#[test]
fn clip_stack_keeps_every_clip_that_its_bounds_do_not_draw_exactly() -> Result<(), PlanTestFailure>
{
    let extent = PixelExtent::new(64, 64)?;
    let (outer, inner, card) = (
        sharp(2.0, 2.0, 60.0, 60.0)?,
        sharp(8.0, 8.0, 40.0, 40.0)?,
        sharp(4.0, 4.0, 50.0, 50.0)?,
    );
    let turn = AffineTransform::rotation(0.2)?;
    let plan = plan_of(extent, None, |leaf| {
        leaf.clipped(outer, |clipped| {
            clipped.transformed(turn, |turned| {
                turned.clipped(inner, |inside| {
                    inside.fill_rounded_rect(card, Paint::solid(WorkingColor::TRANSPARENT));
                });
            });
        });
    })?;
    let [PassKind::Geometry(pass)] = plan.passes() else {
        return Err(PlanTestFailure::UnexpectedPasses);
    };
    let [batch] = plan.batches_of(pass) else {
        return Err(PlanTestFailure::UnexpectedPasses);
    };
    let [op] = plan.ops_of(batch) else {
        return Err(PlanTestFailure::UnexpectedPasses);
    };
    let turned_inner = RoundedRectShape::new(inner, turn)?;
    let clip = op.clip().ok_or(PlanTestFailure::UnexpectedPasses)?;
    assert_eq!(plan.shapes().clip_shapes(clip), Some(&[turned_inner][..]));
    let shapes: Vec<_> = (clip.shape_ids())
        .map(|id| plan.shapes().shape(id))
        .collect();
    assert_eq!(shapes, [Some(&turned_inner)]);
    assert_eq!(clip.bounds(), outer.rect.intersect(turned_inner.bounds()));
    Ok(())
}

fn record_cards(
    leaf: &mut LeafDraft,
    cards: &[RoundedRect],
    color: WorkingColor,
) -> Result<(), DrawError> {
    let isolated = Group::with_opacity(UnitInterval::new(0.8)?);
    let backdrop = BackdropBlur {
        region: RoundedRect::new(
            rect(100.0, 100.0, 400.0, 300.0)?,
            CornerRadii::uniform(12.0)?,
        ),
        sigma: PositiveScalar::new(6.0)?,
        edge_mode: BlurEdgeMode::Clamp,
        tint: Some(WorkingColor::from_srgb_u8(255, 255, 255, 40)),
    };
    let clip = RoundedRect::new(
        rect(20.0, 20.0, 1200.0, 700.0)?,
        CornerRadii::uniform(16.0)?,
    );
    leaf.clipped(clip, |clipped| {
        for pair in cards.chunks(2) {
            clipped.grouped(isolated.clone(), |grouped| {
                for card in pair {
                    grouped.fill_rounded_rect(*card, Paint::solid(color));
                }
            });
        }
        clipped.backdrop_blur(backdrop);
    });
    Ok(())
}

#[test]
fn plan_into_reuses_its_buffers_and_matches_the_plan_from_a_fresh_planner()
-> Result<(), PlanTestFailure> {
    let extent = PixelExtent::new(1280, 720)?;
    let background = WorkingColor::from_srgb_u8(20, 24, 30, 255);
    let card_color = WorkingColor::from_srgb_u8(60, 70, 90, 255);
    let radii = CornerRadii::uniform(10.0)?;
    let cards = (0..50_u32)
        .map(|index| {
            let (column, row) = (f64::from(index % 10), f64::from(index / 10));
            Ok(RoundedRect::new(
                PixelRect::from_origin_size(column * 120.0, row * 130.0, 130.0, 110.0)?,
                radii,
            ))
        })
        .collect::<Result<Vec<_>, DrawError>>()?;
    let mut session = FrameSession::default();
    let mut record_and_plan = |planner: &mut FramePlanner, plan: &mut ExecutionPlan| {
        let mut draft = session.begin(extent);
        draft.clear(background);
        let mut recorded = Ok(());
        draft.draw(|leaf| recorded = record_cards(leaf, &cards, card_color));
        recorded?;
        planner.plan_into(draft.finish_borrowed(), plan)
    };
    let mut planner = FramePlanner::default();
    let mut plan = ExecutionPlan::empty(extent);
    record_and_plan(&mut planner, &mut plan)?;
    let buffers = (
        plan.passes.as_ptr(),
        plan.batches.as_ptr(),
        plan.direct_ops.as_ptr(),
    );
    for _frame in 0..8 {
        record_and_plan(&mut planner, &mut plan)?;
    }
    let mut fresh = ExecutionPlan::empty(extent);
    record_and_plan(&mut FramePlanner::default(), &mut fresh)?;

    assert_eq!(
        (
            plan.passes.as_ptr(),
            plan.batches.as_ptr(),
            plan.direct_ops.as_ptr()
        ),
        buffers
    );
    assert_eq!(plan, fresh);
    assert_eq!(plan.scissor(), Some(PixelRect::from_extent(extent)));
    assert_eq!(
        plan.metrics(),
        PlannerMetrics {
            pass_count: 1 + 25 * 2 + 1,
            batch_count: 25,
            primitive_count: 50,
            culled_count: 0,
            folded_groups: 0,
            offscreen_targets: 1,
        }
    );
    let [PassKind::Geometry(first), ..] = plan.passes() else {
        return Err(PlanTestFailure::UnexpectedPasses);
    };
    assert_eq!(
        (first.target(), first.start()),
        (
            WorkingTargetId::ROOT,
            Some(TargetStart::FrameClear(background))
        )
    );
    Ok(())
}

#[test]
fn failed_plan_into_leaves_an_empty_plan() -> Result<(), DrawError> {
    let extent = PixelExtent::new(32, 32)?;
    let card = sharp(2.0, 2.0, 20.0, 20.0)?;
    let huge = AffineTransform::scale(1e200, 1e200)?;
    let mut session = FrameSession::default();
    let mut planner = FramePlanner::default();
    let mut plan = ExecutionPlan::empty(extent);
    let mut draft = session.begin(extent);
    draft.draw(|leaf| leaf.fill_rounded_rect(card, red()));
    planner.plan_into(draft.finish_borrowed(), &mut plan)?;
    assert_eq!(plan.metrics().primitive_count, 1);

    let mut draft = session.begin(extent);
    draft.draw(|leaf| {
        leaf.fill_rounded_rect(card, red());
        leaf.transformed(huge, |outer| {
            outer.transformed(huge, |inner| inner.fill_rounded_rect(card, red()));
        });
    });
    assert!(
        planner
            .plan_into(draft.finish_borrowed(), &mut plan)
            .is_err()
    );
    assert_eq!(plan, ExecutionPlan::empty(extent));
    Ok(())
}

pub(super) fn backdrops(plan: &ExecutionPlan) -> Vec<BackdropBlurPass> {
    (plan.passes().iter())
        .filter_map(|pass| match pass {
            PassKind::BackdropBlur(backdrop) => Some(backdrop.clone()),
            PassKind::Geometry(_) | PassKind::CompositeTarget(_) => None,
        })
        .collect()
}

pub(super) fn blur_of(region: RoundedRect, sigma: f64) -> Result<BackdropBlur, DrawError> {
    Ok(BackdropBlur {
        region,
        sigma: PositiveScalar::new(sigma)?,
        edge_mode: BlurEdgeMode::Clamp,
        tint: None,
    })
}

pub(super) fn reach_of(sigma: f64, extent: PixelExtent) -> Result<f64, DrawError> {
    let sigma = PositiveScalar::new(sigma)?;
    Ok(BlurPyramidPlan::plan(sigma, BlurEdgeMode::Clamp, extent)?.reach())
}

fn root_scissor(plan: &ExecutionPlan) -> Result<PixelRect, PlanTestFailure> {
    match plan.passes() {
        [PassKind::Geometry(root), ..] if root.target() == WorkingTargetId::ROOT => {
            Ok(root.scissor())
        }
        _ => Err(PlanTestFailure::UnexpectedPasses),
    }
}

fn plan_with_backdrops(
    extent: PixelExtent,
    damage: PixelRect,
    regions: &[RoundedRect],
    sigma: f64,
) -> Result<ExecutionPlan, DrawError> {
    let blurs = (regions.iter())
        .map(|region| blur_of(*region, sigma))
        .collect::<Result<Vec<_>, _>>()?;
    let everywhere = sharp(0.0, 0.0, 400.0, 400.0)?;
    plan_of(extent, Some(damage), |leaf| {
        leaf.fill_rounded_rect(everywhere, red());
        for blur in blurs {
            leaf.backdrop_blur(blur);
        }
    })
}

#[test]
fn a_backdrop_in_a_group_writes_only_the_group_area_grown_by_the_reach_of_the_backdrops_after_it()
-> Result<(), PlanTestFailure> {
    let extent = PixelExtent::new(400, 400)?;
    let area = sharp(150.0, 150.0, 250.0, 250.0)?;
    let everywhere = sharp(0.0, 0.0, 400.0, 400.0)?;
    let (first_sigma, last_sigma) = (3.0, 5.0);
    let (first, last) = (
        blur_of(everywhere, first_sigma)?,
        blur_of(everywhere, last_sigma)?,
    );
    let half = Group::with_opacity(UnitInterval::new(0.5)?);
    let plan = plan_of(extent, None, |leaf| {
        leaf.clipped(area, |clipped| {
            clipped.grouped(half, |grouped| {
                grouped.fill_rounded_rect(everywhere, red());
                grouped.backdrop_blur(first);
                grouped.backdrop_blur(last);
            });
        });
    })?;
    let [first, last] = backdrops(&plan)
        .try_into()
        .map_err(|_others| PlanTestFailure::UnexpectedPasses)?;
    assert_eq!(last.written(), area.rect);
    assert_eq!(
        first.written(),
        area.rect
            .grown_within(reach_of(last_sigma, extent)?, extent)?
    );
    Ok(())
}

#[test]
fn a_scaled_program_reading_the_destination_grows_its_group_target_by_its_reach_in_pixels()
-> Result<(), PlanTestFailure> {
    let extent = PixelExtent::new(100, 100)?;
    let read = ReadsDestination {
        reach: NonNegativeScalar::new(3.0)?,
        blur: None,
    };
    let card = sharp(20.0, 20.0, 25.0, 25.0)?;
    let doubled = AffineTransform::scale(2.0, 2.0)?;
    let half = Group::with_opacity(UnitInterval::new(0.5)?);
    let plan = plan_of(extent, None, |leaf| {
        leaf.transformed(doubled, |scaled| {
            scaled.grouped(half, |grouped| {
                grouped.fill_rounded_rect(card, red());
                grouped.run_program(
                    card,
                    ProgramCall::<ReadsBlurredDestination>::new((), [], read),
                );
            });
        });
    })?;
    let scissors = scissors_of(&plan, WorkingTargetId::ROOT.nested());
    let read_area =
        rect(40.0, 40.0, 50.0, 50.0)?.grown(NonNegativeScalar::new(2.0 * read.reach.get())?)?;
    assert_eq!(scissors, [read_area.covered_pixels()]);
    Ok(())
}

#[test]
fn a_damage_over_a_program_reading_only_its_own_pixels_stays_as_requested()
-> Result<(), PlanTestFailure> {
    let extent = PixelExtent::new(400, 400)?;
    let region = sharp(100.0, 100.0, 300.0, 300.0)?;
    let damage = rect(90.0, 90.0, 110.0, 110.0)?;
    let plan = plan_of(extent, Some(damage), |leaf| {
        leaf.run_program(
            region,
            ProgramCall::<ReadsItsOwnPixels>::new(
                (),
                [],
                ReadsDestination {
                    reach: NonNegativeScalar::ZERO,
                    blur: None,
                },
            ),
        );
    })?;
    assert_eq!(plan.scissor(), Some(damage));
    Ok(())
}

#[test]
fn a_damage_beyond_the_reach_of_every_blur_stays_as_requested() -> Result<(), PlanTestFailure> {
    let extent = PixelExtent::new(400, 400)?;
    let region = sharp(200.0, 200.0, 300.0, 300.0)?;
    let damage = rect(10.0, 10.0, 20.0, 20.0)?;
    let plan = plan_with_backdrops(extent, damage, &[region], 3.0)?;
    assert_eq!(plan.scissor(), Some(damage));
    assert_eq!(root_scissor(&plan)?, damage);
    assert_eq!(backdrops(&plan), []);
    Ok(())
}

#[test]
fn a_plan_records_each_drawn_retained_leaf_with_its_ops_and_placement()
-> Result<(), PlanTestFailure> {
    let extent = PixelExtent::new(100, 100)?;
    let mut session = FrameSession::default();
    let leaf = RetainedLeaf::record(|leaf| {
        if let (Ok(first), Ok(second)) = (sharp(0.0, 0.0, 10.0, 10.0), sharp(20.0, 0.0, 30.0, 10.0))
        {
            leaf.fill_rounded_rect(first, red());
            leaf.fill_rounded_rect(second, red());
        }
    })?;
    let placement = AffineTransform::translation(40.0, 30.0)?;
    let mut draft = session.begin(extent);
    draft.draw(|frame| {
        if let Ok(before) = sharp(0.0, 0.0, 5.0, 5.0) {
            frame.fill_rounded_rect(before, red());
        }
        frame.transformed(placement, |placed| placed.place_retained(&leaf));
    });
    let plan = FramePlanner::default().plan(draft.finish_borrowed())?;
    let [planned] = plan.leaves() else {
        return Err(PlanTestFailure::UnexpectedPasses);
    };
    assert_eq!(planned.id(), leaf.id());
    assert_eq!(planned.ops(), 1..3);
    assert_eq!(planned.placement().offset(), [40, 30]);
    assert_eq!(planned.placement().clip(), None);
    Ok(())
}

#[test]
fn two_leaves_recorded_from_the_same_commands_have_different_ids() -> Result<(), PlanTestFailure> {
    let square = sharp(0.0, 0.0, 10.0, 10.0)?;
    let record = || RetainedLeaf::record(|leaf| leaf.fill_rounded_rect(square, red()));
    let (first, second) = (record()?, record()?);
    assert_ne!(first.id(), second.id());
    assert_eq!(first.clone().id(), first.id());
    Ok(())
}

#[test]
fn a_frame_clears_its_damage_to_its_clear_color_before_it_redraws_it() -> Result<(), PlanTestFailure>
{
    let extent = PixelExtent::new(32, 32)?;
    let damage = rect(4.0, 4.0, 20.0, 12.0)?;
    let background = WorkingColor::from_srgb_u8(30, 90, 200, 255);
    let card = sharp(0.0, 0.0, 32.0, 32.0)?;
    let mut session = FrameSession::default();
    let mut draft = session.begin(extent);
    draft.clear(background);
    draft.set_damage(damage);
    draft.draw(|leaf| leaf.fill_rounded_rect(card, red()));
    let plan = FramePlanner::default().plan(draft.finish_borrowed())?;
    let [PassKind::Geometry(root)] = plan.passes() else {
        return Err(PlanTestFailure::UnexpectedPasses);
    };
    assert_eq!(
        (root.start(), root.scissor()),
        (Some(TargetStart::FrameClear(background)), damage)
    );
    Ok(())
}

#[test]
fn a_plan_refuses_a_target_of_another_extent() -> Result<(), DrawError> {
    let plan = ExecutionPlan::empty(PixelExtent::new(20, 10)?);
    let other = PixelExtent::new(10, 20)?;
    plan.check_target_extent(plan.extent())?;
    assert!(matches!(
        plan.check_target_extent(other),
        Err(DrawError::TargetExtentMismatch { target, .. }) if target == other
    ));
    Ok(())
}

#[test]
fn a_timed_scope_draws_in_passes_of_its_own_that_carry_every_label_around_them()
-> Result<(), DrawError> {
    let (frame, effect) = (TimingLabel::numbered(1), TimingLabel::numbered(2));
    let half = Group::with_opacity(UnitInterval::new(0.5)?);
    let (before, after) = (sharp(0.0, 0.0, 10.0, 10.0)?, sharp(60.0, 60.0, 70.0, 70.0)?);
    let overlapping = [
        sharp(20.0, 20.0, 40.0, 40.0)?,
        sharp(30.0, 30.0, 50.0, 50.0)?,
    ];
    let mut session = FrameSession::default();
    let mut draft = session.begin(PixelExtent::new(100, 100)?);
    draft.time_whole_frame(frame);
    draft.draw(|leaf| {
        leaf.fill_rounded_rect(before, red());
        leaf.timed(effect, |effect| {
            effect.grouped(half, |grouped| {
                for card in overlapping {
                    grouped.fill_rounded_rect(card, red());
                }
            });
        });
        leaf.fill_rounded_rect(after, red());
    });
    let plan = FramePlanner::default().plan(draft.finish_borrowed())?;
    let labels: Vec<_> = (plan.passes().iter())
        .map(|pass| (pass.deepest_target(), pass.timing_labels().to_vec()))
        .collect();
    let nested = WorkingTargetId::ROOT.nested();
    assert_eq!(
        labels,
        [
            (WorkingTargetId::ROOT, vec![frame]),
            (nested, vec![frame, effect]),
            (nested, vec![frame, effect]),
            (WorkingTargetId::ROOT, vec![frame]),
        ]
    );
    Ok(())
}

#[test]
fn a_timed_faded_group_keeps_every_draw_under_its_label() -> Result<(), DrawError> {
    let label = TimingLabel::numbered(3);
    let faded = Group::with_opacity(UnitInterval::new(0.5)?);
    let disjoint = [sharp(0.0, 0.0, 10.0, 10.0)?, sharp(20.0, 20.0, 30.0, 30.0)?];
    let overlapping = [sharp(0.0, 0.0, 20.0, 20.0)?, sharp(10.0, 10.0, 30.0, 30.0)?];
    for cards in [disjoint, overlapping] {
        let plan = plan_of(PixelExtent::new(40, 40)?, None, |leaf| {
            leaf.timed(label, |timed| {
                timed.grouped(faded.clone(), |grouped| {
                    for card in cards {
                        grouped.fill_rounded_rect(card, red());
                    }
                });
            });
        })?;
        let labelled_ops: usize = (plan.passes().iter())
            .filter(|pass| pass.timing_labels().contains(&label))
            .filter_map(|pass| match pass {
                PassKind::Geometry(geometry) => Some(plan.batches_of(geometry)),
                PassKind::BackdropBlur(_) | PassKind::CompositeTarget(_) => None,
            })
            .flatten()
            .map(|batch| plan.ops_of(batch).len())
            .sum();
        assert_eq!(plan.metrics().culled_count, 0);
        assert_eq!(labelled_ops, cards.len());
    }
    Ok(())
}

#[test]
fn a_timed_scope_drawn_first_on_a_target_leaves_the_start_of_that_target_outside_its_label()
-> Result<(), DrawError> {
    let label = TimingLabel::numbered(4);
    let half = Group::with_opacity(UnitInterval::new(0.5)?);
    let overlapping = [sharp(0.0, 0.0, 20.0, 20.0)?, sharp(10.0, 10.0, 30.0, 30.0)?];
    let plan = plan_of(PixelExtent::new(40, 40)?, None, |leaf| {
        leaf.timed(label, |timed| {
            timed.fill_rounded_rect(overlapping[0], red());
        });
        leaf.grouped(half, |grouped| {
            grouped.timed(label, |timed| {
                for card in overlapping {
                    timed.fill_rounded_rect(card, red());
                }
            });
        });
    })?;
    let starts: Vec<_> = (plan.passes().iter())
        .filter_map(|pass| match pass {
            PassKind::Geometry(geometry) => geometry
                .start()
                .map(|_| (geometry.target(), pass.timing_labels().to_vec())),
            PassKind::BackdropBlur(_) | PassKind::CompositeTarget(_) => None,
        })
        .collect();
    let nested = WorkingTargetId::ROOT.nested();
    assert_eq!(starts, [(WorkingTargetId::ROOT, vec![]), (nested, vec![])]);
    assert!(
        (plan.passes().iter())
            .any(|pass| pass.timing_labels() == [label] && pass.deepest_target() == nested),
        "{:?}",
        plan.passes()
    );
    Ok(())
}
