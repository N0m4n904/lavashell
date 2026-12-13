// SPDX-License-Identifier: GPL-3.0-only
use super::{
    GradientExtend, GradientKind, GradientSpec, GradientStop, GradientStops, SweepDirection,
};
use crate::DrawError;
use crate::color::{
    ColorPrimaries, HuePath, InterpolationSpace, LinearRec2020, OklchColor, WorkingColor,
    WorkingPixel, srgb_to_linear,
};
use crate::geometry::VectorPoint;
use crate::scalar::{FiniteScalar, NonNegativeScalar, PositiveScalar, UnitInterval};
use std::f64::consts::PI;

fn largest_difference(a: WorkingPixel, b: WorkingPixel) -> f64 {
    (a.channels().into_iter())
        .zip(b.channels())
        .fold(0.0_f64, |largest, (a, b)| largest.max((a - b).abs()))
}

fn point(x: f64, y: f64) -> Result<VectorPoint, DrawError> {
    Ok(VectorPoint::new(x, y)?)
}

fn opaque(rgb: LinearRec2020) -> WorkingColor {
    WorkingColor::new(rgb, UnitInterval::ONE)
}

fn oklch(lightness: f64, chroma: f64, hue: f64) -> Result<WorkingColor, DrawError> {
    Ok(opaque(LinearRec2020::from_oklch(OklchColor::new(
        lightness, chroma, hue,
    )?)))
}

fn horizontal(length: f64) -> Result<GradientKind, DrawError> {
    Ok(GradientKind::Linear {
        start: point(0.0, 0.0)?,
        end: point(length, 0.0)?,
    })
}

fn from_to(
    kind: GradientKind,
    (start, end): (WorkingColor, WorkingColor),
    extend: GradientExtend,
    interpolation: InterpolationSpace,
) -> Result<GradientSpec, DrawError> {
    let stops = GradientStops::new(
        GradientStop::new(UnitInterval::ZERO, start),
        vec![GradientStop::new(UnitInterval::ONE, end)],
    )?;
    GradientSpec::new(kind, stops, extend, interpolation)
}

fn black_to_white(kind: GradientKind, extend: GradientExtend) -> Result<GradientSpec, DrawError> {
    let (black, white) = (
        opaque(LinearRec2020::BLACK),
        opaque(LinearRec2020::new(1.0, 1.0, 1.0)?),
    );
    from_to(
        kind,
        (black, white),
        extend,
        InterpolationSpace::LinearRec2020,
    )
}

fn gray(level: f64) -> Result<WorkingPixel, DrawError> {
    Ok(WorkingPixel::new([level, level, level, 1.0])?)
}

#[test]
fn gradient_with_equal_stops_has_a_hard_step() -> Result<(), DrawError> {
    let red = WorkingColor::from_srgb_u8(255, 0, 0, 255);
    let blue = WorkingColor::from_srgb_u8(0, 0, 255, 255);
    let stop = |position: f64, color| {
        Ok::<_, DrawError>(GradientStop::new(UnitInterval::new(position)?, color))
    };
    let stops = GradientStops::new(
        stop(0.0, red)?,
        vec![stop(0.5, red)?, stop(0.5, blue)?, stop(1.0, blue)?],
    )?;
    let spec = GradientSpec::new(
        horizontal(100.0)?,
        stops,
        GradientExtend::Clamp,
        InterpolationSpace::Oklch(HuePath::Shorter),
    )?;
    assert!(largest_difference(spec.evaluate_at(49.99, 3.0), red.to_premultiplied()) < 1e-6);
    assert!(largest_difference(spec.evaluate_at(50.0, 3.0), blue.to_premultiplied()) < 1e-6);
    assert!(largest_difference(spec.evaluate_at(50.01, 3.0), blue.to_premultiplied()) < 1e-6);
    Ok(())
}

