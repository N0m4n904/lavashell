// SPDX-License-Identifier: GPL-3.0-only
use super::device_target::{HeldTarget, TargetOutput};
use super::parity::solid;
use super::{
    TestDevice, VulkanTestFailure, parity_with_reference, record, rect, rounded, with_test_device,
};
use ash::vk;
use lavashell_draw::{
    DrawError, ExecutionPlan, FramePlanner, FrameSession, GradientExtend, GradientKind,
    GradientSpec, GradientStop, GradientStops, InterpolationSpace, Paint, PixelExtent, RoundedRect,
    UnitInterval, VectorPoint, WorkingColor,
};
use lavashell_test_draw_reference::PixelBuffer;
use lavashell_vulkan::ColorFormat;
use std::sync::Arc;

const DIRECT_SRGB: TargetOutput = TargetOutput {
    format: ColorFormat::R8G8B8A8Srgb,
    color_space: vk::ColorSpaceKHR::SRGB_NONLINEAR,
};

const UNORM_SRGB: TargetOutput = TargetOutput {
    format: ColorFormat::R8G8B8A8Unorm,
    color_space: vk::ColorSpaceKHR::SRGB_NONLINEAR,
};

fn opaque_linear_ramp(extent: PixelExtent, spread: GradientExtend) -> Result<Paint, DrawError> {
    let stops = GradientStops::new(
        GradientStop::new(
            UnitInterval::ZERO,
            WorkingColor::from_srgb_u8(28, 42, 92, 255),
        ),
        vec![
            GradientStop::new(
                UnitInterval::new(0.5)?,
                WorkingColor::from_srgb_u8(94, 52, 128, 255),
            ),
            GradientStop::new(
                UnitInterval::ONE,
                WorkingColor::from_srgb_u8(212, 118, 72, 255),
            ),
        ],
    )?;
    Ok(Paint::gradient(Arc::new(GradientSpec::new(
        GradientKind::Linear {
            start: VectorPoint::new(0.0, 0.0)?,
            end: VectorPoint::new(f64::from(extent.width()), f64::from(extent.height()))?,
        },
        stops,
        spread,
        InterpolationSpace::Srgb,
    )?)))
}

fn draw_on_prefilled_target(
    output: TargetOutput,
    plan: &ExecutionPlan,
) -> Result<PixelBuffer, VulkanTestFailure> {
    with_test_device(
        |TestDevice {
             device,
             queue,
             backend,
             reader,
             ..
         }| {
            let mut target = HeldTarget::new(
                device,
                queue,
                reader,
                plan.extent(),
                output,
                [1.0, 0.0, 1.0, 1.0],
            )?;
            let completed =
                target.draw(|frame| backend.execute_plan(&mut frame.on(queue), plan))??;
            assert!(completed.metrics.pass_count > 0);
            let pixels = target.pixels(reader, queue)?;
            target.retire(backend);
            Ok(pixels)
        },
    )
}

fn assert_zero_rgba8_diff(
    actual: &PixelBuffer,
    expected: &PixelBuffer,
    label: &str,
) -> Result<(), VulkanTestFailure> {
    assert_eq!(actual.extent(), expected.extent(), "{label} extent");
    for (x, y) in actual.extent().pixels() {
        let a = actual.pixel_rgba8(x, y)?;
        let b = expected.pixel_rgba8(x, y)?;
        assert_eq!(a, b, "{label} differed at ({x}, {y})");
    }
    Ok(())
}

