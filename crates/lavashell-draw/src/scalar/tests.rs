// SPDX-License-Identifier: GPL-3.0-only
use super::{
    NonNegativeScalar, PositiveScalar, ScalarError, UnitInterval, whole_number_at_or_below,
};
use crate::DrawError;
use crate::geometry::{
    LARGEST_FRAMEBUFFER_PX, LARGEST_PIXEL_COORDINATE, pixel_at_or_above, pixel_at_or_below,
};

#[test]
fn a_bounded_scalar_that_is_no_finite_number_fails_as_not_finite_before_its_bound() {
    for value in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
        assert!(matches!(
            NonNegativeScalar::new(value),
            Err(DrawError::Scalar(ScalarError::NotFinite(_)))
        ));
        assert!(matches!(
            PositiveScalar::new(value),
            Err(DrawError::Scalar(ScalarError::NotFinite(_)))
        ));
        assert!(matches!(
            UnitInterval::new(value),
            Err(DrawError::Scalar(ScalarError::NotFinite(_)))
        ));
    }
    assert!(matches!(
        NonNegativeScalar::new(-1.0),
        Err(DrawError::NotNonNegative(_))
    ));
    assert!(matches!(
        PositiveScalar::new(0.0),
        Err(DrawError::NotPositive(_))
    ));
    assert!(matches!(
        UnitInterval::new(1.5),
        Err(DrawError::OutsideUnitInterval(_))
    ));
}

#[test]
fn the_whole_number_at_or_below_a_value_is_the_largest_whole_number_not_above_it() {
    let below_one = f64::from_bits(1.0_f64.to_bits() - 1);
    let largest = f64::from(u32::MAX);
    let just_below_u32_overflow = f64::from_bits((largest + 1.0).to_bits() - 1);
    for (value, largest_allowed, expected) in [
        (0.0, 0, Some(0)),
        (-0.0, 0, Some(0)),
        (below_one, 0, Some(0)),
        (1.0, 0, None),
        (0.0, 255, Some(0)),
        (-0.0, 255, Some(0)),
        (0.0001, 255, Some(0)),
        (below_one, 255, Some(0)),
        (1.0, 255, Some(1)),
        (127.5, 255, Some(127)),
        (255.0, 255, Some(255)),
        (255.75, 255, Some(255)),
        (256.0, 255, None),
        (-f64::MIN_POSITIVE, 255, None),
        (-0.25, 255, None),
        (-1.0, 255, None),
        (f64::NAN, 255, None),
        (f64::INFINITY, 255, None),
        (f64::NEG_INFINITY, 255, None),
        (largest, u32::MAX, Some(u32::MAX)),
        (largest + 0.5, u32::MAX, Some(u32::MAX)),
        (just_below_u32_overflow, u32::MAX, Some(u32::MAX)),
        (largest - 0.5, u32::MAX, Some(u32::MAX - 1)),
        (largest + 1.0, u32::MAX, None),
    ] {
        assert_eq!(
            whole_number_at_or_below(value, largest_allowed),
            expected,
            "{value} at most {largest_allowed}"
        );
    }
}

#[test]
fn signed_pixel_bounds_cover_the_f32_shader_coordinate_range_beyond_the_framebuffer_extent()
-> Result<(), DrawError> {
    let past_extent = f64::from(LARGEST_FRAMEBUFFER_PX) + 10_000.0;
    let bound = LARGEST_PIXEL_COORDINATE.cast_signed();
    assert!(bound > 0);
    let bound_f64 = f64::from(bound);
    for (value, below, above) in [
        (0.0, 0, 0),
        (-0.0, 0, 0),
        (-1e-20, -1, 0),
        (1e-20, 0, 1),
        (-past_extent - 0.25, -26_385, -26_384),
        (past_extent + 0.25, 26_384, 26_385),
        (-500_000.25, -500_001, -500_000),
        (500_000.25, 500_000, 500_001),
        (-bound_f64, -bound, -bound),
        (bound_f64, bound, bound),
    ] {
        assert_eq!(pixel_at_or_below(value)?, below, "floor {value}");
        assert_eq!(pixel_at_or_above(value)?, above, "ceil {value}");
    }
    for outside in [
        -bound_f64 - 1.0,
        bound_f64 + 1.0,
        f64::from(i32::MIN),
        f64::from(i32::MAX),
        f64::NAN,
        f64::INFINITY,
        f64::NEG_INFINITY,
    ] {
        assert!(matches!(
            pixel_at_or_below(outside),
            Err(DrawError::GeometryOverflow)
        ));
        assert!(matches!(
            pixel_at_or_above(outside),
            Err(DrawError::GeometryOverflow)
        ));
    }
    Ok(())
}
