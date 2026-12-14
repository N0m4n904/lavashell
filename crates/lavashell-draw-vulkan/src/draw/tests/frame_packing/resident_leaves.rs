// SPDX-License-Identifier: GPL-3.0-only
use super::{AXIS_BAND_QUADS, AXIS_CARD_QUADS, INDEX_BYTES, PLACEMENT_BYTES};
use crate::frame_slots::FRAMES_IN_FLIGHT;
use crate::test_device::{DeviceTestFailure, create_render_target, open_test_device_and_queue};
use crate::{BackendStores, VulkanDrawBackend};
use ash::vk;
use lavashell_draw::{
    AffineTransform, CanvasBackend, ColorPrimaries, CornerRadii, DrawError, ExecutionPlan,
    ExternalAlpha, ExternalColor, ExternalImageId, FramePlanner, FrameSession, ImageBrush,
    ImageFilter, ImageSource, Paint, PixelExtent, PixelRect, ProgramLayer, RetainedLeaf,
    RoundedRect, SampledTransfer, WorkingColor,
};
use lavashell_test_vulkan::{ExternalEncoding, upload_external_image};
use lavashell_vulkan::PipelineCache;

const RESTING_AT: [f64; 2] = [24.0, 24.0];
const MOVING_FROM: [f64; 2] = [160.0, 24.0];
const PLACED_CARDS: usize = 2;
const INSTANCE_ORDER_BYTES: usize =
    PLACED_CARDS * (AXIS_CARD_QUADS + AXIS_BAND_QUADS) * INDEX_BYTES;

fn card(blue: u8) -> Result<RetainedLeaf, DrawError> {
    let card = RoundedRect::new(
        PixelRect::from_origin_size(0.0, 0.0, 112.0, 120.0)?,
        CornerRadii::uniform(12.0)?,
    );
    let inner = RoundedRect::new(
        PixelRect::from_origin_size(2.0, 2.0, 108.0, 116.0)?,
        CornerRadii::uniform(10.0)?,
    );
    RetainedLeaf::record(|leaf| {
        leaf.fill_rounded_rect(
            card,
            Paint::solid(WorkingColor::from_srgb_u8(42, 48, blue, 255)),
        );
        leaf.fill_band(
            card,
            inner,
            Paint::solid(WorkingColor::from_srgb_u8(120, 140, 180, 120)),
        );
    })
}

#[test]
fn resident_leaves_upload_only_their_instance_order_and_a_leaf_moved_by_whole_pixels_its_placement_record()
-> Result<(), DeviceTestFailure> {
    let extent = PixelExtent::new(320, 200)?;
    let mut session = FrameSession::default();
    let mut planner = FramePlanner::default();
    let mut plan = ExecutionPlan::empty(extent);
    let (device, mut queue) = open_test_device_and_queue()?;
    let cache = PipelineCache::new(&device, None)?;
    let mut backend =
        VulkanDrawBackend::with_stores(&cache, &ProgramLayer::default(), BackendStores::default())?;
    let mut target = create_render_target(
        &device,
        &mut queue,
        vk::Extent2D {
            width: extent.width(),
            height: extent.height(),
        },
    )?;
    let (resting, moving) = (card(62)?, card(140)?);
    let mut frame = |moved_by: u32| -> Result<usize, DeviceTestFailure> {
        let [x, y] = MOVING_FROM;
        let placements = (
            AffineTransform::translation(RESTING_AT[0], RESTING_AT[1])?,
            AffineTransform::translation(x + f64::from(moved_by), y)?,
        );
        let mut draft = session.begin(extent);
        draft.clear(WorkingColor::from_srgb_u8(18, 20, 28, 255));
        draft.draw(|frame| {
            frame.transformed(placements.0, |placed| placed.place_retained(&resting));
            frame.transformed(placements.1, |placed| placed.place_retained(&moving));
        });
        planner.plan_into(draft.finish_borrowed(), &mut plan)?;
        let completed = backend.execute_plan(&mut target.on(&mut queue), &plan)?;
        Ok(completed.metrics.uploaded_bytes)
    };
    let first_resident_frame = FRAMES_IN_FLIGHT + 1;
    for _ in 0..first_resident_frame {
        assert!(frame(0)? >= INSTANCE_ORDER_BYTES);
    }
    for _ in 0..=FRAMES_IN_FLIGHT {
        assert_eq!(frame(0)?, INSTANCE_ORDER_BYTES);
    }
    for moved_by in 1..=u32::try_from(FRAMES_IN_FLIGHT + 1)? {
        assert_eq!(frame(moved_by)?, INSTANCE_ORDER_BYTES + PLACEMENT_BYTES);
    }
    Ok(())
}

