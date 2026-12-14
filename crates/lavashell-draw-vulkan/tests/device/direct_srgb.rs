// SPDX-License-Identifier: GPL-3.0-only
mod oklch_gradients;
mod r8_masks;

use super::device_target::{HeldTarget, TARGET_USAGE, TargetOutput, pixels_of, target_request};
use super::glyphs::Line;
use super::parity::solid;
use super::{VulkanTestFailure, record, rect, reference_frame, rounded, with_test_device};
use ash::vk;
use lavashell_draw::{
    BackdropBlur, BlendMode, BlurEdgeMode, CompletedFrame, DrawError, ExecutionPlan, FramePlanner,
    FrameSceneRef, FrameSession, GlyphMaskKind, GradientExtend, GradientKind, GradientSpec,
    GradientStop, GradientStops, HuePath, InterpolationSpace, LinearRec2020, OutputColorSpace,
    Paint, PixelExtent, PixelRect, PositiveScalar, RoundedRect, RoundedShadow, ShadowInterior,
    UnitInterval, VectorPoint, WorkingColor,
};
use lavashell_test_draw_reference::{PixelBuffer, ReferencePrecision};
use lavashell_test_vulkan_readback::{ImageContents, ReadableImageRequest, TargetRest};
use lavashell_vulkan::ColorFormat;
use std::sync::Arc;

pub(super) use r8_masks::{draw_on_sampled_target, draw_sampled_pass_counts};

pub(super) const DIRECT_SRGB_OUTPUT: TargetOutput = TargetOutput {
    format: ColorFormat::R8G8B8A8Srgb,
    color_space: vk::ColorSpaceKHR::SRGB_NONLINEAR,
};

const UNORM_OUTPUT: TargetOutput = TargetOutput {
    format: ColorFormat::R8G8B8A8Unorm,
    color_space: vk::ColorSpaceKHR::SRGB_NONLINEAR,
};

pub(super) const MAX_EIGHT_BIT_DIFF: u8 = 2;

fn point(x: f64, y: f64) -> Result<VectorPoint, DrawError> {
    Ok(VectorPoint::new(x, y)?)
}

fn stop(position: f64, [r, g, b, a]: [u8; 4]) -> Result<GradientStop, DrawError> {
    Ok(GradientStop::new(
        UnitInterval::new(position)?,
        WorkingColor::from_srgb_u8(r, g, b, a),
    ))
}

fn max_rgba8_diff(actual: &PixelBuffer, expected: &PixelBuffer) -> Result<u8, VulkanTestFailure> {
    let mut worst = 0_u8;
    for (x, y) in actual.extent().pixels() {
        let drawn = actual.pixel_rgba8(x, y)?;
        let reference = expected.pixel_rgba8(x, y)?;
        for (a, b) in drawn.into_iter().zip(reference) {
            worst = worst.max(a.abs_diff(b));
        }
    }
    Ok(worst)
}

pub(super) fn assert_parity(
    actual: &PixelBuffer,
    scene: FrameSceneRef<'_>,
    space: OutputColorSpace,
    max_diff: u8,
    label: &str,
) -> Result<(), VulkanTestFailure> {
    let reference = reference_frame(ReferencePrecision::ExactF64, scene, space)?;
    let diff = max_rgba8_diff(actual, &reference.output)?;
    assert!(diff <= max_diff, "{label} diff {diff} exceeds {max_diff}");
    Ok(())
}

fn draw_on_held_target(
    output: TargetOutput,
    plan: &ExecutionPlan,
) -> Result<(CompletedFrame, PixelBuffer), VulkanTestFailure> {
    with_test_device(|test_device| {
        let mut target = HeldTarget::new(
            &test_device.device,
            &mut test_device.queue,
            &test_device.reader,
            plan.extent(),
            output,
            [0.0; 4],
        )?;
        let completed = target.draw(|frame| {
            test_device
                .backend
                .execute_plan(&mut frame.on(&mut test_device.queue), plan)
        })??;
        let pixels = target.pixels(&mut test_device.queue)?;
        target.retire(&mut test_device.backend);
        Ok((completed, pixels))
    })
}

