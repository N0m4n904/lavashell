// SPDX-License-Identifier: GPL-3.0-only
use super::device_target::{HeldTarget, target_output_of};
use super::external_images::RgbaImage;
use super::{TestDevice, VulkanTestFailure, record, rect, rounded, with_test_device};
use lavashell_draw::{
    CanvasBackend, ColorPrimaries, ExecutionPlan, ExternalAlpha, ExternalColor, ExternalImageId,
    FramePlanner, FrameSession, HDR_REFERENCE_WHITE_NITS, ImageBrush, ImageFilter, ImageSource,
    LinearRec2020, OutputColorSpace, Paint, PixelExtent, PixelRect, SCRGB_WORKING_SCALE,
    SampledTransfer, TransferFunction, UnitInterval, WorkingColor,
};
use lavashell_test_draw_reference::{
    HostTarget, PixelBuffer, PixelStorage, ReferenceBackend, ReferencePrecision, encode_transfer,
    f16_channels, nearest_output_code,
};

const PQ_HIGHLIGHT_NITS: [f64; 5] = [203.0, 500.0, 1000.0, 4000.0, 10_000.0];
const HLG_HIGHLIGHT_CODES: [u16; 4] = [32768, 49151, 58982, u16::MAX];
const CODE_TOLERANCE: u16 = 1;
const HALF_FLOAT_TOLERANCE: f64 = 1.0 / 512.0;

fn pq_code_of_nits(nits: f64, steps: u16) -> Result<u16, VulkanTestFailure> {
    let signal = encode_transfer(TransferFunction::Pq, nits / HDR_REFERENCE_WHITE_NITS);
    nearest_output_code(signal, steps).ok_or(VulkanTestFailure::UncodedSignal(signal))
}

fn pq_grey_strip() -> Result<RgbaImage, VulkanTestFailure> {
    let mut texels = Vec::with_capacity(PQ_HIGHLIGHT_NITS.len());
    for nits in PQ_HIGHLIGHT_NITS {
        let code = pq_code_of_nits(nits, u16::MAX)?;
        texels.push([code, code, code, u16::MAX]);
    }
    Ok(RgbaImage::of_shorts(
        PixelExtent::new(u32::try_from(texels.len())?, 1)?,
        &texels,
    ))
}

fn hlg_grey_strip() -> Result<RgbaImage, VulkanTestFailure> {
    let texels: Vec<[u16; 4]> = (HLG_HIGHLIGHT_CODES.into_iter())
        .map(|code| [code, code, code, u16::MAX])
        .collect();
    Ok(RgbaImage::of_shorts(
        PixelExtent::new(u32::try_from(texels.len())?, 1)?,
        &texels,
    ))
}

fn pq_chromatic_strip() -> Result<RgbaImage, VulkanTestFailure> {
    let high = pq_code_of_nits(4000.0, u16::MAX)?;
    let mid = pq_code_of_nits(1200.0, u16::MAX)?;
    let low = pq_code_of_nits(200.0, u16::MAX)?;
    let texels = [
        [high, mid, 0, u16::MAX],
        [high, 0, 0, u16::MAX],
        [0, high, 0, u16::MAX],
        [low, mid, high, u16::MAX],
    ];
    Ok(RgbaImage::of_shorts(
        PixelExtent::new(u32::try_from(texels.len())?, 1)?,
        &texels,
    ))
}

fn linear_hdr_strip() -> Result<RgbaImage, VulkanTestFailure> {
    let texels = [
        [0.5, 0.25, 0.1, 1.0],
        [5.0, 0.0, 0.0, 1.0],
        [5.0, 2.0, 0.0, 1.0],
        [2.0, 2.0, 2.0, 1.0],
    ];
    RgbaImage::of_half_floats(PixelExtent::new(u32::try_from(texels.len())?, 1)?, &texels)
}

fn display_p3_red_working() -> Result<WorkingColor, VulkanTestFailure> {
    let [red, green, blue] = ColorPrimaries::DisplayP3
        .to_primaries(ColorPrimaries::Rec2020)
        .mul_vec([1.0, 0.0, 0.0]);
    Ok(WorkingColor::new(
        LinearRec2020::new(red, green, blue)?,
        UnitInterval::ONE,
    ))
}

