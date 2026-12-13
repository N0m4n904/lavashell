// SPDX-License-Identifier: GPL-3.0-only
use crate::WorkingSpace;
use crate::error::GpuDrawError;
use crate::packing::test_support::{
    NoExternalImages, SurfacePacker, pack_settled_specialized, pack_settled_specialized_in_space,
    pack_specialized,
};
use crate::steps::{GeometryRun, Shading, Step};
use lavashell_draw::{
    AffineTransform, AtlasFormat, CornerRadii, DrawError, FillRule, FramePlanner, FrameSession,
    GradientExtend, GradientKind, GradientSpec, GradientStop, GradientStops, InterpolationSpace,
    OutputColorSpace, Paint, PathCommand, PathContour, PathData, PixelExtent, PixelRect,
    PositiveScalar, RetainedLeaf, RoundedRect, Stroke, StrokeCap, StrokeJoin, UnitInterval,
    VectorPoint, WorkingColor,
};
use lavashell_draw_shaders::records::InstanceRecord;
use lavashell_draw_shaders::shader_codes::{MaskSampling, ShaderCode, ShapeKind};
use lavashell_draw_shaders::{MenuGroup, Partition, ShaderGroup};
use std::sync::Arc;

fn icon_diamond(size: f64) -> Result<Arc<PathData>, DrawError> {
    let half = size / 2.0;
    Ok(Arc::new(PathData::from_contours(vec![PathContour::new(
        vec![
            PathCommand::MoveTo(VectorPoint::new(half, 1.25)?),
            PathCommand::LineTo(VectorPoint::new(size - 1.25, half)?),
            PathCommand::LineTo(VectorPoint::new(half, size - 1.25)?),
            PathCommand::LineTo(VectorPoint::new(1.25, half)?),
            PathCommand::Close,
        ],
    )])))
}

fn linear_gradient() -> Result<Paint, DrawError> {
    let stops = GradientStops::new(
        GradientStop::new(
            UnitInterval::ZERO,
            WorkingColor::from_srgb_u8(250, 90, 40, 255),
        ),
        vec![GradientStop::new(
            UnitInterval::ONE,
            WorkingColor::from_srgb_u8(40, 120, 240, 255),
        )],
    )?;
    Ok(Paint::gradient(Arc::new(GradientSpec::new(
        GradientKind::Linear {
            start: VectorPoint::new(0.0, 0.0)?,
            end: VectorPoint::new(24.0, 24.0)?,
        },
        stops,
        GradientExtend::Clamp,
        InterpolationSpace::Oklab,
    )?)))
}

#[test]
fn small_unclipped_paths_at_different_integer_offsets_share_one_r16f_mask_in_rects()
-> Result<(), GpuDrawError> {
    let icon = icon_diamond(24.0)?;
    let paint = Paint::solid(WorkingColor::from_srgb_u8(240, 240, 240, 255));
    let packed = pack_settled_specialized(256, |leaf| {
        leaf.transformed(AffineTransform::translation(10.0, 12.0)?, |at| {
            at.fill_path(Arc::clone(&icon), FillRule::NonZero, paint.clone());
        });
        leaf.transformed(AffineTransform::translation(90.0, 44.0)?, |at| {
            at.fill_path(Arc::clone(&icon), FillRule::NonZero, paint);
        });
        Ok(())
    })?;
    assert_eq!(packed.groups(), [MenuGroup::Rects.group()]);
    assert_eq!(packed.mask_upload_formats, [AtlasFormat::R16F]);
    assert_eq!(packed.runs[0].1.len(), 2);
    for instance in &packed.runs[0].1 {
        assert_eq!(instance.shape[0], ShapeKind::Glyph.code());
        assert_eq!(instance.shape[3], MaskSampling::SingleChannel.code());
    }
    Ok(())
}

#[test]
fn gradient_small_path_routes_to_rect_gradients_with_r16f_mask() -> Result<(), GpuDrawError> {
    let icon = icon_diamond(24.0)?;
    let paint = linear_gradient()?;
    let packed = pack_settled_specialized(128, |leaf| {
        leaf.fill_path(icon, FillRule::NonZero, paint);
        Ok(())
    })?;
    assert_eq!(packed.groups(), [MenuGroup::RectGradients.group()]);
    assert_eq!(packed.mask_upload_formats, [AtlasFormat::R16F]);
    Ok(())
}

