// SPDX-License-Identifier: GPL-3.0-only
use super::*;
use lavashell_draw::AffineTransform;

fn plan_transformed_gradients(
    session: &mut FrameSession,
    extent: PixelExtent,
    draws: &[(RoundedRect, AffineTransform)],
    paint: &Paint,
) -> Result<ExecutionPlan, DrawError> {
    let mut draft = session.begin(extent);
    draft.clear(WorkingColor::from_srgb_u8(12, 16, 24, 255));
    draft.draw(|leaf| {
        for &(rect, transform) in draws {
            leaf.transformed(transform, |moved| {
                moved.fill_rounded_rect(rect, paint.clone());
            });
        }
    });
    FramePlanner::default().plan(draft.finish_borrowed())
}

fn prepare_srgb(
    frame: &mut FrameData<StandInSampling>,
    plan: &ExecutionPlan,
    atlas: &GlyphAtlas,
) -> Result<WorkingSpace, GpuDrawError> {
    frame.prepare_working_space(
        plan,
        OutputColorSpace::SrgbRgba8EncodedOnWrite,
        RootStart::Planned,
        atlas,
    )
}

#[test]
fn translated_gradient_frames_reuse_cached_ramp_and_respect_geometry_eligibility()
-> Result<(), GpuDrawError> {
    let extent = PixelExtent::new(64, 64)?;
    let spec = linear_gradient_spec(GradientExtend::Clamp, [10, 80, 160], [220, 140, 40])?;
    let paint = Paint::gradient(Arc::clone(&spec));
    let mut session = FrameSession::default();
    let card = RoundedRect::sharp(PixelRect::from_edges(0.0, 0.0, 64.0, 32.0)?);
    let extreme_rect = RoundedRect::sharp(PixelRect::from_edges(0.0, 0.0, 64e45, 64e45)?);
    let extreme_plan = plan_transformed_gradients(
        &mut session,
        extent,
        &[(extreme_rect, AffineTransform::scale(1e-45, 1e-45)?)],
        &paint,
    )?;
    let first_plan = plan_transformed_gradients(
        &mut session,
        extent,
        &[(card, AffineTransform::translation(0.0, 4.0)?)],
        &paint,
    )?;
    let scrolled_plan = plan_transformed_gradients(
        &mut session,
        extent,
        &[(card, AffineTransform::translation(12.0, 20.0)?)],
        &paint,
    )?;
    assert_eq!(extreme_plan.ops().len(), 1);
    assert_ne!(
        first_plan.ops()[0].paint_from_local(),
        scrolled_plan.ops()[0].paint_from_local()
    );

    let host = UnlimitedAtlasHost {
        side: 512,
        frames: FramesInFlight::default(),
    };
    let mut atlas = GlyphAtlas::new(&host);
    let mut cached = FrameData::<StandInSampling>::new(mask_staging()?);
    let mut fresh = FrameData::<StandInSampling>::new(mask_staging()?);

    atlas.start_frame(&host);
    assert_eq!(
        prepare_srgb(&mut cached, &extreme_plan, &atlas)?,
        WorkingSpace::LinearSrgb
    );
    assert!(cached.prepared_ramps.is_empty());
    assert_eq!(Arc::weak_count(&spec), 0);

    assert_eq!(
        prepare_srgb(&mut cached, &first_plan, &atlas)?,
        WorkingSpace::LinearSrgb
    );
    assert_eq!(cached.prepared_ramps.existing(), &[]);
    assert_eq!(cached.prepared_ramps.missing().len(), 1);
    assert_eq!(Arc::weak_count(&spec), 1);
    assert!(cached.try_place_prepared_ramps(&mut atlas));
    atlas.commit_frame();

    atlas.start_frame(&host);
    assert_eq!(
        prepare_srgb(&mut cached, &scrolled_plan, &atlas)?,
        WorkingSpace::LinearSrgb
    );
    assert_eq!(Arc::weak_count(&spec), 1);
    assert_eq!(
        prepare_srgb(&mut fresh, &scrolled_plan, &atlas)?,
        WorkingSpace::LinearSrgb
    );
    assert_eq!(cached.prepared_ramps.missing(), &[]);
    assert_eq!(cached.prepared_ramps.existing().len(), 1);
    assert_eq!(
        cached.prepared_ramps.existing(),
        fresh.prepared_ramps.existing()
    );

    atlas.start_frame(&host);
    assert_eq!(
        prepare_srgb(&mut cached, &extreme_plan, &atlas)?,
        WorkingSpace::LinearSrgb
    );
    assert_eq!(
        prepare_srgb(&mut fresh, &extreme_plan, &atlas)?,
        WorkingSpace::LinearSrgb
    );
    assert!(cached.prepared_ramps.is_empty());
    assert!(fresh.prepared_ramps.is_empty());
    Ok(())
}

#[test]
fn same_frame_mixed_eligibility_prepares_ramp_in_either_order() -> Result<(), GpuDrawError> {
    let extent = PixelExtent::new(64, 64)?;
    let card = RoundedRect::sharp(PixelRect::from_edges(0.0, 0.0, 64.0, 32.0)?);
    let extreme_rect = RoundedRect::sharp(PixelRect::from_edges(0.0, 0.0, 64e45, 64e45)?);
    let eligible = (card, AffineTransform::translation(8.0, 12.0)?);
    let ineligible = (extreme_rect, AffineTransform::scale(1e-45, 1e-45)?);
    let host = UnlimitedAtlasHost {
        side: 512,
        frames: FramesInFlight::default(),
    };

    for draws in [[ineligible, eligible], [eligible, ineligible]] {
        let spec = linear_gradient_spec(GradientExtend::Clamp, [10, 80, 160], [220, 140, 40])?;
        let paint = Paint::gradient(Arc::clone(&spec));
        let mut session = FrameSession::default();
        let plan = plan_transformed_gradients(&mut session, extent, &draws, &paint)?;
        assert_eq!(plan.ops().len(), 2);

        let mut atlas = GlyphAtlas::new(&host);
        let mut cached = FrameData::<StandInSampling>::new(mask_staging()?);
        let mut fresh = FrameData::<StandInSampling>::new(mask_staging()?);

        atlas.start_frame(&host);
        assert_eq!(
            prepare_srgb(&mut cached, &plan, &atlas)?,
            WorkingSpace::LinearSrgb
        );
        assert_eq!(cached.prepared_ramps.existing(), &[]);
        assert_eq!(cached.prepared_ramps.missing().len(), 1);
        assert_eq!(Arc::weak_count(&spec), 1);
        assert!(cached.try_place_prepared_ramps(&mut atlas));
        atlas.commit_frame();

        atlas.start_frame(&host);
        assert_eq!(
            prepare_srgb(&mut cached, &plan, &atlas)?,
            WorkingSpace::LinearSrgb
        );
        assert_eq!(Arc::weak_count(&spec), 1);
        assert_eq!(
            prepare_srgb(&mut fresh, &plan, &atlas)?,
            WorkingSpace::LinearSrgb
        );
        assert_eq!(cached.prepared_ramps.missing(), &[]);
        assert_eq!(cached.prepared_ramps.existing().len(), 1);
        assert_eq!(
            cached.prepared_ramps.existing(),
            fresh.prepared_ramps.existing()
        );
    }
    Ok(())
}