fn external_and_sdr_ui_plan(
    image: &ExternalImageId,
    strip: &RgbaImage,
    color: ExternalColor,
) -> Result<ExecutionPlan, VulkanTestFailure> {
    let width = strip.extent.width();
    let target = PixelExtent::new(width, 4)?;
    let brush = ImageBrush {
        image: ImageSource::External {
            image: image.clone(),
            crop: strip.extent.pixel_range(),
            color,
            filter: ImageFilter::Nearest,
        },
        source: PixelRect::from_extent(strip.extent),
        destination: rect(0.0, 0.0, f64::from(width), 1.0)?,
    };
    let white_bar = rounded([0.0, 1.0, f64::from(width), 2.0], 0.0)?;
    let grey_bar = rounded([0.0, 2.0, f64::from(width), 3.0], 0.0)?;
    let p3_red_bar = rounded([0.0, 3.0, f64::from(width), 4.0], 0.0)?;
    let p3_red = display_p3_red_working()?;
    let mut session = FrameSession::default();
    let scene = record(&mut session, target, |draft| {
        draft.draw(|leaf| {
            leaf.draw_image(brush);
            leaf.fill_rounded_rect(
                white_bar,
                Paint::solid(WorkingColor::from_srgb_u8(255, 255, 255, 255)),
            );
            leaf.fill_rounded_rect(
                grey_bar,
                Paint::solid(WorkingColor::from_srgb_u8(180, 180, 180, 255)),
            );
            leaf.fill_rounded_rect(p3_red_bar, Paint::solid(p3_red));
        });
    });
    Ok(FramePlanner::default().plan(scene)?)
}

fn draw_both_outputs(
    strip: &RgbaImage,
    color: ExternalColor,
    space: OutputColorSpace,
) -> Result<(PixelBuffer, PixelBuffer), VulkanTestFailure> {
    let image = ExternalImageId::unique();
    let plan = external_and_sdr_ui_plan(&image, strip, color)?;
    let extent = plan.extent();
    let encoded = strip.encoded();
    let vulkan = with_test_device(
        |TestDevice {
             device,
             queue,
             backend,
             reader,
             ..
         }| {
            let mut held = HeldTarget::new(
                device,
                queue,
                reader,
                extent,
                target_output_of(space),
                [0.0; 4],
            )?;
            let bound = encoded.bound(device)?;
            let frame = held.draw(|target| {
                target.bind_external(image.clone(), bound);
                backend.execute_plan(&mut target.on(queue), &plan)
            })??;
            assert!(frame.metrics.draw_calls > 0);
            let pixels = held.pixels(reader, queue);
            held.retire(backend);
            pixels
        },
    )?;
    let mut host = HostTarget::new(extent, space);
    *host.external_mut() = [(image, strip.sampled()?)].into_iter().collect();
    let mut reference = ReferenceBackend::new(ReferencePrecision::WorkingRgba16F);
    let frame = reference.execute_plan(&mut host, &plan)?;
    assert!(frame.metrics.draw_calls > 0);
    Ok((vulkan, host.output().clone()))
}

fn assert_buffers_match(vulkan: &PixelBuffer, reference: &PixelBuffer, case: &str) {
    assert_eq!(vulkan.extent(), reference.extent(), "{case}");
    match (vulkan.storage(), reference.storage()) {
        (PixelStorage::Rgba8(actual), PixelStorage::Rgba8(expected)) => {
            for (index, (actual, expected)) in actual.iter().zip(expected).enumerate() {
                for (channel, (&a, &e)) in actual.iter().zip(expected).enumerate() {
                    assert!(
                        u16::from(a.abs_diff(e)) <= CODE_TOLERANCE,
                        "{case}: pixel {index} channel {channel}: vulkan {a} vs reference {e}"
                    );
                }
            }
        }
        (PixelStorage::Rgb10A2(actual), PixelStorage::Rgb10A2(expected)) => {
            for (index, (actual, expected)) in actual.iter().zip(expected).enumerate() {
                for (channel, (a, e)) in
                    actual.codes().into_iter().zip(expected.codes()).enumerate()
                {
                    assert!(
                        a.abs_diff(e) <= CODE_TOLERANCE,
                        "{case}: pixel {index} channel {channel}: vulkan {a} vs reference {e}"
                    );
                }
            }
        }
        (PixelStorage::Rgba16F(actual), PixelStorage::Rgba16F(expected)) => {
            for (index, (&actual, &expected)) in actual.iter().zip(expected).enumerate() {
                let (a, e) = (f16_channels(actual), f16_channels(expected));
                for (channel, (a, e)) in a.into_iter().zip(e).enumerate() {
                    let bound = HALF_FLOAT_TOLERANCE * e.abs().max(1.0);
                    assert!(
                        (a - e).abs() <= bound,
                        "{case}: pixel {index} channel {channel}: vulkan {a} vs reference {e}"
                    );
                }
            }
        }
        _ => assert_eq!(
            std::mem::discriminant(vulkan.storage()),
            std::mem::discriminant(reference.storage()),
            "{case}: mismatched pixel storage"
        ),
    }
}

