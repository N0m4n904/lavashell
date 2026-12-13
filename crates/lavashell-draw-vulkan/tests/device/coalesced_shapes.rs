// SPDX-License-Identifier: GPL-3.0-only
use super::glyphs::{Line, ink};
use super::pack_support::{NoExternals, NoPrograms, TestAtlasHost, mask_staging};
use super::parity::solid;
use super::{
    PARITY_SPACE, VulkanTestFailure, draw_planned, parity_with_reference, record, rect, rounded,
    with_test_device,
};
use lavashell_draw::{
    BlendMode, DrawError, ExecutionPlan, FramePlanner, FrameSession, FramesInFlight, GlyphAtlas,
    GlyphMaskKind, GradientExtend, GradientKind, GradientSpec, GradientStop, GradientStops,
    InterpolationSpace, LeafDraft, OutputHeadroom, Paint, PixelExtent, PositiveScalar, RoundedRect,
    RoundedShadow, ShadowInterior, UnitInterval, VectorPoint, WorkingColor,
};
use lavashell_draw_gpu::{
    DrawRun, FrameData, FrameShading, GeometryRun, InstanceSpace, PathTileCache, PieceRouting,
    RootInputs, RootStart, Shading, Step, SurfacePacking, WorkingSpace,
};
use lavashell_draw_shaders::{Brushing, DualSource, MenuGroup, Partition};
use lavashell_draw_vulkan::VulkanDrawError;
use lavashell_test_draw_gpu::StandInSampling;
use std::sync::Arc;

const SIDE: u32 = 128;

fn linear_ramp() -> Result<Paint, DrawError> {
    let stops = GradientStops::new(
        GradientStop::new(
            UnitInterval::ZERO,
            WorkingColor::from_srgb_u8(240, 96, 48, 255),
        ),
        vec![GradientStop::new(
            UnitInterval::ONE,
            WorkingColor::from_srgb_u8(48, 128, 240, 255),
        )],
    )?;
    Ok(Paint::gradient(Arc::new(GradientSpec::new(
        GradientKind::Linear {
            start: VectorPoint::new(12.0, 12.0)?,
            end: VectorPoint::new(112.0, 108.0)?,
        },
        stops,
        GradientExtend::Clamp,
        InterpolationSpace::Oklab,
    )?)))
}

fn close_runs_barrier(leaf: &mut LeafDraft) -> Result<(), DrawError> {
    let corner = RoundedRect::sharp(rect(
        f64::from(SIDE - 1),
        f64::from(SIDE - 1),
        f64::from(SIDE),
        f64::from(SIDE),
    )?);
    leaf.fill_rounded_rect(corner, solid(0, 0, 0, 0).with_blend(BlendMode::Multiply));
    Ok(())
}

fn record_mixed_card(
    leaf: &mut LeafDraft,
    split_with_barriers: bool,
) -> Result<(), VulkanTestFailure> {
    let sharp = RoundedRect::sharp(rect(8.0, 8.0, 116.0, 116.0)?);
    let card = rounded([14.0, 14.0, 110.0, 108.0], 14.0)?;
    let ramp_pill = rounded([22.0, 22.0, 102.0, 52.0], 10.0)?;
    let ramp_paint = linear_ramp()?;
    let solid_text = Line::quarter_pixel(GlyphMaskKind::Grayscale, 0..6, [24.25, 74.5]).run()?;
    let ramp_text = Line::quarter_pixel(GlyphMaskKind::Grayscale, 6..12, [24.5, 96.25]).run()?;

    leaf.fill_rounded_rect(sharp, solid(26, 32, 46, 255));
    if split_with_barriers {
        close_runs_barrier(leaf)?;
    }
    leaf.fill_rounded_rect(card, solid(48, 60, 84, 240));
    if split_with_barriers {
        close_runs_barrier(leaf)?;
    }
    leaf.fill_rounded_rect(ramp_pill, ramp_paint.clone());
    if split_with_barriers {
        close_runs_barrier(leaf)?;
    }
    leaf.draw_glyphs(solid_text, ink());
    if split_with_barriers {
        close_runs_barrier(leaf)?;
    }
    leaf.draw_glyphs(ramp_text, ramp_paint);
    Ok(())
}

fn pack_runs_specialized(
    plan: &ExecutionPlan,
) -> Result<Vec<DrawRun<StandInSampling>>, VulkanTestFailure> {
    let mut atlas = GlyphAtlas::new(&TestAtlasHost);
    let mut path_tiles = PathTileCache::default();
    let mut space = InstanceSpace::<StandInSampling, ()>::new(());
    let mut frame = FrameData::<StandInSampling>::new(mask_staging()?);
    let partition = Partition::specialized();
    space.start_frame();
    frame
        .pack_in_space(
            plan,
            FrameShading {
                dual_source: DualSource::Supported,
                programs: &NoPrograms,
                routing: PieceRouting {
                    partition: &partition,
                    workload: None,
                },
            },
            RootInputs {
                external: &NoExternals,
                start: RootStart::Planned,
                output_headroom: OutputHeadroom::Unbounded,
            },
            SurfacePacking {
                atlas: &mut atlas,
                path_tiles: &mut path_tiles,
                space: &mut space,
            },
            FramesInFlight::default(),
            WorkingSpace::LinearRec2020,
        )
        .map_err(VulkanDrawError::from)?;
    let mut draw_runs = Vec::new();
    for step in &frame.steps {
        if let Step::Geometry { runs, .. } = step {
            for run in runs {
                if let GeometryRun::Draw(draw) = run {
                    draw_runs.push(draw.clone());
                }
            }
        }
    }
    Ok(draw_runs)
}