#[test]
fn gradient_midpoint_in_each_interpolation_space_is_the_mean_in_that_space_within_1e_6()
-> Result<(), DrawError> {
    let (red, blue) = (
        WorkingColor::from_srgb_u8(255, 0, 0, 255),
        WorkingColor::from_srgb_u8(0, 0, 255, 255),
    );
    let half_encoded = srgb_to_linear(0.5);
    let srgb_mean = ColorPrimaries::Srgb
        .to_primaries(ColorPrimaries::Rec2020)
        .mul_vec([half_encoded, 0.0, half_encoded]);
    let linear_mean = red.to_premultiplied().lerp(blue.to_premultiplied(), 0.5);
    let (warm, green) = (oklch(0.6, 0.1, 0.0)?, oklch(0.8, 0.1, 90.0)?);
    let oklab_mean = oklch(0.7, 0.05 * std::f64::consts::SQRT_2, 45.0)?;
    let cases = [
        ((red, blue), InterpolationSpace::LinearRec2020, linear_mean),
        (
            (red, blue),
            InterpolationSpace::Srgb,
            WorkingPixel::new([srgb_mean[0], srgb_mean[1], srgb_mean[2], 1.0])?,
        ),
        (
            (warm, green),
            InterpolationSpace::Oklab,
            oklab_mean.to_premultiplied(),
        ),
        (
            (warm, green),
            InterpolationSpace::Oklch(HuePath::Shorter),
            oklch(0.7, 0.1, 45.0)?.to_premultiplied(),
        ),
        (
            (warm, green),
            InterpolationSpace::Oklch(HuePath::Longer),
            oklch(0.7, 0.1, 225.0)?.to_premultiplied(),
        ),
        (
            (warm, green),
            InterpolationSpace::Oklch(HuePath::Increasing),
            oklch(0.7, 0.1, 45.0)?.to_premultiplied(),
        ),
        (
            (warm, green),
            InterpolationSpace::Oklch(HuePath::Decreasing),
            oklch(0.7, 0.1, 225.0)?.to_premultiplied(),
        ),
        (
            (green, warm),
            InterpolationSpace::Oklch(HuePath::Increasing),
            oklch(0.7, 0.1, 225.0)?.to_premultiplied(),
        ),
        (
            (green, warm),
            InterpolationSpace::Oklch(HuePath::Decreasing),
            oklch(0.7, 0.1, 45.0)?.to_premultiplied(),
        ),
    ];
    for (colors, space, expected) in cases {
        let midpoint =
            from_to(horizontal(10.0)?, colors, GradientExtend::Clamp, space)?.evaluate_at(5.0, 0.0);
        assert!(
            largest_difference(midpoint, expected) < 1e-6,
            "{space:?}: {midpoint:?}"
        );
    }
    Ok(())
}

#[test]
fn srgb_interpolation_extends_past_the_unit_range_without_clamping() -> Result<(), DrawError> {
    let bright = opaque(LinearRec2020::new(4.0, 4.0, 4.0)?);
    let spec = from_to(
        horizontal(10.0)?,
        (bright, bright),
        GradientExtend::Clamp,
        InterpolationSpace::Srgb,
    )?;
    assert!(largest_difference(spec.evaluate_at(5.0, 0.0), gray(4.0)?) < 1e-9);
    Ok(())
}

#[test]
fn radial_sweep_and_conical_gradients_place_the_midpoint_where_their_geometry_says()
-> Result<(), DrawError> {
    let center = point(0.0, 0.0)?;
    let half_turn = PositiveScalar::new(PI)?;
    let sweep = |direction| GradientKind::Sweep {
        center,
        start_angle: FiniteScalar::ZERO,
        span: half_turn,
        direction,
    };
    let cases = [
        (
            GradientKind::Radial {
                center,
                radius: PositiveScalar::new(10.0)?,
            },
            (3.0, 4.0),
            0.5,
        ),
        (sweep(SweepDirection::Clockwise), (0.0, 1.0), 0.5),
        (sweep(SweepDirection::Counterclockwise), (0.0, -1.0), 0.5),
        (sweep(SweepDirection::Counterclockwise), (0.0, 1.0), 1.0),
        (
            GradientKind::TwoPointConical {
                start_center: center,
                start_radius: NonNegativeScalar::new(5.0)?,
                end_center: point(10.0, 0.0)?,
                end_radius: NonNegativeScalar::new(5.0)?,
            },
            (5.0, 3.0),
            0.9,
        ),
    ];
    for (kind, (x, y), level) in cases {
        let drawn = black_to_white(kind, GradientExtend::Clamp)?.evaluate_at(x, y);
        assert!(
            largest_difference(drawn, gray(level)?) < 1e-9,
            "{kind:?} at ({x}, {y}): {drawn:?}"
        );
    }
    Ok(())
}

#[test]
fn each_extend_mode_maps_positions_before_and_after_the_gradient() -> Result<(), DrawError> {
    let cases = [
        (GradientExtend::Clamp, Some(0.0), Some(1.0)),
        (GradientExtend::Repeat, Some(0.75), Some(0.25)),
        (GradientExtend::Mirror, Some(0.25), Some(0.75)),
        (GradientExtend::Decal, None, None),
    ];
    for (extend, before, after) in cases {
        let spec = black_to_white(horizontal(10.0)?, extend)?;
        for (x, level) in [(-2.5, before), (12.5, after)] {
            let expected = level.map_or(Ok(WorkingPixel::TRANSPARENT), gray)?;
            let drawn = spec.evaluate_at(x, 0.0);
            assert!(
                largest_difference(drawn, expected) < 1e-9,
                "{extend:?} at {x}: {drawn:?}"
            );
        }
    }
    Ok(())
}

