// SPDX-License-Identifier: GPL-3.0-only
use crate::DrawError;
use crate::blend::BlendMode;
use crate::color::{LinearRec2020, OklchColor, WorkingPixel};
use crate::geometry::{PixelExtent, PixelRange, PixelRect};
use crate::scalar::{ScalarError, narrow_f64_to_f32};

fn largest_difference(a: WorkingPixel, b: WorkingPixel) -> f64 {
    (a.channels().into_iter())
        .zip(b.channels())
        .fold(0.0_f64, |largest, (a, b)| largest.max((a - b).abs()))
}

#[test]
fn all_29_blend_modes_return_finite_values_outside_0_to_1_and_interpolate_linearly_by_coverage()
-> Result<(), DrawError> {
    let src = WorkingPixel::new([2.4, 0.6, -0.05, 0.75])?;
    let dst = WorkingPixel::new([0.3, 1.8, 0.4, 0.85])?;
    let transparent = WorkingPixel::TRANSPARENT;
    for mode in BlendMode::ALL {
        let full = mode.apply(src, dst, 1.0);
        assert!(
            full.channels().iter().all(|channel| channel.is_finite()),
            "{mode:?}"
        );
        assert!(
            (mode.apply(transparent, transparent, 0.7).channels().iter())
                .all(|channel| channel.is_finite()),
            "{mode:?} at zero alpha"
        );
        assert_eq!(mode.apply(src, dst, 0.0), dst, "{mode:?}");
        let half = mode.apply(src, dst, 0.5);
        assert!(
            largest_difference(half, dst.lerp(full, 0.5)) < 1e-12,
            "{mode:?}"
        );
    }
    Ok(())
}

fn blended_over_uncovered(blended: [f64; 3]) -> [f64; 4] {
    let uncovered = [0.18, 0.24, 0.32];
    let [r, g, b] = std::array::from_fn(|index| uncovered[index] + 0.4 * blended[index]);
    [r, g, b, 0.9]
}

// https://www.w3.org/TR/compositing-1/#porterduffcompositingoperators
// https://www.w3.org/TR/compositing-1/#blendingseparable
// https://www.w3.org/TR/compositing-1/#blendingnonseparable
fn w3c_result_for_the_half_transparent_pair(mode: BlendMode) -> [f64; 4] {
    let (source_luma, backdrop_luma) = (0.493_22, 0.449_15);
    match mode {
        BlendMode::Clear => [0.0, 0.0, 0.0, 0.0],
        BlendMode::Src => [0.4, 0.2, 0.1, 0.5],
        BlendMode::Dst => [0.2, 0.4, 0.6, 0.8],
        BlendMode::SrcOver => [0.5, 0.4, 0.4, 0.9],
        BlendMode::DstOver => [0.28, 0.44, 0.62, 0.9],
        BlendMode::SrcIn => [0.32, 0.16, 0.08, 0.4],
        BlendMode::DstIn | BlendMode::DstOut => [0.1, 0.2, 0.3, 0.4],
        BlendMode::SrcOut => [0.08, 0.04, 0.02, 0.1],
        BlendMode::SrcAtop => [0.42, 0.36, 0.38, 0.8],
        BlendMode::DstAtop | BlendMode::Xor => [0.18, 0.24, 0.32, 0.5],
        BlendMode::Plus => [0.6, 0.6, 0.7, 1.0],
        BlendMode::Modulate => [0.08, 0.08, 0.06, 0.4],
        BlendMode::Screen => [0.52, 0.52, 0.64, 0.9],
        BlendMode::Overlay => blended_over_uncovered([0.4, 0.4, 0.6]),
        BlendMode::Darken => blended_over_uncovered([0.25, 0.4, 0.2]),
        BlendMode::Lighten => blended_over_uncovered([0.8, 0.5, 0.75]),
        BlendMode::ColorDodge => blended_over_uncovered([1.0, 0.5 / 0.6, 0.9375]),
        BlendMode::ColorBurn => blended_over_uncovered([0.0625, 0.0, 0.0]),
        BlendMode::HardLight => blended_over_uncovered([0.7, 0.4, 0.3]),
        BlendMode::SoftLight => blended_over_uncovered([0.4, 0.45, 0.6375]),
        BlendMode::Difference => blended_over_uncovered([0.55, 0.1, 0.55]),
        BlendMode::Exclusion => blended_over_uncovered([0.65, 0.5, 0.65]),
        BlendMode::Multiply => blended_over_uncovered([0.2, 0.2, 0.15]),
        BlendMode::Hue => {
            let shift = backdrop_luma - (0.2627 * 0.5 + 0.678 / 6.0);
            blended_over_uncovered([0.5 + shift, 1.0 / 6.0 + shift, shift])
        }
        BlendMode::Saturation => {
            let shift = backdrop_luma - (0.678 * 0.3 + 0.0593 * 0.6);
            blended_over_uncovered([shift, 0.3 + shift, 0.6 + shift])
        }
        BlendMode::Color => blended_over_uncovered(
            [0.8, 0.4, 0.2].map(|channel| channel + backdrop_luma - source_luma),
        ),
        BlendMode::Luminosity => blended_over_uncovered(
            [0.25, 0.5, 0.75].map(|channel| channel + source_luma - backdrop_luma),
        ),
    }
}