fn rich_sdr_scene(
    session: &mut FrameSession,
    with_backdrop: bool,
) -> Result<FrameSceneRef<'_>, VulkanTestFailure> {
    let extent = PixelExtent::new(160, 128)?;
    let linear_oklab = Arc::new(GradientSpec::new(
        GradientKind::Linear {
            start: point(0.0, 0.0)?,
            end: point(160.0, 128.0)?,
        },
        GradientStops::new(
            stop(0.0, [24, 32, 64, 255])?,
            vec![
                stop(0.5, [62, 48, 118, 255])?,
                stop(1.0, [18, 76, 112, 255])?,
            ],
        )?,
        GradientExtend::Clamp,
        InterpolationSpace::Oklab,
    )?);
    let radial_srgb = Arc::new(GradientSpec::new(
        GradientKind::Radial {
            center: point(46.0, 44.0)?,
            radius: PositiveScalar::new(42.0)?,
        },
        GradientStops::new(
            stop(0.0, [245, 110, 160, 210])?,
            vec![stop(1.0, [245, 110, 160, 0])?],
        )?,
        GradientExtend::Clamp,
        InterpolationSpace::Srgb,
    )?);
    let linear_oklch = Arc::new(GradientSpec::new(
        GradientKind::Linear {
            start: point(84.0, 16.0)?,
            end: point(148.0, 56.0)?,
        },
        GradientStops::new(
            stop(0.0, [235, 150, 60, 255])?,
            vec![stop(1.0, [60, 185, 225, 255])?],
        )?,
        GradientExtend::Clamp,
        InterpolationSpace::Oklch(HuePath::Shorter),
    )?);
    let background = RoundedRect::sharp(rect(0.0, 0.0, 160.0, 128.0)?);
    let orb = RoundedRect::sharp(rect(4.0, 2.0, 88.0, 86.0)?);
    let pill = rounded([84.0, 16.0, 148.0, 56.0], 10.0)?;
    let card = rounded([18.0, 58.0, 142.0, 114.0], 12.0)?;
    let shadow = RoundedShadow {
        caster: card,
        sigma: PositiveScalar::new(4.0)?,
        color: WorkingColor::from_srgb_u8(0, 0, 0, 140),
        interior: ShadowInterior::Cut,
    };
    let frost = BackdropBlur {
        region: card,
        sigma: PositiveScalar::new(4.0)?,
        edge_mode: BlurEdgeMode::Clamp,
        tint: Some(WorkingColor::from_srgb_u8(255, 255, 255, 42)),
    };
    let glyphs = Line::quarter_pixel(GlyphMaskKind::Grayscale, 0..4, [30.0, 92.0]).run()?;
    let mut draft = session.begin(extent);
    draft.clear(WorkingColor::TRANSPARENT);
    draft.draw(|leaf| {
        leaf.fill_rounded_rect(background, Paint::gradient(linear_oklab));
        leaf.fill_rounded_rect(orb, Paint::gradient(radial_srgb));
        leaf.fill_rounded_rect(pill, Paint::gradient(linear_oklch));
        leaf.rounded_shadow(shadow);
        if with_backdrop {
            leaf.backdrop_blur(frost);
        } else {
            leaf.fill_rounded_rect(card, solid(240, 244, 252, 220));
        }
        leaf.draw_glyphs(glyphs, solid(245, 248, 255, 255));
    });
    Ok(draft.finish_borrowed())
}