#[test]
fn coalesced_solid_shape_card_keeps_ramp_and_glyph_separate_with_zero_pixel_diff()
-> Result<(), VulkanTestFailure> {
    let extent = PixelExtent::new(SIDE, SIDE)?;

    let mut coalesced_session = FrameSession::default();
    let mut coalesced_err = Ok(());
    let coalesced_scene = record(&mut coalesced_session, extent, |draft| {
        draft.draw(|leaf| coalesced_err = record_mixed_card(leaf, false));
    });
    coalesced_err?;
    let coalesced_plan = FramePlanner::default().plan(coalesced_scene)?;
    let coalesced_runs = pack_runs_specialized(&coalesced_plan)?;
    let coalesced_shadings: Vec<_> = coalesced_runs.iter().map(|run| run.shading).collect();
    assert_eq!(
        coalesced_shadings,
        [
            Shading::Built(Brushing::Shape, MenuGroup::Rects.group()),
            Shading::Built(Brushing::Shape, MenuGroup::AxisRounded.group()),
            Shading::Built(Brushing::Ramp, MenuGroup::Rects.group()),
            Shading::Built(Brushing::Ramp, MenuGroup::AxisRounded.group()),
            Shading::Built(Brushing::Glyph, MenuGroup::Rects.group()),
            Shading::Built(Brushing::GlyphRamp, MenuGroup::Rects.group()),
        ]
    );
    assert_eq!(coalesced_runs[0].mask, None);
    assert_eq!(coalesced_runs[0].image, None);
    assert!(coalesced_runs[0].instances.len() > 1);

    let mut separate_session = FrameSession::default();
    let mut separate_err = Ok(());
    let separate_scene = record(&mut separate_session, extent, |draft| {
        draft.draw(|leaf| separate_err = record_mixed_card(leaf, true));
    });
    separate_err?;
    let separate_plan = FramePlanner::default().plan(separate_scene)?;
    let separate_runs = pack_runs_specialized(&separate_plan)?;
    let non_barrier_shadings: Vec<_> = separate_runs
        .iter()
        .filter(|run| !run.route.reads_destination())
        .map(|run| run.shading)
        .collect();
    assert_eq!(
        non_barrier_shadings,
        [
            Shading::Built(Brushing::Shape, MenuGroup::Rects.group()),
            Shading::Built(Brushing::Shape, MenuGroup::Rects.group()),
            Shading::Built(Brushing::Shape, MenuGroup::AxisRounded.group()),
            Shading::Built(Brushing::Ramp, MenuGroup::Rects.group()),
            Shading::Built(Brushing::Ramp, MenuGroup::AxisRounded.group()),
            Shading::Built(Brushing::Glyph, MenuGroup::Rects.group()),
            Shading::Built(Brushing::GlyphRamp, MenuGroup::Rects.group()),
        ]
    );

    let (coalesced_drawn, separate_drawn) = with_test_device(|test_device| {
        let coalesced = draw_planned(test_device, coalesced_scene, PARITY_SPACE)?.1;
        let separate = draw_planned(test_device, separate_scene, PARITY_SPACE)?.1;
        Ok((coalesced, separate))
    })?;

    for y in 0..SIDE - 1 {
        for x in 0..SIDE - 1 {
            assert_eq!(
                coalesced_drawn.output.pixel_rgba8(x, y)?,
                separate_drawn.output.pixel_rgba8(x, y)?,
                "output pixel mismatch at ({x}, {y})"
            );
            assert_eq!(
                coalesced_drawn.working.pixel(x, y),
                separate_drawn.working.pixel(x, y),
                "working pixel mismatch at ({x}, {y})"
            );
        }
    }

    parity_with_reference(coalesced_scene)?.assert_within_bounds("coalesced mixed card");
    Ok(())
}

#[test]
fn cached_cut_shadow_stays_separate_from_coalesced_solid_card_and_matches_reference()
-> Result<(), VulkanTestFailure> {
    let extent = PixelExtent::new(SIDE, SIDE)?;
    let caster = rounded([28.0, 28.0, 100.0, 96.0], 14.0)?;
    let shadow = RoundedShadow {
        caster,
        sigma: PositiveScalar::new(16.0)?,
        color: WorkingColor::from_srgb_u8(0, 0, 0, 180),
        interior: ShadowInterior::Cut,
    };
    let badge = RoundedRect::sharp(rect(40.0, 44.0, 88.0, 62.0)?);

    let mut session = FrameSession::default();
    let scene = record(&mut session, extent, |draft| {
        draft.draw(|leaf| {
            leaf.rounded_shadow(shadow);
            leaf.fill_rounded_rect(caster, solid(230, 235, 245, 255));
            leaf.fill_rounded_rect(badge, solid(64, 120, 220, 255));
        });
    });
    let plan = FramePlanner::default().plan(scene)?;
    let runs = pack_runs_specialized(&plan)?;
    let shadings: Vec<_> = runs.iter().map(|run| run.shading).collect();
    assert_eq!(
        shadings,
        [
            Shading::Built(Brushing::Glyph, MenuGroup::Rects.group()),
            Shading::Built(Brushing::Glyph, MenuGroup::AxisRounded.group()),
            Shading::Built(Brushing::Shape, MenuGroup::Rects.group()),
            Shading::Built(Brushing::Shape, MenuGroup::AxisRounded.group()),
        ]
    );

    parity_with_reference(scene)?.assert_within_bounds("cut shadow and coalesced solid card");
    Ok(())
}