#[test]
fn linear_gradient_refuses_ends_closer_than_a_normal_squared_length() -> Result<(), DrawError> {
    let kind = GradientKind::Linear {
        start: point(0.0, 0.0)?,
        end: point(1e-170, 0.0)?,
    };
    assert!(matches!(
        black_to_white(kind, GradientExtend::Clamp),
        Err(DrawError::CoincidentLinearGradientEnds)
    ));
    Ok(())
}

#[test]
fn stays_in_srgb_gamut_caches_results_across_interpolations_and_clones() -> Result<(), DrawError> {
    let red = WorkingColor::from_srgb_u8(255, 0, 0, 180);
    let blue = WorkingColor::from_srgb_u8(0, 0, 255, 180);
    let gray_low = WorkingColor::from_srgb_u8(40, 40, 40, 200);
    let gray_high = WorkingColor::from_srgb_u8(220, 220, 220, 200);
    let vivid = GradientStops::new(
        GradientStop::new(UnitInterval::ZERO, red),
        vec![GradientStop::new(UnitInterval::ONE, blue)],
    )?;
    let neutral = GradientStops::new(
        GradientStop::new(UnitInterval::ZERO, gray_low),
        vec![GradientStop::new(UnitInterval::ONE, gray_high)],
    )?;
    let vivid_unprimed = vivid.clone();

    let longer = InterpolationSpace::Oklch(HuePath::Longer);
    let longer_slot = super::interpolation_cache_slot(longer);
    let oklab_slot = super::interpolation_cache_slot(InterpolationSpace::Oklab);
    assert_eq!(vivid.srgb_gamut.0[longer_slot].get(), None);
    assert_eq!(vivid.srgb_gamut.0[oklab_slot].get(), None);

    assert!(vivid.all_in_srgb_gamut());
    assert!(!vivid.all_opaque());
    assert!(!vivid.stays_in_srgb_gamut(longer));
    assert_eq!(vivid.srgb_gamut.0[longer_slot].get(), Some(&false));
    assert_eq!(vivid.srgb_gamut.0[oklab_slot].get(), None);
    assert!(!vivid.stays_in_srgb_gamut(longer));
    assert!(vivid.stays_in_srgb_gamut(InterpolationSpace::Srgb));
    assert!(vivid.stays_in_srgb_gamut(InterpolationSpace::LinearRec2020));
    assert_eq!(vivid, vivid_unprimed);

    let vivid_cloned = vivid.clone();
    assert_eq!(vivid_cloned.srgb_gamut.0[longer_slot].get(), Some(&false));
    assert_eq!(vivid_cloned.srgb_gamut.0[oklab_slot].get(), None);
    assert_eq!(vivid_unprimed.srgb_gamut.0[longer_slot].get(), None);

    for (expected_slot, space) in InterpolationSpace::ALL.into_iter().enumerate() {
        assert_eq!(super::interpolation_cache_slot(space), expected_slot);
        assert_eq!(
            vivid.stays_in_srgb_gamut(space),
            vivid_cloned.stays_in_srgb_gamut(space),
            "{space:?}"
        );
        assert_eq!(
            vivid.stays_in_srgb_gamut(space),
            vivid_unprimed.stays_in_srgb_gamut(space),
            "{space:?}"
        );
        assert_eq!(
            vivid.srgb_gamut.0[expected_slot].get(),
            Some(&vivid.stays_in_srgb_gamut(space)),
            "{space:?}"
        );
        assert!(neutral.stays_in_srgb_gamut(space), "{space:?}");
    }
    Ok(())
}

#[test]
fn gradient_stops_hash_and_eq_treat_negative_and_positive_zero_identically() -> Result<(), DrawError>
{
    use std::hash::{DefaultHasher, Hash, Hasher};

    let positive = GradientStops::new(
        GradientStop::new(
            UnitInterval::ZERO,
            WorkingColor::new(LinearRec2020::new(0.0, 0.25, 0.0)?, UnitInterval::ONE),
        ),
        vec![GradientStop::new(
            UnitInterval::ONE,
            WorkingColor::new(LinearRec2020::new(0.5, 0.0, 0.75)?, UnitInterval::ONE),
        )],
    )?;
    let negative = GradientStops::new(
        GradientStop::new(
            UnitInterval::ZERO,
            WorkingColor::new(LinearRec2020::new(-0.0, 0.25, -0.0)?, UnitInterval::ONE),
        ),
        vec![GradientStop::new(
            UnitInterval::ONE,
            WorkingColor::new(LinearRec2020::new(0.5, -0.0, 0.75)?, UnitInterval::ONE),
        )],
    )?;
    assert_eq!(positive, negative);
    let hash_of = |stops: &GradientStops| {
        let mut hasher = DefaultHasher::new();
        stops.hash(&mut hasher);
        hasher.finish()
    };
    assert_eq!(hash_of(&positive), hash_of(&negative));
    Ok(())
}