#[test]
fn vulkan_tone_maps_pq_and_hlg_surfaces_to_sdr_outputs_like_the_reference_without_altering_sdr_ui()
-> Result<(), VulkanTestFailure> {
    let pq = ExternalColor {
        primaries: ColorPrimaries::Rec2020,
        transfer: SampledTransfer::Pq,
        alpha: ExternalAlpha::Undefined,
    };
    let hlg = ExternalColor {
        primaries: ColorPrimaries::Rec2020,
        transfer: SampledTransfer::Hlg,
        alpha: ExternalAlpha::Undefined,
    };
    let pq_strip = pq_grey_strip()?;
    let hlg_strip = hlg_grey_strip()?;
    for space in [
        OutputColorSpace::SrgbRgba8,
        OutputColorSpace::DisplayP3Rgba8,
    ] {
        let (vulkan, reference) = draw_both_outputs(&pq_strip, pq, space)?;
        assert_buffers_match(&vulkan, &reference, &format!("PQ on {space:?}"));
        let row: Vec<u8> = (0..pq_strip.extent.width())
            .map(|x| Ok(vulkan.pixel_rgba8(x, 0)?[0]))
            .collect::<Result<_, VulkanTestFailure>>()?;
        for pair in row.windows(2) {
            assert!(
                pair[0] < pair[1],
                "PQ highlights clipped on {space:?}: {row:?}"
            );
        }
        assert_eq!(row[row.len() - 1], 255, "{space:?}: {row:?}");
        if space == OutputColorSpace::SrgbRgba8 {
            assert_eq!(vulkan.pixel_rgba8(0, 1)?, [255, 255, 255, 255]);
            assert_eq!(vulkan.pixel_rgba8(0, 2)?, [180, 180, 180, 255]);
            assert_eq!(vulkan.pixel_rgba8(0, 3)?, [255, 0, 0, 255]);
        }

        let (vulkan_hlg, reference_hlg) = draw_both_outputs(&hlg_strip, hlg, space)?;
        assert_buffers_match(&vulkan_hlg, &reference_hlg, &format!("HLG on {space:?}"));
        let hlg_row: Vec<u8> = (0..hlg_strip.extent.width())
            .map(|x| Ok(vulkan_hlg.pixel_rgba8(x, 0)?[0]))
            .collect::<Result<_, VulkanTestFailure>>()?;
        for pair in hlg_row.windows(2) {
            assert!(
                pair[0] < pair[1],
                "HLG highlights clipped on {space:?}: {hlg_row:?}"
            );
        }
        assert_eq!(hlg_row[hlg_row.len() - 1], 255, "{space:?}: {hlg_row:?}");
    }
    Ok(())
}

#[test]
fn vulkan_tone_maps_extended_linear_hdr_surfaces_on_sdr_preserving_hue_and_sdr_values()
-> Result<(), VulkanTestFailure> {
    let strip = linear_hdr_strip()?;
    for primaries in [ColorPrimaries::Srgb, ColorPrimaries::Rec2020] {
        let linear = ExternalColor {
            primaries,
            transfer: SampledTransfer::Linear,
            alpha: ExternalAlpha::Undefined,
        };
        let (vulkan, reference) = draw_both_outputs(&strip, linear, OutputColorSpace::SrgbRgba8)?;
        assert_buffers_match(
            &vulkan,
            &reference,
            &format!("Linear {primaries:?} on SrgbRgba8"),
        );

        let bright_red = vulkan.pixel_rgba8(1, 0)?;
        assert_eq!(
            bright_red,
            [255, 0, 0, 255],
            "{primaries:?} bright red collapsed hue: {bright_red:?}"
        );

        let bright_orange = vulkan.pixel_rgba8(2, 0)?;
        assert_eq!(bright_orange[0], 255, "{primaries:?}: {bright_orange:?}");
        assert!(
            bright_orange[1] > 0 && bright_orange[1] < 255,
            "{primaries:?} bright orange clipped green: {bright_orange:?}"
        );
        assert_eq!(bright_orange[2], 0, "{primaries:?}: {bright_orange:?}");

        if primaries == ColorPrimaries::Srgb {
            let sdr_pixel = vulkan.pixel_rgba8(0, 0)?;
            let expected_sdr = [0.5, 0.25, 0.1].map(|linear| {
                let encoded = encode_transfer(TransferFunction::Srgb, linear);
                nearest_output_code(encoded, u16::from(u8::MAX))
                    .and_then(|code| u8::try_from(code).ok())
                    .ok_or(VulkanTestFailure::UncodedSignal(encoded))
            });
            for (channel, expected) in sdr_pixel[..3].iter().zip(expected_sdr) {
                let expected = expected?;
                assert!(
                    u16::from(channel.abs_diff(expected)) <= CODE_TOLERANCE,
                    "SDR linear pixel altered: {sdr_pixel:?} vs expected {expected}"
                );
            }
        }
    }
    Ok(())
}