#[test]
fn path_cut_by_a_curved_clip_falls_back_to_gpu_path_shader() -> Result<(), GpuDrawError> {
    let icon = icon_diamond(48.0)?;
    let clip = RoundedRect::new(
        PixelRect::from_edges(8.0, 8.0, 40.0, 40.0)?,
        CornerRadii::uniform(12.0)?,
    );
    let paint = Paint::solid(WorkingColor::from_srgb_u8(200, 100, 60, 255));
    let packed = pack_specialized(128, |leaf| {
        leaf.clipped(clip, |inside| {
            inside.fill_path(icon, FillRule::NonZero, paint);
        });
        Ok(())
    })?;
    assert_eq!(packed.groups(), [MenuGroup::Paths.group()]);
    assert_eq!(packed.mask_upload_formats, Vec::new());
    assert_eq!(packed.runs[0].1[0].shape[0], ShapeKind::Path.code());
    Ok(())
}

#[test]
fn oversized_path_falls_back_to_gpu_path_shader() -> Result<(), GpuDrawError> {
    let large = icon_diamond(300.0)?;
    let paint = Paint::solid(WorkingColor::from_srgb_u8(120, 200, 180, 255));
    let packed = pack_specialized(512, |leaf| {
        leaf.fill_path(large, FillRule::NonZero, paint);
        Ok(())
    })?;
    assert_eq!(packed.groups(), [MenuGroup::Paths.group()]);
    assert_eq!(packed.mask_upload_formats, Vec::new());
    assert_eq!(packed.runs[0].1[0].shape[0], ShapeKind::Path.code());
    Ok(())
}

fn frame_groups(packer: &SurfacePacker) -> Vec<ShaderGroup> {
    packer
        .frame
        .steps
        .iter()
        .flat_map(|step| match step {
            Step::Geometry { runs, .. } => runs.as_slice(),
            Step::Backdrop { .. } | Step::Composite { .. } => &[],
        })
        .filter_map(|run| {
            let GeometryRun::Draw(draw) = run else {
                return None;
            };
            match draw.shading {
                Shading::Built(.., group) => Some(group),
                Shading::Program(..) | Shading::External(..) => None,
            }
        })
        .collect()
}

fn pack_retained_frame(
    packer: &mut SurfacePacker,
    session: &mut FrameSession,
    retained: &RetainedLeaf,
    draw_leaf: bool,
    clip: Option<RoundedRect>,
) -> Result<(), GpuDrawError> {
    let extent = PixelExtent::new(128, 128)?;
    let headroom = OutputColorSpace::SrgbRgba8.headroom();
    let mut draft = session.begin(extent);
    draft.draw(|leaf| {
        if !draw_leaf {
            return;
        }
        match clip {
            Some(clip) => leaf.clipped(clip, |inside| inside.place_retained(retained)),
            None => leaf.place_retained(retained),
        }
    });
    let plan = FramePlanner::default().plan(draft.finish_borrowed())?;
    packer.pack_plan(&plan, &NoExternalImages, headroom, true)
}

#[test]
fn retained_leaf_with_cached_path_mask_repacks_when_placement_adds_curved_or_fractional_clip()
-> Result<(), GpuDrawError> {
    let icon = icon_diamond(24.0)?;
    let paint = Paint::solid(WorkingColor::from_srgb_u8(220, 120, 80, 255));
    let retained = RetainedLeaf::record(|leaf| {
        leaf.fill_path(icon, FillRule::NonZero, paint);
    })?;
    let mut packer = SurfacePacker::with_partition(128, Partition::specialized())?;
    let mut session = FrameSession::default();
    pack_retained_frame(&mut packer, &mut session, &retained, true, None)?;
    assert_eq!(frame_groups(&packer), [MenuGroup::Paths.group()]);
    assert_eq!(packer.frame.mask_uploads.len(), 0);
    pack_retained_frame(&mut packer, &mut session, &retained, true, None)?;
    assert_eq!(frame_groups(&packer), [MenuGroup::Rects.group()]);
    assert_eq!(packer.frame.mask_uploads.len(), 1);

    let fractional_clip = RoundedRect::sharp(PixelRect::from_edges(4.5, 4.0, 20.0, 20.0)?);
    pack_retained_frame(
        &mut packer,
        &mut session,
        &retained,
        true,
        Some(fractional_clip),
    )?;
    assert_eq!(frame_groups(&packer), [MenuGroup::Paths.group()]);

    pack_retained_frame(&mut packer, &mut session, &retained, true, None)?;
    assert_eq!(frame_groups(&packer), [MenuGroup::Paths.group()]);
    pack_retained_frame(&mut packer, &mut session, &retained, true, None)?;
    assert_eq!(frame_groups(&packer), [MenuGroup::Rects.group()]);

    let curved_clip = RoundedRect::new(
        PixelRect::from_edges(2.0, 2.0, 22.0, 22.0)?,
        CornerRadii::uniform(10.0)?,
    );
    pack_retained_frame(
        &mut packer,
        &mut session,
        &retained,
        true,
        Some(curved_clip),
    )?;
    assert_eq!(frame_groups(&packer), [MenuGroup::Paths.group()]);
    Ok(())
}

