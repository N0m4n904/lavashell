// SPDX-License-Identifier: GPL-3.0-only
use super::{LeafPackTestFailure, SIDE, card_leaf, resident_packed};
use crate::frame_inputs::RootInputs;
use crate::instance_space::LeafKey;
use crate::packing::test_support::{
    NoExternalImages, NoPrograms, SurfacePacker, UnlimitedAtlasHost,
};
use crate::packing::{FrameShading, PieceRouting, SurfacePacking};
use crate::steps::RootStart;
use lavashell_draw::{
    AffineTransform, CornerRadii, DrawError, FramePlanner, FrameSession, FramesInFlight,
    GlyphAtlasHost, GradientExtend, GradientKind, GradientSpec, GradientStop, GradientStops,
    InterpolationSpace, OutputColorSpace, OutputHeadroom, Paint, PixelExtent, PixelRect,
    RetainedLeaf, RoundedRect, UnitInterval, VectorPoint, WorkingColor,
};
use lavashell_draw_shaders::{DualSource, Partition};
use std::sync::Arc;

fn pack_with_partition(
    packer: &mut SurfacePacker,
    plan: &lavashell_draw::ExecutionPlan,
    partition: &Partition,
) -> Result<(), LeafPackTestFailure> {
    let host = UnlimitedAtlasHost {
        side: SIDE,
        frames: FramesInFlight::default(),
    };
    packer.atlas.start_frame(&host);
    packer.space.start_frame();
    let working_space = packer.frame.prepare_working_space(
        plan,
        OutputColorSpace::SrgbRgba8EncodedOnWrite,
        RootStart::Planned,
        &packer.atlas,
    )?;
    assert!(packer.frame.try_place_prepared_ramps(&mut packer.atlas));
    packer.frame.pack_in_space(
        plan,
        FrameShading {
            dual_source: DualSource::Supported,
            programs: &NoPrograms,
            routing: PieceRouting {
                partition,
                workload: None,
            },
        },
        RootInputs {
            external: &NoExternalImages,
            start: RootStart::Planned,
            output_headroom: OutputHeadroom::Unbounded,
        },
        SurfacePacking {
            atlas: &mut packer.atlas,
            space: &mut packer.space,
            path_tiles: &mut packer.path_tiles,
        },
        host.frames_in_flight(),
        working_space,
    )?;
    packer.atlas.commit_frame();
    packer.space.commit_frame();
    Ok(())
}

fn linear_gradient() -> Result<Paint, DrawError> {
    let stops = GradientStops::new(
        GradientStop::new(
            UnitInterval::ZERO,
            WorkingColor::from_srgb_u8(230, 80, 60, 255),
        ),
        vec![GradientStop::new(
            UnitInterval::ONE,
            WorkingColor::from_srgb_u8(60, 140, 230, 255),
        )],
    )?;
    Ok(Paint::gradient(Arc::new(GradientSpec::new(
        GradientKind::Linear {
            start: VectorPoint::new(0.0, 0.0)?,
            end: VectorPoint::new(48.0, 0.0)?,
        },
        stops,
        GradientExtend::Clamp,
        InterpolationSpace::Oklab,
    )?)))
}

#[test]
fn cached_run_metadata_matches_fresh_packing_across_partition_changes()
-> Result<(), LeafPackTestFailure> {
    let gradient = linear_gradient()?;
    let rounded = RoundedRect::new(
        PixelRect::from_origin_size(0.0, 0.0, 48.0, 24.0)?,
        CornerRadii::uniform(6.0)?,
    );
    let sharp = RoundedRect::sharp(PixelRect::from_origin_size(4.0, 4.0, 40.0, 16.0)?);
    let solid = Paint::solid(WorkingColor::from_srgb_u8(48, 180, 140, 255));
    let leaf = RetainedLeaf::record(|draft| {
        draft.fill_rounded_rect(rounded, solid);
        draft.fill_rounded_rect(sharp, gradient);
    })?;

    let extent = PixelExtent::new(SIDE, SIDE)?;
    let mut session = FrameSession::default();
    let mut cached_planner = FramePlanner::default();
    let mut cached_packer = SurfacePacker::new(SIDE)?;

    for (shift_y, partition) in [
        (8.0, Partition::full()),
        (24.0, Partition::specialized()),
        (40.0, Partition::full()),
    ] {
        let shift = AffineTransform::translation(8.0, shift_y)?;
        let mut draft = session.begin(extent);
        draft.draw(|frame| {
            frame.transformed(shift, |moved| moved.place_retained(&leaf));
        });
        let scene = draft.finish_borrowed();
        let cached_plan = cached_planner.plan(scene)?;
        pack_with_partition(&mut cached_packer, &cached_plan, &partition)?;

        let mut fresh_packer = SurfacePacker::new(SIDE)?;
        let fresh_plan = FramePlanner::default().plan(scene)?;
        pack_with_partition(&mut fresh_packer, &fresh_plan, &partition)?;

        assert_eq!(cached_packer.frame.steps, fresh_packer.frame.steps);
        assert_eq!(
            cached_packer.frame.instance_order,
            fresh_packer.frame.instance_order
        );
    }
    Ok(())
}

#[test]
fn instance_space_keeps_blocks_across_one_frame_cull_and_evicts_after_two_missed_frames()
-> Result<(), LeafPackTestFailure> {
    let first = card_leaf()?;
    let second = card_leaf()?;
    let first_key = LeafKey {
        resident_id: first.resident_id().clone(),
        occurrence: 0,
    };
    let extent = PixelExtent::new(SIDE, SIDE)?;
    let below = AffineTransform::translation(0.0, 32.0)?;
    let mut session = FrameSession::default();
    let mut planner = FramePlanner::default();
    let mut packer = SurfacePacker::new(SIDE)?;

    let mut pack_scene =
        |packer: &mut SurfacePacker, include_first: bool| -> Result<(), LeafPackTestFailure> {
            let mut draft = session.begin(extent);
            draft.draw(|frame| {
                if include_first {
                    frame.place_retained(&first);
                }
                frame.transformed(below, |moved| moved.place_retained(&second));
            });
            let plan = planner.plan(draft.finish_borrowed())?;
            packer.pack_plan(&plan, &NoExternalImages, OutputHeadroom::Unbounded, true)?;
            Ok(())
        };

    pack_scene(&mut packer, true)?;
    let initial_packed = resident_packed(&packer, &first)?;
    let initial_blocks = packer
        .space
        .leaf(&first_key)
        .ok_or(LeafPackTestFailure::MissingResidentLeaf)?
        .blocks
        .clone();

    pack_scene(&mut packer, false)?;
    assert!(packer.space.leaf(&first_key).is_some());

    pack_scene(&mut packer, true)?;
    assert!(Arc::ptr_eq(
        &initial_packed,
        &resident_packed(&packer, &first)?
    ));
    assert_eq!(
        packer
            .space
            .leaf(&first_key)
            .ok_or(LeafPackTestFailure::MissingResidentLeaf)?
            .blocks,
        initial_blocks
    );
    assert_eq!(packer.frame.space_writes, Vec::new());

    pack_scene(&mut packer, false)?;
    assert!(packer.space.leaf(&first_key).is_some());

    pack_scene(&mut packer, false)?;
    assert!(packer.space.leaf(&first_key).is_none());
    Ok(())
}
