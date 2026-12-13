// SPDX-License-Identifier: GPL-3.0-only
use crate::DrawError;
use lavashell_error_chain::next_step::{NamesNextStep, NextStep};

#[derive(Clone, Copy, Debug, PartialEq, thiserror::Error)]
pub enum ScalarError {
    #[error("value {0} is not finite")]
    NotFinite(f64),
    #[error("value {value} overflows f32")]
    NarrowingOverflow { value: f64 },
    #[error("value {value} overflows a 16-bit float")]
    HalfFloatOverflow { value: f64 },
}

impl NamesNextStep for ScalarError {
    fn next_step(&self) -> NextStep {
        NextStep::ChangeTheScene
    }
}

#[derive(Clone, Copy, Debug, PartialEq, PartialOrd)]
pub struct FiniteScalar(f64);

impl FiniteScalar {
    pub const ZERO: Self = Self(0.0);

    pub fn new(value: f64) -> Result<Self, DrawError> {
        if value.is_finite() {
            Ok(Self(value))
        } else {
            Err(ScalarError::NotFinite(value).into())
        }
    }

    #[must_use]
    pub const fn get(self) -> f64 {
        self.0
    }
}

#[derive(Clone, Copy, Debug, PartialEq, PartialOrd)]
pub struct NonNegativeScalar(f64);

impl NonNegativeScalar {
    pub const ZERO: Self = Self(0.0);

    pub fn new(value: f64) -> Result<Self, DrawError> {
        let value = FiniteScalar::new(value)?.get();
        if value >= 0.0 {
            Ok(Self(value.abs()))
        } else {
            Err(DrawError::NotNonNegative(value))
        }
    }

    #[must_use]
    pub const fn get(self) -> f64 {
        self.0
    }
}

#[derive(Clone, Copy, Debug, PartialEq, PartialOrd)]
pub struct PositiveScalar(f64);

impl PositiveScalar {
    pub const ONE: Self = Self(1.0);

    pub(crate) const fn known(value: f64) -> Self {
        assert!(value > 0.0 && value < f64::INFINITY);
        Self(value)
    }

    pub fn new(value: f64) -> Result<Self, DrawError> {
        let value = FiniteScalar::new(value)?.get();
        if value > 0.0 {
            Ok(Self(value))
        } else {
            Err(DrawError::NotPositive(value))
        }
    }

    #[must_use]
    pub const fn get(self) -> f64 {
        self.0
    }
}

#[derive(Clone, Copy, Debug, PartialEq, PartialOrd)]
pub struct UnitInterval(f64);

impl UnitInterval {
    pub const ZERO: Self = Self(0.0);
    pub const ONE: Self = Self(1.0);

    pub fn new(value: f64) -> Result<Self, DrawError> {
        let value = FiniteScalar::new(value)?.get();
        if (0.0..=1.0).contains(&value) {
            Ok(Self(value.abs()))
        } else {
            Err(DrawError::OutsideUnitInterval(value))
        }
    }

    #[must_use]
    pub const fn get(self) -> f64 {
        self.0
    }

    pub fn clamped(value: f64) -> Result<Self, DrawError> {
        Self::new(FiniteScalar::new(value)?.get().clamp(0.0, 1.0))
    }

    #[must_use]
    pub fn from_byte(value: u8) -> Self {
        Self(f64::from(value) / f64::from(u8::MAX))
    }
}

pub(crate) fn require_finite<const COUNT: usize>(values: [f64; COUNT]) -> Result<(), ScalarError> {
    values
        .into_iter()
        .find(|value| !value.is_finite())
        .map_or(Ok(()), |value| Err(ScalarError::NotFinite(value)))
}

pub(crate) const SMALLEST_F64_STEPPING_BY_ONE: f64 = 4_503_599_627_370_496.0;

#[must_use]
pub fn whole_number_at_or_below(value: f64, largest: u32) -> Option<u32> {
    let floored = value.floor();
    if !(0.0..=f64::from(largest)).contains(&floored) {
        return None;
    }
    let aligned = floored + SMALLEST_F64_STEPPING_BY_ONE;
    u32::try_from(aligned.to_bits() & u64::from(u32::MAX)).ok()
}

const F64_FRACTION_BITS: u32 = f64::MANTISSA_DIGITS - 1;
const F32_FRACTION_BITS: u32 = f32::MANTISSA_DIGITS - 1;
const F64_EXPONENT_MASK: u64 = 0x7ff;
const F32_INFINITY_BITS: u32 = 0x7f80_0000;

pub fn narrow_f64_to_f32(value: f64) -> Result<f32, ScalarError> {
    if !value.is_finite() {
        return Err(ScalarError::NotFinite(value));
    }
    let bits = value.to_bits();
    let sign = u32::from(value.is_sign_negative()) << 31;
    let biased = ((bits >> F64_FRACTION_BITS) & F64_EXPONENT_MASK).cast_signed();
    if biased == 0 {
        return Ok(f32::from_bits(sign));
    }
    let exponent = biased - (i64::from(f64::MAX_EXP) - 1);
    let significand = (bits & ((1 << F64_FRACTION_BITS) - 1)) | (1 << F64_FRACTION_BITS);
    let subnormal_shift = (i64::from(f32::MIN_EXP) - 1 - exponent).max(0);
    let shift = i64::from(F64_FRACTION_BITS - F32_FRACTION_BITS) + subnormal_shift;
    let kept = match u32::try_from(shift) {
        Ok(shift) if shift < u64::BITS => round_half_to_even(significand, shift),
        Ok(_) | Err(_) => 0,
    };
    let narrowed = if subnormal_shift > 0 {
        Some(kept)
    } else {
        u64::try_from(exponent + i64::from(f32::MAX_EXP) - 2)
            .ok()
            .map(|field| (field << F32_FRACTION_BITS) + kept)
    };
    narrowed
        .and_then(|narrowed| u32::try_from(narrowed).ok())
        .filter(|&narrowed| narrowed < F32_INFINITY_BITS)
        .map(|narrowed| f32::from_bits(sign | narrowed))
        .ok_or(ScalarError::NarrowingOverflow { value })
}

fn round_half_to_even(significand: u64, shift: u32) -> u64 {
    let kept = significand >> shift;
    let dropped = significand & ((1 << shift) - 1);
    let half = 1 << (shift - 1);
    if dropped > half || (dropped == half && kept % 2 == 1) {
        kept + 1
    } else {
        kept
    }
}

#[cfg(target_pointer_width = "64")]
#[must_use]
pub const fn widen_u32_to_usize(value: u32) -> usize {
    let [b0, b1, b2, b3] = value.to_le_bytes();
    usize::from_le_bytes([b0, b1, b2, b3, 0, 0, 0, 0])
}

#[cfg(target_pointer_width = "32")]
#[must_use]
pub const fn widen_u32_to_usize(value: u32) -> usize {
    usize::from_le_bytes(value.to_le_bytes())
}

pub(crate) const fn canonical_bits(value: f64) -> u64 {
    (value + 0.0).to_bits()
}

#[cfg(test)]
mod tests;
