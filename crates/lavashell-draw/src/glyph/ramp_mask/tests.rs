// SPDX-License-Identifier: GPL-3.0-only
use super::*;
use crate::color::{ColorPrimaries, HuePath, LinearRec2020, OklchColor, WorkingColor};
use crate::geometry::VectorPoint;
use crate::gradient::{GradientExtend, GradientKind, GradientSpec, GradientStop};
use crate::scalar::UnitInterval;

fn rec2020_ramp(
    stops: &GradientStops,
    interpolation: InterpolationSpace,
) -> Option<RampMaskSpec<'_>> {
    RampMaskSpec::of_encoding(stops, interpolation, RampEncoding::LinearRec2020F16)
}

fn two_stops() -> Result<GradientStops, DrawError> {
    GradientStops::new(
        GradientStop::new(
            UnitInterval::ZERO,
            WorkingColor::from_srgb_u8(240, 80, 30, 220),
        ),
        vec![GradientStop::new(
            UnitInterval::ONE,
            WorkingColor::from_srgb_u8(30, 140, 250, 180),
        )],
    )
}

#[test]
fn identical_stop_palettes_produce_one_ramp_key_and_distinct_spaces_differ() -> Result<(), DrawError>
{
    let stops = two_stops()?;
    let first = rec2020_ramp(&stops, InterpolationSpace::Oklab);
    let second = rec2020_ramp(&stops, InterpolationSpace::Oklab);
    let srgb = rec2020_ramp(&stops, InterpolationSpace::Srgb);
    assert!(first.is_some());
    assert_eq!(
        first.as_ref().map(RampMaskSpec::key),
        second.as_ref().map(RampMaskSpec::key)
    );
    assert_ne!(
        first.as_ref().map(RampMaskSpec::key),
        srgb.as_ref().map(RampMaskSpec::key)
    );
    Ok(())
}

#[test]
fn single_stop_hard_stop_narrow_gap_kink_and_hdr_overshoot_are_rejected() -> Result<(), DrawError> {
    let single = GradientStops::new(
        GradientStop::new(
            UnitInterval::ZERO,
            WorkingColor::from_srgb_u8(20, 40, 60, 255),
        ),
        Vec::new(),
    )?;
    assert!(rec2020_ramp(&single, InterpolationSpace::LinearRec2020).is_none());

    let red = WorkingColor::from_srgb_u8(255, 0, 0, 255);
    let yellow = WorkingColor::from_srgb_u8(245, 210, 60, 200);
    let blue = WorkingColor::from_srgb_u8(0, 0, 255, 255);

    let hard_stops = GradientStops::new(
        GradientStop::new(UnitInterval::ZERO, red),
        vec![
            GradientStop::new(UnitInterval::new(0.5)?, red),
            GradientStop::new(UnitInterval::new(0.5)?, blue),
            GradientStop::new(UnitInterval::ONE, blue),
        ],
    )?;
    let Some(hard_ramp) = rec2020_ramp(&hard_stops, InterpolationSpace::LinearRec2020) else {
        return Err(DrawError::GeometryOverflow);
    };
    assert!(hard_ramp.rasterize()?.is_none());

    let narrow_stops = GradientStops::new(
        GradientStop::new(UnitInterval::ZERO, red),
        vec![
            GradientStop::new(UnitInterval::new(0.5)?, red),
            GradientStop::new(UnitInterval::new(0.51)?, blue),
            GradientStop::new(UnitInterval::ONE, blue),
        ],
    )?;
    let Some(narrow_ramp) = rec2020_ramp(&narrow_stops, InterpolationSpace::LinearRec2020) else {
        return Err(DrawError::GeometryOverflow);
    };
    assert!(narrow_ramp.rasterize()?.is_none());

    let kinked_stops = GradientStops::new(
        GradientStop::new(UnitInterval::ZERO, red),
        vec![
            GradientStop::new(UnitInterval::new(0.45)?, yellow),
            GradientStop::new(UnitInterval::ONE, blue),
        ],
    )?;
    let Some(kinked_ramp) = rec2020_ramp(&kinked_stops, InterpolationSpace::Srgb) else {
        return Err(DrawError::GeometryOverflow);
    };
    assert!(kinked_ramp.rasterize()?.is_none());

    let bright_hdr = WorkingColor::new(LinearRec2020::new(60_000.0, 0.0, 0.0)?, UnitInterval::ONE);
    let opposite_hdr =
        WorkingColor::new(LinearRec2020::new(0.0, 60_000.0, 0.0)?, UnitInterval::ONE);
    let overshoot_stops = GradientStops::new(
        GradientStop::new(UnitInterval::ZERO, bright_hdr),
        vec![GradientStop::new(UnitInterval::ONE, opposite_hdr)],
    )?;
    let Some(overshoot_ramp) =
        rec2020_ramp(&overshoot_stops, InterpolationSpace::Oklch(HuePath::Longer))
    else {
        return Err(DrawError::GeometryOverflow);
    };
    assert!(overshoot_ramp.rasterize()?.is_none());
    Ok(())
}

