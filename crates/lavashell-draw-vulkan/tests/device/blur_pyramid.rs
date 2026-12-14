// SPDX-License-Identifier: GPL-3.0-only
use super::device_target::{TARGET_USAGE, TargetOutput, pixels_of, target_request};
use super::parity::solid;
use super::{
    TestDevice, VulkanTestFailure, draw_planned, parity_of_drawn, reference_frame, rounded,
    with_test_device,
};
use ash::vk;
use lavashell_draw::{
    BackdropBlur, BlurEdgeMode, FramePlanner, FrameSceneRef, FrameSession, LinearRec2020,
    OutputColorSpace, Paint, PassKind, PixelExtent, PositiveScalar, UnitInterval, WorkingColor,
    whole_number_at_or_below,
};
use lavashell_test_draw_reference::{PixelBuffer, ReferencePrecision};
use lavashell_test_vulkan_readback::{ImageContents, ReadableImageRequest, TargetRest};
use lavashell_vulkan::ColorFormat;

const SIGMAS: [f64; 8] = [1.0, 2.0, 4.0, 8.0, 16.0, 32.0, 56.0, 84.0];

const DIRECT_SRGB_OUTPUT: TargetOutput = TargetOutput {
    format: ColorFormat::R8G8B8A8Srgb,
    color_space: vk::ColorSpaceKHR::SRGB_NONLINEAR,
};