#[test]
fn retained_leaf_with_cached_path_mask_reuploads_after_mask_page_eviction()
-> Result<(), GpuDrawError> {
    let icon = icon_diamond(24.0)?;
    let paint = Paint::solid(WorkingColor::from_srgb_u8(100, 210, 160, 255));
    let retained = RetainedLeaf::record(|leaf| {
        leaf.fill_path(icon, FillRule::NonZero, paint);
    })?;
    let mut packer = SurfacePacker::with_partition(128, Partition::specialized())?;
    let mut session = FrameSession::default();
    pack_retained_frame(&mut packer, &mut session, &retained, true, None)?;
    assert_eq!(frame_groups(&packer), [MenuGroup::Paths.group()]);
    assert_eq!(packer.frame.mask_uploads.len(), 0);
    assert_eq!(packer.atlas.page_count(AtlasFormat::R16F), 0);

    pack_retained_frame(&mut packer, &mut session, &retained, true, None)?;
    assert_eq!(frame_groups(&packer), [MenuGroup::Rects.group()]);
    assert_eq!(packer.frame.mask_uploads.len(), 1);
    assert_eq!(packer.atlas.page_count(AtlasFormat::R16F), 1);

    pack_retained_frame(&mut packer, &mut session, &retained, true, None)?;
    assert_eq!(frame_groups(&packer), [MenuGroup::Rects.group()]);
    assert_eq!(packer.frame.mask_uploads.len(), 0);

    pack_retained_frame(&mut packer, &mut session, &retained, false, None)?;
    pack_retained_frame(&mut packer, &mut session, &retained, false, None)?;
    assert_eq!(packer.atlas.page_count(AtlasFormat::R16F), 0);

    pack_retained_frame(&mut packer, &mut session, &retained, true, None)?;
    assert_eq!(frame_groups(&packer), [MenuGroup::Paths.group()]);
    assert_eq!(packer.frame.mask_uploads.len(), 0);

    pack_retained_frame(&mut packer, &mut session, &retained, true, None)?;
    assert_eq!(frame_groups(&packer), [MenuGroup::Rects.group()]);
    assert_eq!(packer.frame.mask_uploads.len(), 1);
    assert_eq!(packer.atlas.page_count(AtlasFormat::R16F), 1);
    Ok(())
}

#[test]
fn rotating_filled_and_stroked_paths_hit_cached_affine_mask_with_zero_reuploads()
-> Result<(), GpuDrawError> {
    let icon = icon_diamond(24.0)?;
    let stroke = Stroke {
        width: PositiveScalar::new(2.0)?,
        join: StrokeJoin::Round,
        cap: StrokeCap::Round,
    };
    let fill_paint = Paint::solid(WorkingColor::from_srgb_u8(220, 140, 60, 255));
    let stroke_paint = Paint::solid(WorkingColor::from_srgb_u8(90, 210, 240, 255));
    let mut packer = SurfacePacker::with_partition(256, Partition::specialized())?;
    let mut session = FrameSession::default();
    let extent = PixelExtent::new(256, 256)?;
    let headroom = OutputColorSpace::SrgbRgba8.headroom();

    for (frame_index, angle) in [0.37, 1.2, 2.5, 3.1].into_iter().enumerate() {
        let filled_at = AffineTransform::translation(64.0, 64.0)?
            .concat(AffineTransform::rotation(angle)?)?
            .concat(AffineTransform::translation(-12.0, -12.0)?)?;
        let stroked_at = AffineTransform::translation(160.0, 64.0)?
            .concat(AffineTransform::rotation(angle)?)?
            .concat(AffineTransform::translation(-12.0, -12.0)?)?;
        let mut draft = session.begin(extent);
        draft.draw(|leaf| {
            leaf.transformed(filled_at, |inside| {
                inside.fill_path(Arc::clone(&icon), FillRule::NonZero, fill_paint.clone());
            });
            leaf.transformed(stroked_at, |inside| {
                inside.stroke_path(Arc::clone(&icon), stroke, stroke_paint.clone());
            });
        });
        let plan = FramePlanner::default().plan(draft.finish_borrowed())?;
        packer.pack_plan(&plan, &NoExternalImages, headroom, true)?;
        let expected_uploads = if frame_index == 1 { 2 } else { 0 };
        assert_eq!(packer.frame.mask_uploads.len(), expected_uploads);
        if frame_index == 0 {
            assert_eq!(frame_groups(&packer), [MenuGroup::Paths.group()]);
            continue;
        }
        assert_eq!(frame_groups(&packer), [MenuGroup::Rects.group()]);
        let words = packer.frame.range.words.as_slice();
        let instances = &packer.frame.range.instances;
        assert_eq!(instances.len(), 2);
        for InstanceRecord { shape, .. } in instances {
            assert_eq!(shape[0], ShapeKind::Glyph.code());
            assert_eq!(shape[3], MaskSampling::AffineBilinear.code());
            let record_at = usize::try_from(shape[1])
                .ok()
                .ok_or(DrawError::GeometryOverflow)?;
            assert!(record_at + 2 < words.len());
        }
    }
    Ok(())
}