#[test]
fn rasterized_ramp_matches_gradient_evaluation_across_all_interpolation_spaces()
-> Result<(), DrawError> {
    let stops = two_stops()?;
    for space in InterpolationSpace::ALL {
        let spec = GradientSpec::new(
            GradientKind::Linear {
                start: VectorPoint::new(0.0, 0.0)?,
                end: VectorPoint::new(255.0, 0.0)?,
            },
            stops.clone(),
            GradientExtend::Clamp,
            space,
        )?;
        let Some(ramp) = rec2020_ramp(spec.stops(), spec.interpolation()) else {
            return Err(DrawError::GeometryOverflow);
        };
        let Some(mask) = ramp.rasterize()? else {
            return Err(DrawError::GeometryOverflow);
        };
        assert_eq!(mask.extent(), PixelExtent::new(RAMP_SAMPLES, 1)?);
        assert!(matches!(mask.pixels(), GlyphMaskPixels::Rgba16F(_)));
        for sample in [0_u32, 31, 127, 128, 255] {
            let expected = spec.evaluate_at(f64::from(sample), 0.0).channels();
            let actual = mask.channel_coverage(sample, 0);
            assert!(actual.is_some());
            if let Some(actual) = actual {
                for (expected, actual) in expected.into_iter().zip(actual) {
                    assert!(
                        (expected - actual).abs() <= 1e-3,
                        "space={space:?} sample={sample} expected={expected} actual={actual}"
                    );
                }
            }
        }
    }
    Ok(())
}

#[test]
fn srgb_ramp_encodes_rgba8_srgb_with_distinct_key_and_rejects_out_of_gamut() -> Result<(), DrawError>
{
    let stops = two_stops()?;
    let rec2020_key = RampMaskKey::of_encoding(
        &stops,
        InterpolationSpace::Oklab,
        RampEncoding::LinearRec2020F16,
    );
    let srgb_key =
        RampMaskKey::of_encoding(&stops, InterpolationSpace::Oklab, RampEncoding::SrgbRgba8);
    assert!(rec2020_key.is_some());
    assert!(srgb_key.is_some());
    assert_ne!(rec2020_key, srgb_key);

    let srgb_from_rec2020 = ColorPrimaries::Rec2020.to_primaries(ColorPrimaries::Srgb);
    for space in [
        InterpolationSpace::Srgb,
        InterpolationSpace::Oklab,
        InterpolationSpace::Oklch(HuePath::Shorter),
        InterpolationSpace::LinearRec2020,
    ] {
        let Some(ramp) = RampMaskSpec::of_encoding(&stops, space, RampEncoding::SrgbRgba8) else {
            return Err(DrawError::GeometryOverflow);
        };
        let Some(mask) = ramp.rasterize()? else {
            return Err(DrawError::GeometryOverflow);
        };
        assert_eq!(mask.extent(), PixelExtent::new(RAMP_SAMPLES, 1)?);
        assert!(matches!(mask.pixels(), GlyphMaskPixels::Rgba8Srgb(_)));
        for sample in [0_u32, 64, 127, 192, 255] {
            let t = f64::from(sample) / f64::from(RAMP_SAMPLES - 1);
            let exact = stops.color_at(t, space);
            let expected_rgb = srgb_from_rec2020.mul_vec(exact.color_channels());
            let expected = [
                expected_rgb[0],
                expected_rgb[1],
                expected_rgb[2],
                exact.alpha(),
            ];
            let actual = mask.channel_coverage(sample, 0);
            assert!(actual.is_some());
            if let Some(actual) = actual {
                for (expected, actual) in expected.into_iter().zip(actual) {
                    assert!(
                        (expected - actual).abs() <= 0.01,
                        "space={space:?} sample={sample} expected={expected} actual={actual}"
                    );
                }
            }
        }
    }

    let wide = WorkingColor::new(LinearRec2020::new(1.2, 0.1, 0.1)?, UnitInterval::ONE);
    let wide_stops = GradientStops::new(
        GradientStop::new(UnitInterval::ZERO, wide),
        vec![GradientStop::new(
            UnitInterval::ONE,
            WorkingColor::from_srgb_u8(20, 40, 220, 255),
        )],
    )?;
    assert!(
        RampMaskKey::of_encoding(
            &wide_stops,
            InterpolationSpace::LinearRec2020,
            RampEncoding::SrgbRgba8
        )
        .is_none()
    );
    Ok(())
}

