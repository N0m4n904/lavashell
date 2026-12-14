// SPDX-License-Identifier: GPL-3.0-only
use super::device_target::{
    HeldTarget, TARGET_USAGE, TargetReader, WORKING_OUTPUT, target_request, working_of,
};
use super::{
    TestBackend, TestDevice, VulkanTestFailure, WORKING_STEP_PER_WRITE, max_scaled_working_error,
    rect, rounded, with_test_device,
};
use ash::vk;
use lavashell_draw::{
    BackdropBlur, BlurEdgeMode, CanvasBackend, ExecutionPlan, FramePlanner, FrameSession,
    OutputColorSpace, Paint, PixelExtent, PixelRect, PositiveScalar, WorkingColor, WorkingImage,
};
use lavashell_test_draw_reference::{HostTarget, ReferenceBackend, ReferencePrecision};
use lavashell_test_vulkan_readback::{
    ImageContents, ReadableImageRequest, ReadableTarget, TargetRest,
};
use lavashell_vulkan::{Device, DeviceQueue, ImageState, QueueFamily};
use std::sync::Arc;

pub(super) fn draw_into_held_target<Drawn>(
    extent: PixelExtent,
    held: [f32; 4],
    draw: impl FnOnce(
        &mut TestBackend,
        &mut DeviceQueue,
        &mut HeldTarget,
    ) -> Result<Drawn, VulkanTestFailure>,
) -> Result<Drawn, VulkanTestFailure> {
    with_test_device(
        |TestDevice {
             device,
             queue,
             backend,
             reader,
             ..
         }| {
            let mut target = HeldTarget::new(device, queue, reader, extent, WORKING_OUTPUT, held)?;
            let drawn = draw(backend, queue, &mut target);
            target.retire(backend);
            drawn
        },
    )
}

fn card_frame(
    session: &mut FrameSession,
    planner: &mut FramePlanner,
    extent: PixelExtent,
    edges: [f64; 4],
) -> Result<ExecutionPlan, VulkanTestFailure> {
    let card = rounded(edges, 2.0)?;
    let mut draft = session.begin(extent);
    draft.draw(|leaf| {
        leaf.fill_rounded_rect(
            card,
            Paint::solid(WorkingColor::from_srgb_u8(240, 40, 40, 128)),
        );
    });
    Ok(planner.plan(draft.finish_borrowed())?)
}

fn held_frame(
    session: &mut FrameSession,
    held: WorkingColor,
    extent: PixelExtent,
) -> Result<ExecutionPlan, VulkanTestFailure> {
    let mut draft = session.begin(extent);
    draft.clear(held);
    Ok(FramePlanner::default().plan(draft.finish_borrowed())?)
}

pub(super) fn reference_of(
    frames: &[&ExecutionPlan],
    extent: PixelExtent,
) -> Result<WorkingImage, VulkanTestFailure> {
    let programs = super::programs::reference_programs()?;
    let mut reference =
        ReferenceBackend::with_programs(ReferencePrecision::WorkingRgba16F, programs);
    let mut target = HostTarget::new(extent, OutputColorSpace::WorkingRgba16F);
    for frame in frames {
        let _drawn_frame = reference.execute_plan(&mut target, frame)?;
    }
    Ok(target.working().clone())
}

pub(super) fn assert_like_reference(drawn: &WorkingImage, expected: &WorkingImage, writes: u32) {
    let error = max_scaled_working_error(drawn, expected);
    assert!(
        error <= WORKING_STEP_PER_WRITE * f64::from(writes),
        "the drawn render target differs from the reference by {error}"
    );
}

#[test]
fn vulkan_draws_two_frames_into_one_render_target() -> Result<(), VulkanTestFailure> {
    let extent = PixelExtent::new(16, 16)?;
    let held = WorkingColor::from_srgb_u8(30, 90, 200, 255);
    let mut session = FrameSession::default();
    let mut planner = FramePlanner::default();
    let filled = held_frame(&mut session, held, extent)?;
    let first = card_frame(&mut session, &mut planner, extent, [2.0, 2.0, 9.5, 9.5])?;
    let second = card_frame(&mut session, &mut planner, extent, [6.0, 6.0, 14.5, 13.5])?;
    let presented = draw_into_held_target(extent, [0.0; 4], |backend, queue, held| {
        let _held_frame =
            held.draw(|target| backend.execute_plan(&mut target.on(queue), &filled))??;
        let _first_frame =
            held.draw(|target| backend.execute_plan(&mut target.on(queue), &first))??;
        let _second_frame =
            held.draw(|target| backend.execute_plan(&mut target.on(queue), &second))??;
        held.working(queue)
    })?;
    assert_like_reference(
        &presented,
        &reference_of(&[&filled, &first, &second], extent)?,
        3,
    );
    Ok(())
}

