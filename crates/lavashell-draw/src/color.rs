// SPDX-License-Identifier: GPL-3.0-only
use crate::DrawError;
use crate::scalar::{
    NonNegativeScalar, ScalarError, UnitInterval, narrow_f64_to_f32, require_finite,
};
use half::f16;
use std::ops::{Add, AddAssign, Mul};

mod half_float;
mod interpolation;
mod output;
mod primaries;
mod tone_map;
mod transfer;

pub(crate) use half_float::{nearest_f16_bits, write_f16_texels};
pub(crate) use interpolation::interpolate_colors;
pub use interpolation::{ACHROMATIC_CHROMA, HuePath, InterpolationSpace};
pub use output::{
    HLG_A, HLG_B, HLG_C, HLG_PEAK_IN_WORKING_UNITS, HLG_SYSTEM_GAMMA, OutputColorSpace,
    OutputEncoding, OutputFormat, OutputHeadroom, SCRGB_WORKING_SCALE, TransferFunction,
    ordered_dither_offsets,
};
pub use primaries::{ColorPrimaries, GamutMatrix};
pub use tone_map::ToneMapping;
pub use transfer::{
    HDR_REFERENCE_WHITE_NITS, PQ_C1, PQ_C2, PQ_C3, PQ_M1, PQ_M2, PQ_PEAK_IN_WORKING_UNITS,
};

// https://www.itu.int/rec/R-REC-BT.2020
pub const REC2020_LUMA: [f64; 3] = [0.2627, 0.6780, 0.0593];

const WORKING_RANGE: f64 = f16::MAX.to_f64_const();
pub const UNPREMULTIPLIED_ALPHA_FLOOR: f64 = 1e-7;
const SRGB_GAMUT_TOLERANCE: f64 = 1e-4;

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct LinearRec2020 {
    r: f64,
    g: f64,
    b: f64,
}

impl LinearRec2020 {
    pub const BLACK: Self = Self {
        r: 0.0,
        g: 0.0,
        b: 0.0,
    };

    pub fn new(r: f64, g: f64, b: f64) -> Result<Self, DrawError> {
        require_finite([r, g, b])?;
        match [r, g, b]
            .into_iter()
            .find(|channel| channel.abs() > WORKING_RANGE)
        {
            Some(value) => Err(DrawError::OutsideWorkingRange { value }),
            None => Ok(Self { r, g, b }),
        }
    }

    const fn from_channels([r, g, b]: [f64; 3]) -> Self {
        Self { r, g, b }
    }

    #[must_use]
    pub const fn channels(self) -> [f64; 3] {
        [self.r, self.g, self.b]
    }

    fn from_srgb_encoded(encoded: [f64; 3]) -> Self {
        Self::from_srgb_linear(encoded.map(srgb_to_linear))
    }

    fn from_srgb_linear(linear: [f64; 3]) -> Self {
        const SRGB_TO_REC2020: GamutMatrix =
            ColorPrimaries::Srgb.to_primaries(ColorPrimaries::Rec2020);
        Self::from_channels(SRGB_TO_REC2020.mul_vec(linear))
    }

    pub(crate) fn to_srgb_linear(self) -> [f64; 3] {
        const REC2020_TO_SRGB: GamutMatrix =
            ColorPrimaries::Rec2020.to_primaries(ColorPrimaries::Srgb);
        REC2020_TO_SRGB.mul_vec(self.channels())
    }

    #[must_use]
    pub fn to_clamped_srgb_linear(self) -> Option<[f64; 3]> {
        let [r, g, b] = self.to_srgb_linear();
        Some([
            clamp_srgb_unit(r)?,
            clamp_srgb_unit(g)?,
            clamp_srgb_unit(b)?,
        ])
    }

    #[must_use]
    pub fn from_oklch(color: OklchColor) -> Self {
        Self::from_oklab(color.to_oklab())
    }

    fn from_oklab(lab: [f64; 3]) -> Self {
        Self::from_srgb_linear(oklab_to_linear_srgb(lab))
    }

    #[must_use]
    pub fn to_oklab(self) -> [f64; 3] {
        linear_srgb_to_oklab(self.to_srgb_linear())
    }