#[test]
fn each_blend_mode_gives_the_w3c_compositing_result_for_a_half_transparent_source_over_an_80_percent_backdrop()
-> Result<(), DrawError> {
    let src = WorkingPixel::new([0.4, 0.2, 0.1, 0.5])?;
    let dst = WorkingPixel::new([0.2, 0.4, 0.6, 0.8])?;
    for mode in BlendMode::ALL {
        let expected = WorkingPixel::new(w3c_result_for_the_half_transparent_pair(mode))?;
        let drawn = mode.apply_full(src, dst);
        assert!(
            largest_difference(drawn, expected) < 1e-12,
            "{mode:?}: {drawn:?}"
        );
    }
    Ok(())
}

#[test]
fn oklch_color_converted_to_linear_rec2020_and_back_is_unchanged() -> Result<(), DrawError> {
    let oklch = OklchColor::new(0.65, 0.14, 145.0)?;
    let back = LinearRec2020::from_oklch(oklch).to_oklch();
    assert!((back.lightness() - oklch.lightness()).abs() < 1e-6);
    assert!((back.chroma() - oklch.chroma()).abs() < 1e-6);
    assert!((back.hue_degrees() - oklch.hue_degrees()).abs() < 1e-4);
    Ok(())
}

#[test]
fn narrow_f64_to_f32_fails_on_overflow() -> Result<(), DrawError> {
    assert!((narrow_f64_to_f32(0.25)? - 0.25).abs() < f32::EPSILON);
    assert_eq!(narrow_f64_to_f32(f64::from(f32::MAX))?, f32::MAX);
    assert!(matches!(
        narrow_f64_to_f32(1e300),
        Err(ScalarError::NarrowingOverflow { .. })
    ));
    assert!(matches!(
        narrow_f64_to_f32(-3.5e38),
        Err(ScalarError::NarrowingOverflow { .. })
    ));
    Ok(())
}

#[test]
fn narrow_f64_to_f32_rounds_halfway_values_to_the_even_neighbour() -> Result<(), DrawError> {
    let ulp_below_f32 = f64::from(f32::EPSILON) / 2.0;
    assert_eq!(
        narrow_f64_to_f32(1.0 + ulp_below_f32)?.to_bits(),
        0x3f80_0000
    );
    assert_eq!(
        narrow_f64_to_f32(1.0 + 3.0 * ulp_below_f32)?.to_bits(),
        0x3f80_0002
    );
    assert_eq!(
        narrow_f64_to_f32(-1.0 - 3.0 * ulp_below_f32)?.to_bits(),
        0xbf80_0002
    );
    assert_eq!(narrow_f64_to_f32(1e-45)?.to_bits(), 1);
    assert_eq!(narrow_f64_to_f32(1e-46)?.to_bits(), 0);
    Ok(())
}

#[test]
fn pixel_rect_pixel_range_and_covered_pixels_handle_boundaries_and_subpixels()
-> Result<(), DrawError> {
    let extent = PixelExtent::new(100, 50)?;
    let cases = [
        (PixelRect::from_edges(5.0, 5.0, 5.0, 10.0)?, None),
        (PixelRect::from_edges(5.0, 10.0, 10.0, 10.0)?, None),
        (PixelRect::from_edges(-10.0, -10.0, -1.0, -1.0)?, None),
        (PixelRect::from_edges(-10.0, 0.0, 0.0, 10.0)?, None),
        (PixelRect::from_edges(100.0, 0.0, 120.0, 10.0)?, None),
        (PixelRect::from_edges(0.0, 50.0, 10.0, 70.0)?, None),
        (
            PixelRect::from_edges(-0.0, -0.0, 1.0, 1.0)?,
            Some(PixelRange {
                columns: 0..1,
                rows: 0..1,
            }),
        ),
        (
            PixelRect::from_edges(-5.5, -2.25, 0.0001, 3.0)?,
            Some(PixelRange {
                columns: 0..1,
                rows: 0..3,
            }),
        ),
        (
            PixelRect::from_edges(0.0001, 0.0001, 0.0002, 0.0002)?,
            Some(PixelRange {
                columns: 0..1,
                rows: 0..1,
            }),
        ),
        (
            PixelRect::from_edges(2.0, 3.0, 5.0, 7.0)?,
            Some(PixelRange {
                columns: 2..5,
                rows: 3..7,
            }),
        ),
        (
            PixelRect::from_edges(99.9999, 49.9999, 120.0, 80.0)?,
            Some(PixelRange {
                columns: 99..100,
                rows: 49..50,
            }),
        ),
        (
            PixelRect::from_edges(99.9999, 0.0, 99.999_99, 0.0001)?,
            Some(PixelRange {
                columns: 99..100,
                rows: 0..1,
            }),
        ),
        (
            PixelRect::from_edges(-10.0, -10.0, 200.0, 200.0)?,
            Some(extent.pixel_range()),
        ),
    ];
    for (rect, expected) in cases {
        assert_eq!(rect.pixel_range(extent), expected, "{rect:?}");
    }

    let largest = PixelExtent::LARGEST;
    let width = f64::from(largest.width());
    let height = f64::from(largest.height());
    let far_corner = PixelRect::from_edges(width - 0.0001, height - 0.0001, width + 5.0, height)?;
    assert_eq!(
        far_corner.pixel_range(largest),
        Some(PixelRange {
            columns: (largest.width() - 1)..largest.width(),
            rows: (largest.height() - 1)..largest.height(),
        })
    );

    let near_u32_max = f64::from(u32::MAX);
    let large_rect = PixelRect::from_edges(-3.25, 0.0001, near_u32_max - 0.25, near_u32_max)?;
    assert_eq!(
        large_rect.covered_pixels(),
        PixelRect::from_edges(-4.0, 0.0, near_u32_max, near_u32_max)?
    );
    Ok(())
}