fn draw_direct_srgb(
    test_device: &mut TestDevice,
    scene: FrameSceneRef<'_>,
) -> Result<PixelBuffer, VulkanTestFailure> {
    let plan = FramePlanner::default().plan(scene)?;
    let TestDevice {
        device,
        queue,
        backend,
        reader,
        ..
    } = test_device;
    let request = ReadableImageRequest {
        usage: TARGET_USAGE | vk::ImageUsageFlags::SAMPLED,
        ..target_request(
            plan.extent(),
            DIRECT_SRGB_OUTPUT.format,
            ImageContents::Cleared([0.0; 4]),
        )
    };
    let mut target = reader.with_reader(|reader| {
        reader.target(
            device,
            queue,
            &request,
            DIRECT_SRGB_OUTPUT.color_space,
            TargetRest::Kept(vk::ImageLayout::COLOR_ATTACHMENT_OPTIMAL),
        )
    })?;
    let _completed = target.draw(|frame| backend.execute_plan(&mut frame.on(queue), &plan))??;
    let bytes = reader.with_reader(|reader| reader.read(&target, queue))?;
    backend.retire(target.key());
    pixels_of(DIRECT_SRGB_OUTPUT.format, plan.extent(), &bytes)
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

fn sampled_gaussian(sigma: f64, radius: u32) -> Vec<f64> {
    let weights: Vec<f64> = (0..=2 * radius)
        .map(|tap| f64::from(tap) - f64::from(radius))
        .map(|offset| (-(offset * offset) / (2.0 * sigma * sigma)).exp())
        .collect();
    let total: f64 = weights.iter().sum();
    weights.iter().map(|weight| weight / total).collect()
}

fn convolve_1d(
    source: &[f64],
    kernel: &[f64],
    radius: i64,
    edge_mode: BlurEdgeMode,
) -> Result<Vec<f64>, VulkanTestFailure> {
    let length = i64::try_from(source.len())?;
    let mut output = Vec::with_capacity(source.len());
    for position in 0..length {
        let mut sum = 0.0;
        for (&weight, offset) in kernel.iter().zip(-radius..) {
            let at = position + offset;
            let sample = match edge_mode {
                BlurEdgeMode::Decal => {
                    if (0..length).contains(&at) {
                        source[usize::try_from(at)?]
                    } else {
                        0.0
                    }
                }
                BlurEdgeMode::Clamp => source[usize::try_from(at.clamp(0, length - 1))?],
            };
            sum += sample * weight;
        }
        output.push(sum);
    }
    Ok(output)
}

#[test]
fn four_x_blur_pyramid_matches_reference_in_f16_and_direct_srgb_across_sigmas_and_edge_modes()
-> Result<(), VulkanTestFailure> {
    let extent = PixelExtent::new(323, 259)?;
    let top_band = rounded([0.0, 0.0, 323.0, 117.0], 0.0)?;
    let stripe = rounded([0.0, 108.0, 323.0, 128.0], 0.0)?;
    let accent = rounded([71.0, 49.0, 211.0, 193.0], 14.0)?;
    let glass = rounded([13.0, 19.0, 308.0, 238.0], 20.0)?;

    with_test_device(|test_device| {
        for sigma_value in SIGMAS {
            let sigma = PositiveScalar::new(sigma_value)?;
            for edge_mode in BlurEdgeMode::ALL {
                let mut session = FrameSession::default();
                let mut draft = session.begin(extent);
                draft.clear(WorkingColor::from_srgb_u8(16, 24, 42, 255));
                draft.draw(|leaf| {
                    leaf.fill_rounded_rect(top_band, solid(235, 64, 48, 255));
                    leaf.fill_rounded_rect(stripe, solid(255, 224, 32, 255));
                    leaf.fill_rounded_rect(accent, solid(36, 192, 248, 255));
                    leaf.backdrop_blur(BackdropBlur {
                        region: glass,
                        sigma,
                        edge_mode,
                        tint: Some(WorkingColor::from_srgb_u8(255, 255, 255, 28)),
                    });
                });
                let scene = draft.finish_borrowed();
                let (plan, f16_frame) =
                    draw_planned(test_device, scene, OutputColorSpace::SrgbRgba8)?;
                parity_of_drawn(scene, &plan, &f16_frame)?
                    .assert_within_bounds(&format!("f16 blur sigma {sigma_value} {edge_mode:?}"));

                let srgb_pixels = draw_direct_srgb(test_device, scene)?;
                let reference = reference_frame(
                    ReferencePrecision::ExactF64,
                    scene,
                    OutputColorSpace::SrgbRgba8EncodedOnWrite,
                )?;
                let diff = max_rgba8_diff(&srgb_pixels, &reference.output)?;
                assert!(
                    diff <= 2,
                    "direct sRGB blur sigma {sigma_value} {edge_mode:?}: max channel diff {diff} exceeds 2"
                );
            }
        }
        Ok(())
    })
}

fn max_gpu_gaussian_error(
    test_device: &mut TestDevice,
    sigma_value: f64,
    edge_mode: BlurEdgeMode,
) -> Result<f64, VulkanTestFailure> {
    let square_channel = 0.8_f64;
    let square_color = WorkingColor::new(
        LinearRec2020::new(square_channel, square_channel, square_channel)?,
        UnitInterval::ONE,
    );
    let sigma = PositiveScalar::new(sigma_value)?;
    let margin = whole_number_at_or_below((sigma_value * 8.0 / 3.0).ceil(), u32::MAX)
        .ok_or(VulkanTestFailure::NoFrames)?
        .max(32);
    let side = 4 * margin;
    let extent = PixelExtent::new(side, side)?;
    let full = rounded([0.0, 0.0, f64::from(side), f64::from(side)], 0.0)?;
    let square = rounded(
        [
            f64::from(margin),
            f64::from(margin),
            f64::from(3 * margin),
            f64::from(3 * margin),
        ],
        0.0,
    )?;
    let clamp_band = rounded([0.0, 0.0, f64::from(2 * margin), f64::from(side)], 0.0)?;
    let radius = whole_number_at_or_below((4.0 * sigma_value).ceil(), u32::MAX)
        .ok_or(VulkanTestFailure::NoFrames)?;
    let kernel = sampled_gaussian(sigma_value, radius);
    let mut session = FrameSession::default();
    let mut draft = session.begin(extent);
    match edge_mode {
        BlurEdgeMode::Decal => {
            draft.clear(WorkingColor::TRANSPARENT);
            draft.draw(|leaf| {
                leaf.fill_rounded_rect(square, Paint::solid(square_color));
                leaf.backdrop_blur(BackdropBlur {
                    region: full,
                    sigma,
                    edge_mode,
                    tint: None,
                });
            });
        }
        BlurEdgeMode::Clamp => {
            draft.clear(WorkingColor::from_srgb_u8(0, 0, 0, 255));
            draft.draw(|leaf| {
                leaf.fill_rounded_rect(clamp_band, Paint::solid(square_color));
                leaf.backdrop_blur(BackdropBlur {
                    region: full,
                    sigma,
                    edge_mode,
                    tint: None,
                });
            });
        }
    }
    let scene = draft.finish_borrowed();
    let (_plan, frame) = draw_planned(test_device, scene, OutputColorSpace::SrgbRgba8)?;
    let mut max_linear_diff = 0.0_f64;
    let side_usize = usize::try_from(side)?;
    match edge_mode {
        BlurEdgeMode::Decal => {
            let square_start = usize::try_from(margin)?;
            let square_end = usize::try_from(3 * margin)?;
            let step: Vec<f64> = (0..side_usize)
                .map(|at| f64::from(u8::from((square_start..square_end).contains(&at))))
                .collect();
            let exact = convolve_1d(&step, &kernel, i64::from(radius), edge_mode)?;
            for y in 0..side {
                let sy = exact[usize::try_from(y)?];
                for x in 0..side {
                    let sx = exact[usize::try_from(x)?];
                    let drawn = frame.working.pixel(x, y);
                    max_linear_diff = max_linear_diff
                        .max((drawn.channels()[0] - square_channel * sx * sy).abs())
                        .max((drawn.alpha() - sx * sy).abs());
                }
            }
        }
        BlurEdgeMode::Clamp => {
            let half = usize::try_from(2 * margin)?;
            let step: Vec<f64> = (0..side_usize)
                .map(|at| f64::from(u8::from(at < half)))
                .collect();
            let exact_x = convolve_1d(&step, &kernel, i64::from(radius), edge_mode)?;
            for y in 0..side {
                for x in 0..side {
                    let sx = exact_x[usize::try_from(x)?];
                    let drawn = frame.working.pixel(x, y);
                    max_linear_diff = max_linear_diff
                        .max((drawn.channels()[0] - square_channel * sx).abs())
                        .max((drawn.alpha() - 1.0).abs());
                }
            }
        }
    }
    Ok(max_linear_diff)
}

#[test]
fn four_x_blur_pyramid_matches_exact_separable_gaussian_on_vulkan_gpu_across_sigmas()
-> Result<(), VulkanTestFailure> {
    with_test_device(|test_device| {
        for sigma_value in SIGMAS {
            for edge_mode in BlurEdgeMode::ALL {
                let max_linear_diff = max_gpu_gaussian_error(test_device, sigma_value, edge_mode)?;
                assert!(
                    max_linear_diff <= 0.005,
                    "GPU vs exact Gaussian sigma {sigma_value} {edge_mode:?}: max linear diff {max_linear_diff} exceeds 0.005"
                );
            }
        }
        Ok(())
    })
}

#[test]
fn sigma_56_header_backdrop_blur_runs_in_six_blur_passes_on_vulkan() -> Result<(), VulkanTestFailure>
{
    let extent = PixelExtent::new(1440, 413)?;
    let full = rounded([0.0, 0.0, 1440.0, 413.0], 0.0)?;
    let band = rounded([0.0, 0.0, 1440.0, 180.0], 0.0)?;
    let accent = rounded([220.0, 60.0, 960.0, 320.0], 24.0)?;
    let sigma = PositiveScalar::new(56.0)?;

    let mut session = FrameSession::default();
    let mut draft = session.begin(extent);
    draft.clear(WorkingColor::from_srgb_u8(12, 18, 30, 255));
    draft.draw(|leaf| {
        leaf.fill_rounded_rect(band, solid(230, 70, 50, 255));
        leaf.fill_rounded_rect(accent, solid(40, 180, 240, 255));
        leaf.backdrop_blur(BackdropBlur {
            region: full,
            sigma,
            edge_mode: BlurEdgeMode::Clamp,
            tint: Some(WorkingColor::from_srgb_u8(255, 255, 255, 32)),
        });
    });
    let scene = draft.finish_borrowed();

    with_test_device(|test_device| {
        let (plan, frame) = draw_planned(test_device, scene, OutputColorSpace::SrgbRgba8)?;
        let blur_plan = (plan.passes().iter())
            .find_map(|pass| match pass {
                PassKind::BackdropBlur(backdrop) => Some(backdrop.plan()),
                PassKind::Geometry(_) | PassKind::CompositeTarget(_) => None,
            })
            .ok_or(VulkanTestFailure::NoFrames)?;
        assert_eq!(blur_plan.four_x_levels(), 2);
        assert_eq!(blur_plan.two_x_levels(), 1);
        let expected_passes = 1 + 6 + 1 + 1;
        assert_eq!(frame.completed.metrics.pass_count, expected_passes);
        parity_of_drawn(scene, &plan, &frame)?.assert_within_bounds("sigma 56 header 1440x413");
        Ok(())
    })
}