#[test]
fn vulkan_opaque_overwrite_discard_matches_clear_and_src_over_with_zero_diff()
-> Result<(), VulkanTestFailure> {
    let extent = PixelExtent::new(160, 120)?;
    let full = RoundedRect::sharp(rect(0.0, 0.0, 160.0, 120.0)?);
    let card = rounded([24.0, 18.0, 136.0, 102.0], 16.0)?;
    let backgrounds = [
        ("opaque solid", solid(34, 58, 104, 255)),
        (
            "opaque ramp",
            opaque_linear_ramp(extent, GradientExtend::Clamp)?,
        ),
    ];

    for (name, background) in backgrounds {
        let mut overwrite_session = FrameSession::default();
        let overwrite_scene = record(&mut overwrite_session, extent, |draft| {
            draft.clear(WorkingColor::from_srgb_u8(200, 20, 20, 255));
            draft.draw(|leaf| {
                leaf.fill_rounded_rect(full, background.clone());
                leaf.fill_rounded_rect(card, solid(245, 240, 230, 180));
            });
        });
        let overwrite_plan = FramePlanner::default().plan(overwrite_scene)?;

        let mut blended_session = FrameSession::default();
        let blended_scene = record(&mut blended_session, extent, |draft| {
            draft.clear(WorkingColor::from_srgb_u8(200, 20, 20, 255));
            draft.draw(|leaf| {
                leaf.clipped(full, |clipped| {
                    clipped.fill_rounded_rect(full, background.clone());
                });
                leaf.fill_rounded_rect(card, solid(245, 240, 230, 180));
            });
        });
        let blended_plan = FramePlanner::default().plan(blended_scene)?;

        for (target_name, output) in [("direct srgb", DIRECT_SRGB), ("unorm srgb", UNORM_SRGB)] {
            let overwrite_pixels = draw_on_prefilled_target(output, &overwrite_plan)?;
            let blended_pixels = draw_on_prefilled_target(output, &blended_plan)?;
            assert_zero_rgba8_diff(
                &overwrite_pixels,
                &blended_pixels,
                &format!("{name} on {target_name}"),
            )?;
        }
    }
    Ok(())
}

#[test]
fn vulkan_non_overwrite_backgrounds_preserve_clear_color() -> Result<(), VulkanTestFailure> {
    let extent = PixelExtent::new(128, 96)?;
    let full = RoundedRect::sharp(rect(0.0, 0.0, 128.0, 96.0)?);
    let partial = RoundedRect::sharp(rect(16.0, 12.0, 112.0, 84.0)?);
    let decal_ramp = Paint::gradient(Arc::new(GradientSpec::new(
        GradientKind::Linear {
            start: VectorPoint::new(24.0, 16.0)?,
            end: VectorPoint::new(104.0, 80.0)?,
        },
        GradientStops::new(
            GradientStop::new(
                UnitInterval::ZERO,
                WorkingColor::from_srgb_u8(40, 180, 120, 255),
            ),
            vec![GradientStop::new(
                UnitInterval::ONE,
                WorkingColor::from_srgb_u8(60, 90, 220, 255),
            )],
        )?,
        GradientExtend::Decal,
        InterpolationSpace::Srgb,
    )?));
    let clear = WorkingColor::from_srgb_u8(180, 70, 50, 255);

    let mut translucent_session = FrameSession::default();
    let translucent_scene = record(&mut translucent_session, extent, |draft| {
        draft.clear(clear);
        draft.draw(|leaf| {
            leaf.fill_rounded_rect(full, solid(30, 60, 180, 160));
        });
    });
    parity_with_reference(translucent_scene)?.assert_within_bounds("translucent background");

    let mut decal_session = FrameSession::default();
    let decal_scene = record(&mut decal_session, extent, |draft| {
        draft.clear(clear);
        draft.draw(|leaf| {
            leaf.fill_rounded_rect(full, decal_ramp);
        });
    });
    parity_with_reference(decal_scene)?.assert_within_bounds("decal gradient background");

    let mut partial_session = FrameSession::default();
    let partial_scene = record(&mut partial_session, extent, |draft| {
        draft.clear(clear);
        draft.draw(|leaf| {
            leaf.fill_rounded_rect(partial, solid(40, 140, 210, 255));
        });
    });
    parity_with_reference(partial_scene)?.assert_within_bounds("partial background");
    Ok(())
}