fn rasterize_oklch_srgb(
    from: WorkingColor,
    to: WorkingColor,
    encoding: RampEncoding,
) -> Result<Option<crate::GlyphMask>, DrawError> {
    let stops = GradientStops::new(
        GradientStop::new(UnitInterval::ZERO, from),
        vec![GradientStop::new(UnitInterval::ONE, to)],
    )?;
    let Some(ramp) = RampMaskSpec::of_encoding(
        &stops,
        InterpolationSpace::Oklch(HuePath::Shorter),
        encoding,
    ) else {
        return Ok(None);
    };
    ramp.rasterize()
}

#[test]
fn opaque_oklch_srgb_ramps_clamp_gamut_excursions_while_translucent_excursions_stay_rejected()
-> Result<(), DrawError> {
    let purple = WorkingColor::from_srgb_u8(0xA8, 0x55, 0xF7, 255);
    let sky = WorkingColor::from_srgb_u8(0x38, 0xBD, 0xF8, 255);
    let indigo = WorkingColor::from_srgb_u8(0x63, 0x66, 0xF1, 255);
    let two_stop = GradientStops::new(
        GradientStop::new(UnitInterval::ZERO, purple),
        vec![GradientStop::new(UnitInterval::ONE, sky)],
    )?;
    let three_stop = GradientStops::new(
        GradientStop::new(UnitInterval::ZERO, sky),
        vec![
            GradientStop::new(UnitInterval::new(0.5)?, indigo),
            GradientStop::new(UnitInterval::ONE, purple),
        ],
    )?;

    for stops in [&two_stop, &three_stop] {
        let clamped_ramp = RampMaskSpec::of_encoding(
            stops,
            InterpolationSpace::Oklch(HuePath::Shorter),
            RampEncoding::SrgbRgba8OpaqueClamped,
        )
        .ok_or(DrawError::GeometryOverflow)?;
        let strict_key = RampMaskKey::of_encoding(
            stops,
            InterpolationSpace::Oklch(HuePath::Shorter),
            RampEncoding::SrgbRgba8,
        )
        .ok_or(DrawError::GeometryOverflow)?;
        assert_ne!(clamped_ramp.ramp_key(), &strict_key);
        let mask = clamped_ramp
            .rasterize()?
            .ok_or(DrawError::GeometryOverflow)?;
        assert_eq!(mask.extent(), PixelExtent::new(RAMP_SAMPLES, 1)?);
        assert!(matches!(mask.pixels(), GlyphMaskPixels::Rgba8Srgb(_)));
    }

    assert!(rasterize_oklch_srgb(purple, sky, RampEncoding::SrgbRgba8)?.is_none());

    let translucent_purple = WorkingColor::from_srgb_u8(0xA8, 0x55, 0xF7, 200);
    let translucent_sky = WorkingColor::from_srgb_u8(0x38, 0xBD, 0xF8, 200);
    let translucent_indigo = WorkingColor::from_srgb_u8(0x63, 0x66, 0xF1, 200);
    assert!(
        rasterize_oklch_srgb(
            translucent_purple,
            translucent_sky,
            RampEncoding::SrgbRgba8OpaqueClamped
        )?
        .is_none()
    );
    assert!(
        rasterize_oklch_srgb(translucent_purple, translucent_sky, RampEncoding::SrgbRgba8)?
            .is_none()
    );
    assert!(
        rasterize_oklch_srgb(translucent_sky, translucent_indigo, RampEncoding::SrgbRgba8)?
            .is_some()
    );
    assert!(
        rasterize_oklch_srgb(
            WorkingColor::from_srgb_u8(0, 255, 0, 200),
            WorkingColor::from_srgb_u8(0, 0, 255, 200),
            RampEncoding::SrgbRgba8,
        )?
        .is_none()
    );
    Ok(())
}