    #[must_use]
    pub fn to_oklch(self) -> OklchColor {
        let [lightness, axis_a, axis_b] = self.to_oklab();
        OklchColor {
            l: lightness,
            c: libm::hypot(axis_a, axis_b),
            h: libm::atan2(axis_b, axis_a).to_degrees().rem_euclid(360.0),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct OklchColor {
    l: f64,
    c: f64,
    h: f64,
}

impl OklchColor {
    pub fn new(l: f64, c: f64, h: f64) -> Result<Self, DrawError> {
        require_finite([l, h])?;
        let c = NonNegativeScalar::new(c)?.get();
        Ok(Self { l, c, h })
    }

    #[must_use]
    pub const fn lightness(self) -> f64 {
        self.l
    }

    #[must_use]
    pub const fn chroma(self) -> f64 {
        self.c
    }

    #[must_use]
    pub const fn hue_degrees(self) -> f64 {
        self.h
    }

    #[must_use]
    pub fn to_oklab(self) -> [f64; 3] {
        let radians = self.h.to_radians();
        [
            self.l,
            self.c * libm::cos(radians),
            self.c * libm::sin(radians),
        ]
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct WorkingColor {
    rgb: LinearRec2020,
    alpha: UnitInterval,
}

impl WorkingColor {
    pub const TRANSPARENT: Self = Self {
        rgb: LinearRec2020::BLACK,
        alpha: UnitInterval::ZERO,
    };

    #[must_use]
    pub const fn new(rgb: LinearRec2020, alpha: UnitInterval) -> Self {
        Self { rgb, alpha }
    }

    #[must_use]
    pub fn from_srgb_u8(r: u8, g: u8, b: u8, a: u8) -> Self {
        let decoded = TransferFunction::Srgb.decoded_bytes();
        Self {
            rgb: LinearRec2020::from_srgb_linear(
                [r, g, b].map(|channel| decoded[usize::from(channel)]),
            ),
            alpha: UnitInterval::from_byte(a),
        }
    }

    #[must_use]
    pub const fn rgb(self) -> LinearRec2020 {
        self.rgb
    }

    #[must_use]
    pub const fn alpha(self) -> UnitInterval {
        self.alpha
    }

    #[must_use]
    pub fn to_premultiplied(self) -> WorkingPixel {
        let alpha = self.alpha.get();
        let [r, g, b] = self.rgb.channels().map(|channel| channel * alpha);
        WorkingPixel { r, g, b, a: alpha }
    }

    #[must_use]
    pub fn to_srgb_premultiplied(self) -> Option<[f64; 4]> {
        let alpha = self.alpha.get();
        if alpha == 0.0 {
            return self
                .rgb
                .channels()
                .iter()
                .all(|channel| channel.is_finite())
                .then_some([0.0; 4]);
        }
        let [r, g, b] = self.rgb.to_clamped_srgb_linear()?;
        Some([r * alpha, g * alpha, b * alpha, alpha])
    }
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, bytemuck::NoUninit)]
pub struct WorkingPixel {
    r: f64,
    g: f64,
    b: f64,
    a: f64,
}

impl WorkingPixel {
    pub const TRANSPARENT: Self = Self {
        r: 0.0,
        g: 0.0,
        b: 0.0,
        a: 0.0,
    };

    pub fn new(channels: [f64; 4]) -> Result<Self, ScalarError> {
        require_finite(channels)?;
        Ok(Self::from_channels(channels))
    }

    pub(crate) const fn from_channels([r, g, b, a]: [f64; 4]) -> Self {
        Self { r, g, b, a }
    }

    #[must_use]
    pub const fn channels(self) -> [f64; 4] {
        [self.r, self.g, self.b, self.a]
    }

    #[must_use]
    pub const fn color_channels(self) -> [f64; 3] {
        [self.r, self.g, self.b]
    }

    #[must_use]
    pub const fn alpha(self) -> f64 {
        self.a
    }

    pub(crate) fn unpremultiplied(self) -> [f64; 3] {
        let alpha = self.a.clamp(0.0, 1.0);
        if alpha > UNPREMULTIPLIED_ALPHA_FLOOR {
            self.color_channels().map(|channel| channel / alpha)
        } else {
            [0.0; 3]
        }
    }

    pub(crate) fn to_clamped_srgb_channels(self) -> Option<[f64; 4]> {
        let alpha = clamp_srgb_unit(self.a)?;
        let [r, g, b] = LinearRec2020::from_channels(self.color_channels()).to_srgb_linear();
        Some([
            clamp_srgb_bounded(r, alpha)?,
            clamp_srgb_bounded(g, alpha)?,
            clamp_srgb_bounded(b, alpha)?,
            alpha,
        ])
    }

    pub(crate) fn to_saturated_srgb_channels(self) -> Option<[f64; 4]> {
        let alpha = clamp_srgb_unit(self.a)?;
        let [r, g, b] = self.color_channels();
        require_finite([r, g, b]).ok()?;
        let [r, g, b] = LinearRec2020::from_channels([r, g, b])
            .to_srgb_linear()
            .map(|channel| channel.clamp(0.0, 1.0));
        Some([r, g, b, alpha])
    }

    pub(crate) fn premultiplied(straight: [f64; 3], alpha: f64) -> Self {
        let [r, g, b] = straight.map(|channel| channel * alpha);
        Self { r, g, b, a: alpha }
    }

    #[must_use]
    pub fn lerp(self, other: Self, fraction: f64) -> Self {
        self + (other + self * -1.0) * fraction
    }

    pub fn to_f32_array(self) -> Result<[f32; 4], ScalarError> {
        let [r, g, b, a] = self.channels();
        Ok([
            narrow_f64_to_f32(r)?,
            narrow_f64_to_f32(g)?,
            narrow_f64_to_f32(b)?,
            narrow_f64_to_f32(a)?,
        ])
    }
}

impl Add for WorkingPixel {
    type Output = Self;

    fn add(self, other: Self) -> Self {
        Self {
            r: self.r + other.r,
            g: self.g + other.g,
            b: self.b + other.b,
            a: self.a + other.a,
        }
    }
}

impl AddAssign for WorkingPixel {
    fn add_assign(&mut self, other: Self) {
        *self = *self + other;
    }
}

impl Mul<f64> for WorkingPixel {
    type Output = Self;

    fn mul(self, factor: f64) -> Self {
        Self::from_channels(self.channels().map(|channel| channel * factor))
    }
}

fn clamp_srgb_bounded(channel: f64, upper: f64) -> Option<f64> {
    (channel.is_finite()
        && (-SRGB_GAMUT_TOLERANCE..=upper + SRGB_GAMUT_TOLERANCE).contains(&channel))
    .then(|| channel.clamp(0.0, upper))
}

fn clamp_srgb_unit(channel: f64) -> Option<f64> {
    clamp_srgb_bounded(channel, 1.0)
}

pub(crate) const SRGB_LINEAR_SLOPE: f64 = 12.92;

// https://www.w3.org/TR/css-color-4/#color-conversion-code
pub(crate) fn srgb_to_linear(encoded: f64) -> f64 {
    if encoded <= 0.04045 {
        encoded / SRGB_LINEAR_SLOPE
    } else {
        libm::pow((encoded + 0.055) / 1.055, 2.4)
    }
}

// https://www.w3.org/TR/css-color-4/#color-conversion-code
pub(crate) fn linear_to_srgb(linear: f64) -> f64 {
    if linear <= 0.003_130_8 {
        linear * SRGB_LINEAR_SLOPE
    } else {
        1.055 * libm::pow(linear, 1.0 / 2.4) - 0.055
    }
}

// https://bottosson.github.io/posts/oklab/#converting-from-linear-srgb-to-oklab
pub const OKLAB_LMS_FROM_LINEAR_SRGB: [[f64; 3]; 3] = [
    [0.412_221_470_8, 0.536_332_536_3, 0.051_445_992_9],
    [0.211_903_498_2, 0.680_699_545_1, 0.107_396_956_6],
    [0.088_302_461_9, 0.281_718_837_6, 0.629_978_700_5],
];

// https://bottosson.github.io/posts/oklab/#converting-from-linear-srgb-to-oklab
pub const OKLAB_FROM_LMS_ROOTS: [[f64; 3]; 3] = [
    [0.210_454_255_3, 0.793_617_785_0, -0.004_072_046_8],
    [1.977_998_495_1, -2.428_592_205_0, 0.450_593_709_9],
    [0.025_904_037_1, 0.782_771_766_2, -0.808_675_766_0],
];

// https://bottosson.github.io/posts/oklab/#converting-from-linear-srgb-to-oklab
pub const OKLAB_LMS_ROOTS_FROM_OKLAB: [[f64; 3]; 3] = [
    [1.0, 0.396_337_777_4, 0.215_803_757_3],
    [1.0, -0.105_561_345_8, -0.063_854_172_8],
    [1.0, -0.089_484_177_5, -1.291_485_548_0],
];

// https://bottosson.github.io/posts/oklab/#converting-from-linear-srgb-to-oklab
pub const LINEAR_SRGB_FROM_OKLAB_LMS: [[f64; 3]; 3] = [
    [4.076_741_662_1, -3.307_711_591_3, 0.230_969_929_2],
    [-1.268_438_004_6, 2.609_757_401_1, -0.341_319_396_5],
    [-0.004_196_086_3, -0.703_418_614_7, 1.707_614_701_0],
];

fn apply(matrix: [[f64; 3]; 3], vector: [f64; 3]) -> [f64; 3] {
    matrix.map(|[a, b, c]| a * vector[0] + b * vector[1] + c * vector[2])
}

fn linear_srgb_to_oklab(rgb: [f64; 3]) -> [f64; 3] {
    let lms = apply(OKLAB_LMS_FROM_LINEAR_SRGB, rgb);
    apply(OKLAB_FROM_LMS_ROOTS, lms.map(libm::cbrt))
}

fn oklab_to_linear_srgb(lab: [f64; 3]) -> [f64; 3] {
    let roots = apply(OKLAB_LMS_ROOTS_FROM_OKLAB, lab);
    apply(
        LINEAR_SRGB_FROM_OKLAB_LMS,
        roots.map(|value| value * value * value),
    )
}