#[test]
fn direct_srgb_skips_encode_while_unorm_uses_rec2020_and_matches_reference()
-> Result<(), VulkanTestFailure> {
    let mut session = FrameSession::default();
    let plain = rich_sdr_scene(&mut session, false)?;
    let plain_plan = FramePlanner::default().plan(plain)?;

    let (srgb_passes, srgb_pixels) = draw_sampled_pass_counts(DIRECT_SRGB_OUTPUT, &plain_plan, 2)?;
    assert_eq!(srgb_passes, [2, 1]);
    assert_parity(
        &srgb_pixels,
        plain,
        OutputColorSpace::SrgbRgba8EncodedOnWrite,
        MAX_EIGHT_BIT_DIFF,
        "direct R8G8B8A8_SRGB",
    )?;

    let (unorm_completed, unorm_pixels) = draw_on_held_target(UNORM_OUTPUT, &plain_plan)?;
    assert_eq!(unorm_completed.metrics.pass_count, 3);
    assert_parity(
        &unorm_pixels,
        plain,
        OutputColorSpace::SrgbRgba8,
        MAX_EIGHT_BIT_DIFF,
        "rec2020 R8G8B8A8_UNORM",
    )?;

    let frosted = rich_sdr_scene(&mut session, true)?;
    let frosted_plan = FramePlanner::default().plan(frosted)?;
    let (srgb_frost_completed, srgb_frost_pixels) =
        draw_on_sampled_target(DIRECT_SRGB_OUTPUT, &frosted_plan)?;
    let (unsampled_frost_completed, unsampled_frost_pixels) =
        draw_on_held_target(DIRECT_SRGB_OUTPUT, &frosted_plan)?;
    let (unorm_frost_completed, unorm_frost_pixels) =
        draw_on_held_target(UNORM_OUTPUT, &frosted_plan)?;
    assert_eq!(
        unorm_frost_completed.metrics.pass_count,
        srgb_frost_completed.metrics.pass_count + 1
    );
    assert_eq!(
        unsampled_frost_completed.metrics.pass_count,
        unorm_frost_completed.metrics.pass_count
    );

    assert_parity(
        &srgb_frost_pixels,
        frosted,
        OutputColorSpace::SrgbRgba8EncodedOnWrite,
        MAX_EIGHT_BIT_DIFF,
        "direct frosted R8G8B8A8_SRGB",
    )?;
    assert_parity(
        &unsampled_frost_pixels,
        frosted,
        OutputColorSpace::SrgbRgba8EncodedOnWrite,
        MAX_EIGHT_BIT_DIFF,
        "unsampled fallback frosted R8G8B8A8_SRGB",
    )?;
    assert_parity(
        &unorm_frost_pixels,
        frosted,
        OutputColorSpace::SrgbRgba8,
        MAX_EIGHT_BIT_DIFF,
        "rec2020 frosted R8G8B8A8_UNORM",
    )?;
    Ok(())
}

#[test]
fn non_porter_duff_blends_and_wide_gamut_colors_fall_back_to_rec2020_with_parity()
-> Result<(), VulkanTestFailure> {
    let extent = PixelExtent::new(64, 64)?;
    let base = RoundedRect::sharp(rect(4.0, 4.0, 60.0, 60.0)?);
    let overlay = rounded([16.0, 16.0, 52.0, 52.0], 8.0)?;
    for (mode, expected_passes) in [(BlendMode::Multiply, 4), (BlendMode::Screen, 2)] {
        let mut session = FrameSession::default();
        let scene = record(&mut session, extent, |draft| {
            draft.draw(|leaf| {
                leaf.fill_rounded_rect(base, solid(220, 120, 70, 255));
                leaf.fill_rounded_rect(overlay, solid(80, 180, 230, 210).with_blend(mode));
            });
        });
        let plan = FramePlanner::default().plan(scene)?;
        let (completed, pixels) = draw_on_sampled_target(DIRECT_SRGB_OUTPUT, &plan)?;
        assert_eq!(completed.metrics.pass_count, expected_passes);
        assert_parity(
            &pixels,
            scene,
            OutputColorSpace::SrgbRgba8EncodedOnWrite,
            1,
            &format!("{mode:?} fallback"),
        )?;
    }

    let wide = WorkingColor::new(LinearRec2020::new(1.3, 0.25, 0.1)?, UnitInterval::ONE);
    let mut session = FrameSession::default();
    let wide_scene = record(&mut session, extent, |draft| {
        draft.draw(|leaf| {
            leaf.fill_rounded_rect(base, Paint::solid(wide));
            leaf.fill_rounded_rect(overlay, solid(40, 120, 220, 140));
        });
    });
    let wide_plan = FramePlanner::default().plan(wide_scene)?;
    let (completed, pixels) = draw_on_sampled_target(DIRECT_SRGB_OUTPUT, &wide_plan)?;
    assert_eq!(completed.metrics.pass_count, 2);
    assert_parity(
        &pixels,
        wide_scene,
        OutputColorSpace::SrgbRgba8EncodedOnWrite,
        1,
        "wide-gamut fallback",
    )?;
    Ok(())
}