#[test]
fn gradient_stops_caches_canonical_stops_and_hashes_consistently_for_equal_palettes()
-> Result<(), DrawError> {
    let stops = two_stops()?;
    let first = RampMaskKey::of_encoding(
        &stops,
        InterpolationSpace::Oklab,
        RampEncoding::LinearRec2020F16,
    )
    .ok_or(DrawError::GeometryOverflow)?;
    let second =
        RampMaskKey::of_encoding(&stops, InterpolationSpace::Srgb, RampEncoding::SrgbRgba8)
            .ok_or(DrawError::GeometryOverflow)?;
    assert!(Arc::ptr_eq(&first.stops, &second.stops));

    let cloned = stops.clone();
    let from_clone = RampMaskKey::of_encoding(
        &cloned,
        InterpolationSpace::Oklab,
        RampEncoding::LinearRec2020F16,
    )
    .ok_or(DrawError::GeometryOverflow)?;
    assert!(Arc::ptr_eq(&first.stops, &from_clone.stops));
    assert_eq!(first, from_clone);
    assert_eq!(first.content_hash, from_clone.content_hash);

    let recreated = two_stops()?;
    let from_recreated = RampMaskKey::of_encoding(
        &recreated,
        InterpolationSpace::Oklab,
        RampEncoding::LinearRec2020F16,
    )
    .ok_or(DrawError::GeometryOverflow)?;
    assert!(!Arc::ptr_eq(&first.stops, &from_recreated.stops));
    assert_eq!(first, from_recreated);
    assert_eq!(first.content_hash, from_recreated.content_hash);
    Ok(())
}

#[test]
fn non_finite_alpha_zero_stop_is_rejected_by_srgb_gamut_and_ramp_encoding() -> Result<(), DrawError>
{
    let non_finite_rgb = LinearRec2020::from_oklch(OklchColor::new(1.0, 1e120, 0.0)?);
    assert!(
        non_finite_rgb
            .channels()
            .iter()
            .any(|channel| !channel.is_finite())
    );
    let transparent_non_finite = WorkingColor::new(non_finite_rgb, UnitInterval::ZERO);
    let stops = GradientStops::new(
        GradientStop::new(UnitInterval::ZERO, transparent_non_finite),
        vec![GradientStop::new(
            UnitInterval::ONE,
            WorkingColor::from_srgb_u8(20, 120, 220, 255),
        )],
    )?;
    assert!(!stops.all_in_srgb_gamut());
    assert!(
        RampMaskKey::of_encoding(
            &stops,
            InterpolationSpace::LinearRec2020,
            RampEncoding::LinearRec2020F16,
        )
        .is_none()
    );
    assert!(
        RampMaskKey::of_encoding(&stops, InterpolationSpace::Srgb, RampEncoding::SrgbRgba8)
            .is_none()
    );
    assert!(
        RampMaskKey::of_encoding(
            &stops,
            InterpolationSpace::Oklab,
            RampEncoding::SrgbRgba8OpaqueClamped,
        )
        .is_none()
    );
    Ok(())
}