#[test]
fn subpixel_scrolling_non_rotated_paths_reuse_cached_affine_mask_across_frames()
-> Result<(), GpuDrawError> {
    let icon = icon_diamond(24.0)?;
    let paint = Paint::solid(WorkingColor::from_srgb_u8(220, 140, 60, 255));
    let mut packer = SurfacePacker::with_partition(256, Partition::specialized())?;
    let mut session = FrameSession::default();
    let extent = PixelExtent::new(256, 256)?;
    let headroom = OutputColorSpace::SrgbRgba8.headroom();
    let scale = 2.0 * (16.0 / 24.0);

    for (frame_index, [dx, dy]) in [
        [10.13, 20.27],
        [10.47, 25.81],
        [11.02, 31.19],
        [11.55, 36.42],
    ]
    .into_iter()
    .enumerate()
    {
        let at =
            AffineTransform::translation(dx, dy)?.concat(AffineTransform::scale(scale, scale)?)?;
        let mut draft = session.begin(extent);
        draft.draw(|leaf| {
            leaf.transformed(at, |inside| {
                inside.fill_path(Arc::clone(&icon), FillRule::NonZero, paint.clone());
            });
        });
        let plan = FramePlanner::default().plan(draft.finish_borrowed())?;
        packer.pack_plan(&plan, &NoExternalImages, headroom, true)?;
        let expected_uploads = usize::from(frame_index == 1);
        assert_eq!(packer.frame.mask_uploads.len(), expected_uploads);
        if frame_index == 0 {
            assert_eq!(frame_groups(&packer), [MenuGroup::Paths.group()]);
            continue;
        }
        assert_eq!(frame_groups(&packer), [MenuGroup::Rects.group()]);
        let instances = &packer.frame.range.instances;
        assert_eq!(instances.len(), 1);
        assert_eq!(instances[0].shape[0], ShapeKind::Glyph.code());
        assert_eq!(instances[0].shape[3], MaskSampling::AffineBilinear.code());
    }
    Ok(())
}