#[test]
fn a_frame_that_fails_before_its_submission_leaves_the_resident_leaves_as_the_last_submitted_frame_wrote_them()
-> Result<(), DeviceTestFailure> {
    let extent = PixelExtent::new(320, 200)?;
    let mut session = FrameSession::default();
    let mut planner = FramePlanner::default();
    let mut plan = ExecutionPlan::empty(extent);
    let (device, mut queue) = open_test_device_and_queue()?;
    let cache = PipelineCache::new(&device, None)?;
    let mut backend =
        VulkanDrawBackend::with_stores(&cache, &ProgramLayer::default(), BackendStores::default())?;
    let mut target = create_render_target(
        &device,
        &mut queue,
        vk::Extent2D {
            width: extent.width(),
            height: extent.height(),
        },
    )?;
    let (resting, moving) = (card(62)?, card(140)?);
    let unbound = ExternalImageId::unique();
    let crop = PixelExtent::new(4, 4)?;
    let unbound_image = ImageBrush {
        image: ImageSource::External {
            image: unbound.clone(),
            crop: crop.pixel_range(),
            color: ExternalColor {
                primaries: ColorPrimaries::Srgb,
                transfer: SampledTransfer::Srgb,
                alpha: ExternalAlpha::Premultiplied,
            },
            filter: ImageFilter::Linear,
        },
        source: PixelRect::from_extent(crop),
        destination: PixelRect::from_extent(crop),
    };
    let mut frame = |moved_by: f64, unbound: Option<&ImageBrush>| -> Result<usize, DrawError> {
        let placements = (
            AffineTransform::translation(RESTING_AT[0], RESTING_AT[1])?,
            AffineTransform::translation(MOVING_FROM[0] + moved_by, MOVING_FROM[1])?,
        );
        let mut draft = session.begin(extent);
        draft.clear(WorkingColor::from_srgb_u8(18, 20, 28, 255));
        draft.draw(|frame| {
            frame.transformed(placements.0, |placed| placed.place_retained(&resting));
            frame.transformed(placements.1, |placed| placed.place_retained(&moving));
            if let Some(brush) = unbound {
                frame.draw_image(brush.clone());
            }
        });
        planner.plan_into(draft.finish_borrowed(), &mut plan)?;
        let completed = backend.execute_plan(&mut target.on(&mut queue), &plan)?;
        Ok(completed.metrics.uploaded_bytes)
    };
    for _ in 0..=FRAMES_IN_FLIGHT {
        assert!(frame(0.0, None)? >= INSTANCE_ORDER_BYTES);
    }
    assert!(matches!(
        frame(1.0, Some(&unbound_image)),
        Err(DrawError::UnboundExternalImage(refused)) if refused == unbound
    ));
    assert_eq!(frame(0.0, None)?, INSTANCE_ORDER_BYTES);
    Ok(())
}

#[test]
fn a_resident_leaf_is_packed_again_when_the_external_image_it_draws_is_bound_at_another_size()
-> Result<(), DeviceTestFailure> {
    let extent = PixelExtent::new(64, 64)?;
    let mut session = FrameSession::default();
    let mut planner = FramePlanner::default();
    let mut plan = ExecutionPlan::empty(extent);
    let (device, mut queue) = open_test_device_and_queue()?;
    let cache = PipelineCache::new(&device, None)?;
    let mut backend =
        VulkanDrawBackend::with_stores(&cache, &ProgramLayer::default(), BackendStores::default())?;
    let mut target = create_render_target(
        &device,
        &mut queue,
        vk::Extent2D {
            width: extent.width(),
            height: extent.height(),
        },
    )?;
    let image = ExternalImageId::unique();
    let crop = PixelExtent::new(4, 4)?;
    let leaf = RetainedLeaf::record(|leaf| {
        leaf.draw_image(ImageBrush {
            image: ImageSource::External {
                image: image.clone(),
                crop: crop.pixel_range(),
                color: ExternalColor {
                    primaries: ColorPrimaries::Srgb,
                    transfer: SampledTransfer::Srgb,
                    alpha: ExternalAlpha::Premultiplied,
                },
                filter: ImageFilter::Linear,
            },
            source: PixelRect::from_extent(crop),
            destination: PixelRect::from_extent(extent),
        });
    })?;
    let mut frame = |side: u32| -> Result<usize, DeviceTestFailure> {
        let texels = vec![[200, 90, 40, 255]; usize::try_from(side * side)?];
        let bound = upload_external_image(
            &device,
            ExternalEncoding::Rgba8,
            vk::Extent2D {
                width: side,
                height: side,
            },
            &[texels.concat().as_slice()],
        )?;
        target.bind_external(image.clone(), bound);
        let mut draft = session.begin(extent);
        draft.draw(|frame| frame.place_retained(&leaf));
        planner.plan_into(draft.finish_borrowed(), &mut plan)?;
        let completed = backend.execute_plan(&mut target.on(&mut queue), &plan)?;
        Ok(completed.metrics.uploaded_bytes)
    };
    let first_resident_frame = FRAMES_IN_FLIGHT + 1;
    let written_before_residency = (0..first_resident_frame)
        .map(|_| frame(4))
        .collect::<Result<Vec<_>, _>>()?;
    let resident = frame(4)?;
    assert!(
        (written_before_residency.iter()).all(|&written| written >= resident),
        "{written_before_residency:?} {resident}"
    );
    assert!(frame(8)? > resident);
    Ok(())
}