#[test]
fn vulkan_draws_into_a_render_target_that_rests_in_the_external_queue_family()
-> Result<(), VulkanTestFailure> {
    let extent = PixelExtent::new(16, 16)?;
    let held = WorkingColor::from_srgb_u8(30, 90, 200, 255);
    let mut session = FrameSession::default();
    let mut planner = FramePlanner::default();
    let filled = held_frame(&mut session, held, extent)?;
    let card = card_frame(&mut session, &mut planner, extent, [4.0, 4.0, 12.5, 11.5])?;
    let presented = with_test_device(
        |TestDevice {
             device,
             queue,
             backend,
             reader,
             ..
         }| {
            let request = target_request(extent, WORKING_OUTPUT.format, ImageContents::Discarded);
            let mut target = reader.with_reader(|reader| {
                reader.target(
                    device,
                    queue,
                    &request,
                    WORKING_OUTPUT.color_space,
                    TargetRest::Held,
                )
            })?;
            let _held_frame =
                target.draw(|frame| backend.execute_plan(&mut frame.on(queue), &filled))??;
            let _card_frame =
                target.draw(|frame| backend.execute_plan(&mut frame.on(queue), &card))??;
            let working = working_of(reader, queue, &target, extent);
            backend.retire(target.key());
            working
        },
    )?;
    assert_like_reference(&presented, &reference_of(&[&filled, &card], extent)?, 2);
    Ok(())
}

fn translucent_cards_and_a_far_backdrop(
    session: &mut FrameSession,
    extent: PixelExtent,
    damage: PixelRect,
) -> Result<ExecutionPlan, VulkanTestFailure> {
    let inside = rounded([14.0, 12.0, 26.0, 18.0], 2.0)?;
    let beside = rounded([30.0, 10.0, 40.0, 20.0], 0.0)?;
    let far = BackdropBlur {
        region: rounded([46.0, 46.0, 56.0, 56.0], 0.0)?,
        sigma: PositiveScalar::new(2.0)?,
        edge_mode: BlurEdgeMode::Clamp,
        tint: None,
    };
    let translucent = Paint::solid(WorkingColor::from_srgb_u8(240, 40, 40, 128));
    let mut draft = session.begin(extent);
    draft.set_damage(damage);
    draft.draw(|leaf| {
        leaf.fill_rounded_rect(inside, translucent.clone());
        leaf.fill_rounded_rect(beside, translucent);
        leaf.backdrop_blur(far);
    });
    Ok(FramePlanner::default().plan(draft.finish_borrowed())?)
}

#[test]
fn vulkan_keeps_the_pixels_of_a_render_target_outside_the_damage_and_repaints_the_pixels_inside()
-> Result<(), VulkanTestFailure> {
    let extent = PixelExtent::new(56, 56)?;
    let damage = rect(10.0, 8.0, 30.0, 24.0)?;
    let held = WorkingColor::from_srgb_u8(30, 90, 200, 255);
    let mut session = FrameSession::default();
    let filled = held_frame(&mut session, held, extent)?;
    let partial = translucent_cards_and_a_far_backdrop(&mut session, extent, damage)?;
    let premultiplied = held.to_premultiplied().to_f32_array()?;
    let drawn = draw_into_held_target(extent, premultiplied, |backend, queue, held| {
        let _partial_frame =
            held.draw(|target| backend.execute_plan(&mut target.on(queue), &partial))??;
        held.working(queue)
    })?;
    assert_like_reference(&drawn, &reference_of(&[&filled, &partial], extent)?, 2);
    let untouched = drawn.pixel(0, 0);
    for (x, y) in extent.pixels() {
        if !damage.overlaps(PixelRect::pixel(x, y)) {
            assert_eq!(drawn.pixel(x, y), untouched, "({x}, {y})");
        }
    }
    Ok(())
}

fn frosted_card_over_a_translucent_clear(
    extent: PixelExtent,
    damage: Option<PixelRect>,
) -> Result<ExecutionPlan, VulkanTestFailure> {
    let card = rounded([4.0, 4.0, 30.0, 30.0], 3.0)?;
    let frost = BackdropBlur {
        region: rounded([16.0, 16.0, 48.0, 48.0], 0.0)?,
        sigma: PositiveScalar::new(3.0)?,
        edge_mode: BlurEdgeMode::Clamp,
        tint: None,
    };
    let mut session = FrameSession::default();
    let mut draft = session.begin(extent);
    draft.clear(WorkingColor::from_srgb_u8(240, 240, 240, 100));
    if let Some(damage) = damage {
        draft.set_damage(damage);
    }
    draft.draw(|leaf| {
        leaf.fill_rounded_rect(
            card,
            Paint::solid(WorkingColor::from_srgb_u8(240, 40, 40, 128)),
        );
        leaf.backdrop_blur(frost);
    });
    Ok(FramePlanner::default().plan(draft.finish_borrowed())?)
}