#[test]
fn vulkan_preserves_full_hdr_headroom_on_hdr10_scrgb_and_working_outputs_like_the_reference()
-> Result<(), VulkanTestFailure> {
    let pq = ExternalColor {
        primaries: ColorPrimaries::Rec2020,
        transfer: SampledTransfer::Pq,
        alpha: ExternalAlpha::Undefined,
    };
    let hlg = ExternalColor {
        primaries: ColorPrimaries::Rec2020,
        transfer: SampledTransfer::Hlg,
        alpha: ExternalAlpha::Undefined,
    };
    let linear = ExternalColor {
        primaries: ColorPrimaries::Srgb,
        transfer: SampledTransfer::Linear,
        alpha: ExternalAlpha::Undefined,
    };
    let pq_strip = pq_grey_strip()?;
    let hlg_strip = hlg_grey_strip()?;
    let linear_strip = linear_hdr_strip()?;

    let (full_pq, ref_full_pq) =
        draw_both_outputs(&pq_strip, pq, OutputColorSpace::Rec2020PqRgb10A2)?;
    assert_buffers_match(&full_pq, &ref_full_pq, "PQ on HDR10");
    let full_codes: Vec<u16> = (0..pq_strip.extent.width())
        .map(|x| Ok(full_pq.pixel_rgb10a2(x, 0)?.codes()[0]))
        .collect::<Result<_, VulkanTestFailure>>()?;
    let reference_white_code = pq_code_of_nits(HDR_REFERENCE_WHITE_NITS, 1023)?;
    let peak_pq_code = pq_code_of_nits(10_000.0, 1023)?;
    assert!(
        full_codes[0].abs_diff(reference_white_code) <= CODE_TOLERANCE,
        "{full_codes:?} vs {reference_white_code}"
    );
    assert!(
        full_codes[4].abs_diff(peak_pq_code) <= CODE_TOLERANCE,
        "{full_codes:?} vs {peak_pq_code}"
    );

    let (hlg_hdr10, ref_hlg_hdr10) =
        draw_both_outputs(&hlg_strip, hlg, OutputColorSpace::Rec2020PqRgb10A2)?;
    assert_buffers_match(&hlg_hdr10, &ref_hlg_hdr10, "HLG on HDR10");

    let (scrgb_pq, ref_scrgb_pq) =
        draw_both_outputs(&pq_strip, pq, OutputColorSpace::ScRgbRgba16F)?;
    assert_buffers_match(&scrgb_pq, &ref_scrgb_pq, "PQ on ScRgbRgba16F");
    let peak_scrgb = f16_channels(scrgb_pq.pixel_rgba16f(4, 0)?)[0];
    let expected_peak_scrgb = (10_000.0 / HDR_REFERENCE_WHITE_NITS) * SCRGB_WORKING_SCALE;
    assert!(
        (peak_scrgb - expected_peak_scrgb).abs() < 0.25,
        "{peak_scrgb} vs {expected_peak_scrgb}"
    );

    let (scrgb_linear, ref_scrgb_linear) =
        draw_both_outputs(&linear_strip, linear, OutputColorSpace::ScRgbRgba16F)?;
    assert_buffers_match(&scrgb_linear, &ref_scrgb_linear, "Linear on ScRgbRgba16F");
    let bright_red_scrgb = f16_channels(scrgb_linear.pixel_rgba16f(1, 0)?);
    assert!(
        (bright_red_scrgb[0] - 5.0 * SCRGB_WORKING_SCALE).abs() < 0.05,
        "{bright_red_scrgb:?}"
    );

    let (working_pq, ref_working_pq) =
        draw_both_outputs(&pq_strip, pq, OutputColorSpace::WorkingRgba16F)?;
    assert_buffers_match(&working_pq, &ref_working_pq, "PQ on WorkingRgba16F");
    let peak_working = f16_channels(working_pq.pixel_rgba16f(4, 0)?)[0];
    assert!(
        (peak_working - 10_000.0 / HDR_REFERENCE_WHITE_NITS).abs() < 0.1,
        "{peak_working}"
    );
    Ok(())
}

#[test]
fn vulkan_tone_maps_chromatic_hdr_and_wide_gamut_rec2020_to_srgb_like_the_reference()
-> Result<(), VulkanTestFailure> {
    let pq = ExternalColor {
        primaries: ColorPrimaries::Rec2020,
        transfer: SampledTransfer::Pq,
        alpha: ExternalAlpha::Undefined,
    };
    let strip = pq_chromatic_strip()?;
    let (vulkan, reference) = draw_both_outputs(&strip, pq, OutputColorSpace::SrgbRgba8)?;
    assert_buffers_match(&vulkan, &reference, "chromatic Rec.2020 PQ on SrgbRgba8");
    Ok(())
}