#[test]
fn integer_rect_zero_ssbo_fast_path_matches_non_integer_rect_and_reference()
-> Result<(), VulkanTestFailure> {
    let extent = PixelExtent::new(80, 64)?;
    let integer_rect = RoundedRect::sharp(rect(8.0, 6.0, 40.0, 58.0)?);
    let fractional_rect = RoundedRect::sharp(rect(44.25, 6.5, 74.75, 57.25)?);
    let split_card = rounded([16.0, 14.0, 64.0, 50.0], 10.0)?;
    let outer_clip = rounded([16.0, 14.0, 64.0, 50.0], 3.0)?;
    let mut session = FrameSession::default();
    let scene = record(&mut session, extent, |draft| {
        draft.draw(|leaf| {
            leaf.fill_rounded_rect(integer_rect, solid(230, 90, 65, 255));
            leaf.fill_rounded_rect(fractional_rect, solid(65, 190, 140, 255));
            leaf.clipped(outer_clip, |inside| {
                inside.fill_rounded_rect(split_card, solid(90, 140, 245, 200));
            });
        });
    });
    let plan = FramePlanner::default().plan(scene)?;
    let (completed, pixels) = draw_on_sampled_target(DIRECT_SRGB_OUTPUT, &plan)?;
    assert_eq!(completed.metrics.pass_count, 1);
    assert_parity(
        &pixels,
        scene,
        OutputColorSpace::SrgbRgba8EncodedOnWrite,
        MAX_EIGHT_BIT_DIFF,
        "integer rect fast path",
    )?;
    Ok(())
}

fn promotion_second_scene(
    session: &mut FrameSession,
    extent: PixelExtent,
    damage: Option<PixelRect>,
) -> Result<FrameSceneRef<'_>, DrawError> {
    let background = RoundedRect::sharp(rect(0.0, 0.0, 64.0, 64.0)?);
    let accent = rounded([8.0, 8.0, 56.0, 56.0], 8.0)?;
    let stripe = rounded([10.0, 24.0, 20.0, 40.0], 2.0)?;
    let patch = rounded([20.0, 20.0, 44.0, 44.0], 4.0)?;
    let blur = BackdropBlur {
        region: patch,
        sigma: PositiveScalar::new(3.0)?,
        edge_mode: BlurEdgeMode::Clamp,
        tint: None,
    };
    Ok(record(session, extent, |draft| {
        if let Some(damage) = damage {
            draft.set_damage(damage);
        }
        draft.draw(|leaf| {
            leaf.fill_rounded_rect(background, solid(36, 72, 132, 255));
            leaf.fill_rounded_rect(accent, solid(210, 150, 90, 255));
            leaf.fill_rounded_rect(stripe, solid(0, 240, 240, 255));
            leaf.backdrop_blur(blur);
            leaf.fill_rounded_rect(
                patch,
                solid(90, 180, 220, 200).with_blend(BlendMode::Multiply),
            );
        });
    }))
}

struct PromotionPassCounts {
    first: usize,
    second: usize,
    third: usize,
}