const HOST_EXIT: ImageState =
    ImageState::new(vk::ImageLayout::TRANSFER_SRC_OPTIMAL, QueueFamily::Device);

fn hosted_render_target(
    device: &Arc<Device>,
    queue: &mut DeviceQueue,
    reader: &TargetReader,
    extent: PixelExtent,
    hosted: [f32; 4],
) -> Result<ReadableTarget, VulkanTestFailure> {
    let decodable = ReadableImageRequest {
        usage: TARGET_USAGE | vk::ImageUsageFlags::SAMPLED,
        ..target_request(
            extent,
            WORKING_OUTPUT.format,
            ImageContents::Cleared(hosted),
        )
    };
    let color_space = WORKING_OUTPUT.color_space;
    let mut target = reader.with_reader(|reader| {
        reader.target(
            device,
            queue,
            &decodable,
            color_space,
            TargetRest::Hosted(HOST_EXIT),
        )
    })?;
    assert!(target.draw(|frame| frame.starts_from_its_pixels())?);
    Ok(target)
}

fn damaged_pixels_of(image: &WorkingImage, damage: PixelRect) -> WorkingImage {
    let mut damaged = WorkingImage::transparent(image.extent());
    for (x, y) in image.extent().pixels() {
        if damage.overlaps(PixelRect::pixel(x, y)) {
            *damaged.pixel_mut(x, y) = image.pixel(x, y);
        }
    }
    damaged
}

#[test]
fn vulkan_redraws_a_damage_over_a_backdrop_on_the_clear_over_the_pixels_a_hosted_target_starts_from()
-> Result<(), VulkanTestFailure> {
    let extent = PixelExtent::new(56, 56)?;
    let damage = rect(30.0, 30.0, 34.0, 34.0)?;
    let hosted = WorkingColor::from_srgb_u8(30, 90, 200, 255)
        .to_premultiplied()
        .to_f32_array()?;
    let whole = frosted_card_over_a_translucent_clear(extent, None)?;
    let partial = frosted_card_over_a_translucent_clear(extent, Some(damage))?;
    assert_eq!(partial.metrics().offscreen_targets, 1);
    let (repainted, redrawn) = with_test_device(
        |TestDevice {
             device,
             queue,
             backend,
             reader,
             ..
         }| {
            let mut drawn_on_host_pixels = |plan: &ExecutionPlan| {
                let mut target = hosted_render_target(device, queue, reader, extent, hosted)?;
                let _drawn_frame =
                    target.draw(|frame| backend.execute_plan(&mut frame.on(queue), plan))??;
                let drawn = working_of(reader, queue, &target, extent);
                backend.retire(target.key());
                Ok::<_, VulkanTestFailure>(damaged_pixels_of(&drawn?, damage))
            };
            Ok((
                drawn_on_host_pixels(&whole)?,
                drawn_on_host_pixels(&partial)?,
            ))
        },
    )?;
    assert_ne!(
        repainted.pixel(32, 32),
        WorkingColor::from_srgb_u8(240, 240, 240, 100).to_premultiplied()
    );
    assert_like_reference(&redrawn, &repainted, 2);
    Ok(())
}

fn translucent_card_over_an_opaque_clear(
    extent: PixelExtent,
) -> Result<ExecutionPlan, VulkanTestFailure> {
    let card = rounded([3.0, 5.0, 50.5, 41.5], 4.0)?;
    let mut session = FrameSession::default();
    let mut draft = session.begin(extent);
    draft.clear(WorkingColor::from_srgb_u8(30, 90, 200, 255));
    draft.draw(|leaf| {
        leaf.fill_rounded_rect(
            card,
            Paint::solid(WorkingColor::from_srgb_u8(240, 40, 40, 128)),
        );
    });
    Ok(FramePlanner::default().plan(draft.finish_borrowed())?)
}

#[test]
fn vulkan_encodes_every_pixel_of_a_target_that_does_not_keep_its_pixels()
-> Result<(), VulkanTestFailure> {
    let extent = PixelExtent::new(56, 56)?;
    let poison = WorkingColor::from_srgb_u8(0, 255, 0, 255)
        .to_premultiplied()
        .to_f32_array()?;
    let whole = translucent_card_over_an_opaque_clear(extent)?;
    let output = with_test_device(
        |TestDevice {
             device,
             queue,
             backend,
             reader,
             ..
         }| {
            let mut target = hosted_render_target(device, queue, reader, extent, poison)?;
            assert!(!target.draw(|frame| frame.keeps_its_pixels())?);
            let _drawn_frame =
                target.draw(|frame| backend.execute_plan(&mut frame.on(queue), &whole))??;
            let output = working_of(reader, queue, &target, extent);
            backend.retire(target.key());
            output
        },
    )?;
    assert_like_reference(&output, &reference_of(&[&whole], extent)?, 1);
    Ok(())
}