#[test]
fn enclosed_rounded_local_and_placement_clips_allow_cached_path_masks() -> Result<(), GpuDrawError>
{
    let icon = icon_diamond(24.0)?;
    let paint = Paint::solid(WorkingColor::from_srgb_u8(230, 180, 90, 255));
    let card_clip = RoundedRect::new(
        PixelRect::from_edges(8.0, 8.0, 120.0, 120.0)?,
        CornerRadii::uniform(12.0)?,
    );
    let viewport_clip = RoundedRect::new(
        PixelRect::from_edges(4.0, 4.0, 124.0, 124.0)?,
        CornerRadii::uniform(12.0)?,
    );
    let local_place = AffineTransform::translation(40.0, 40.0)?;
    let retained = RetainedLeaf::record(|leaf| {
        leaf.transformed(local_place, |at| {
            at.fill_path(Arc::clone(&icon), FillRule::NonZero, paint.clone());
        });
    })?;

    let mut packer = SurfacePacker::with_partition(128, Partition::specialized())?;
    let mut session = FrameSession::default();
    let mut local_draft = session.begin(PixelExtent::new(128, 128)?);
    local_draft.draw(|leaf| {
        leaf.clipped(card_clip, |inside| {
            inside.transformed(local_place, |at| {
                at.fill_path(Arc::clone(&icon), FillRule::NonZero, paint);
            });
        });
    });
    let local_plan = FramePlanner::default().plan(local_draft.finish_borrowed())?;
    packer.pack_plan(
        &local_plan,
        &NoExternalImages,
        OutputColorSpace::SrgbRgba8.headroom(),
        true,
    )?;
    assert_eq!(frame_groups(&packer), [MenuGroup::Paths.group()]);
    assert_eq!(packer.frame.mask_uploads.len(), 0);
    packer.pack_plan(
        &local_plan,
        &NoExternalImages,
        OutputColorSpace::SrgbRgba8.headroom(),
        true,
    )?;
    assert_eq!(frame_groups(&packer), [MenuGroup::Rects.group()]);
    assert_eq!(packer.frame.mask_uploads.len(), 1);
    assert_eq!(packer.frame.range.instances.len(), 1);
    assert_eq!(
        packer.frame.range.instances[0].shape[0],
        ShapeKind::Glyph.code()
    );

    pack_retained_frame(
        &mut packer,
        &mut session,
        &retained,
        true,
        Some(viewport_clip),
    )?;
    assert_eq!(frame_groups(&packer), [MenuGroup::Rects.group()]);
    let drawn_instances: usize = packer
        .frame
        .steps
        .iter()
        .flat_map(Step::runs)
        .map(|run| run.instances.len())
        .sum();
    assert_eq!(drawn_instances, 1);
    Ok(())
}

#[test]
fn linear_srgb_packs_cached_path_masks_as_r8_and_separates_keys_from_linear_rec2020()
-> Result<(), GpuDrawError> {
    let icon = icon_diamond(24.0)?;
    let paint = Paint::solid(WorkingColor::from_srgb_u8(240, 240, 240, 255));
    let packed = pack_settled_specialized_in_space(128, WorkingSpace::LinearSrgb, |leaf| {
        leaf.transformed(AffineTransform::translation(10.0, 12.0)?, |at| {
            at.fill_path(Arc::clone(&icon), FillRule::NonZero, paint.clone());
        });
        leaf.transformed(AffineTransform::translation(64.0, 32.0)?, |at| {
            at.fill_path(Arc::clone(&icon), FillRule::NonZero, paint.clone());
        });
        Ok(())
    })?;
    assert_eq!(packed.groups(), [MenuGroup::Rects.group()]);
    assert_eq!(packed.mask_upload_formats, [AtlasFormat::R8]);

    let at = AffineTransform::translation(10.0, 12.0)?;
    let mut session = FrameSession::default();
    let mut draft = session.begin(PixelExtent::new(128, 128)?);
    draft.draw(|leaf| {
        leaf.transformed(at, |inside| {
            inside.fill_path(Arc::clone(&icon), FillRule::NonZero, paint);
        });
    });
    let plan = FramePlanner::default().plan(draft.finish_borrowed())?;
    let mut surface = SurfacePacker::with_partition(128, Partition::specialized())?;
    let headroom = OutputColorSpace::SrgbRgba8EncodedOnWrite.headroom();
    surface.pack_plan_in_space(
        &plan,
        &NoExternalImages,
        headroom,
        WorkingSpace::LinearSrgb,
        true,
    )?;
    assert_eq!(surface.frame.mask_uploads.len(), 0);
    surface.pack_plan_in_space(
        &plan,
        &NoExternalImages,
        headroom,
        WorkingSpace::LinearSrgb,
        true,
    )?;
    assert_eq!(surface.frame.mask_uploads.len(), 1);
    assert_eq!(surface.frame.mask_uploads[0].slot.format, AtlasFormat::R8);

    surface.pack_plan_in_space(
        &plan,
        &NoExternalImages,
        headroom,
        WorkingSpace::LinearRec2020,
        true,
    )?;
    assert_eq!(surface.frame.mask_uploads.len(), 0);
    surface.pack_plan_in_space(
        &plan,
        &NoExternalImages,
        headroom,
        WorkingSpace::LinearRec2020,
        true,
    )?;
    assert_eq!(surface.frame.mask_uploads.len(), 1);
    assert_eq!(surface.frame.mask_uploads[0].slot.format, AtlasFormat::R16F);
    Ok(())
}