fn verify_direct_srgb_promotion(
    usage: vk::ImageUsageFlags,
) -> Result<PromotionPassCounts, VulkanTestFailure> {
    let extent = PixelExtent::new(64, 64)?;
    let background = RoundedRect::sharp(rect(0.0, 0.0, 64.0, 64.0)?);
    let accent = rounded([8.0, 8.0, 56.0, 56.0], 8.0)?;
    let stripe = rounded([10.0, 24.0, 20.0, 40.0], 2.0)?;
    let round_trip_box = rounded([14.0, 14.0, 50.0, 50.0], 6.0)?;
    let damage = rect(16.0, 16.0, 48.0, 48.0)?;
    let request = ReadableImageRequest {
        usage,
        ..target_request(
            extent,
            DIRECT_SRGB_OUTPUT.format,
            ImageContents::Cleared([0.0; 4]),
        )
    };
    let (metrics, second_pixels, third_pixels) = with_test_device(|test_device| {
        let mut target = test_device.reader.with_reader(|reader| {
            reader.target(
                &test_device.device,
                &mut test_device.queue,
                &request,
                DIRECT_SRGB_OUTPUT.color_space,
                TargetRest::Kept(vk::ImageLayout::COLOR_ATTACHMENT_OPTIMAL),
            )
        })?;
        let mut planner = FramePlanner::default();
        let mut session = FrameSession::default();
        let first = record(&mut session, extent, |draft| {
            draft.draw(|leaf| {
                leaf.fill_rounded_rect(background, solid(36, 72, 132, 255));
                leaf.fill_rounded_rect(accent, solid(210, 150, 90, 255));
                leaf.fill_rounded_rect(stripe, solid(0, 240, 240, 255));
            });
        });
        let first_plan = planner.plan(first)?;
        let first_done = target.draw(|frame| {
            test_device
                .backend
                .execute_plan(&mut frame.on(&mut test_device.queue), &first_plan)
        })??;

        let second = promotion_second_scene(&mut session, extent, Some(damage))?;
        let second_plan = planner.plan(second)?;
        let second_done = target.draw(|frame| {
            test_device
                .backend
                .execute_plan(&mut frame.on(&mut test_device.queue), &second_plan)
        })??;
        let second_bytes = test_device
            .reader
            .with_reader(|reader| reader.read(&target, &mut test_device.queue))?;
        let second_pixels = pixels_of(DIRECT_SRGB_OUTPUT.format, extent, &second_bytes)?;

        let third = record(&mut session, extent, |draft| {
            draft.draw(|leaf| {
                leaf.fill_rounded_rect(round_trip_box, solid(48, 176, 120, 255));
            });
        });
        let third_plan = planner.plan(third)?;
        let third_done = target.draw(|frame| {
            test_device
                .backend
                .execute_plan(&mut frame.on(&mut test_device.queue), &third_plan)
        })??;
        let third_bytes = test_device
            .reader
            .with_reader(|reader| reader.read(&target, &mut test_device.queue))?;
        let third_pixels = pixels_of(DIRECT_SRGB_OUTPUT.format, extent, &third_bytes)?;
        test_device.backend.retire(target.key());
        Ok((
            PromotionPassCounts {
                first: first_done.metrics.pass_count,
                second: second_done.metrics.pass_count,
                third: third_done.metrics.pass_count,
            },
            second_pixels,
            third_pixels,
        ))
    })?;

    let mut reference_session = FrameSession::default();
    let expected_second = promotion_second_scene(&mut reference_session, extent, None)?;
    assert_parity(
        &second_pixels,
        expected_second,
        OutputColorSpace::SrgbRgba8EncodedOnWrite,
        MAX_EIGHT_BIT_DIFF,
        &format!("promotion usage={usage:?}"),
    )?;

    let expected_third = record(&mut reference_session, extent, |draft| {
        draft.draw(|leaf| {
            leaf.fill_rounded_rect(round_trip_box, solid(48, 176, 120, 255));
        });
    });
    assert_parity(
        &third_pixels,
        expected_third,
        OutputColorSpace::SrgbRgba8EncodedOnWrite,
        1,
        &format!("round-trip usage={usage:?}"),
    )?;
    Ok(metrics)
}

#[test]
fn direct_srgb_promotes_to_rec2020_on_partial_damage_with_multiply() -> Result<(), VulkanTestFailure>
{
    let unsampled = verify_direct_srgb_promotion(TARGET_USAGE)?;
    assert_eq!(unsampled.first, 2);
    assert_eq!(unsampled.third, 2);

    let sampled = verify_direct_srgb_promotion(TARGET_USAGE | vk::ImageUsageFlags::SAMPLED)?;
    assert_eq!(sampled.first, 1);
    assert_eq!(sampled.second, unsampled.second + 1);
    assert_eq!(sampled.third, 1);
    Ok(())
}
