// SPDX-License-Identifier: GPL-3.0-only
use super::DrawnPipelinesDefect;
use crate::output_encode::OutputTexels;
use crate::pipelines::TargetFormat;
use lavashell_draw::{BlendMode, MaskPrecision};
use lavashell_draw_shaders::{
    BlendRoute, BlurStep, Brushing, ShaderFeature, ShaderFeatures, ShaderGroup,
};
use lavashell_enum_values::FlagSet;

pub(super) const ROUTE_OVERWRITE: u8 = 1;
pub(super) const ROUTE_SINGLE_SOURCE: u8 = 2;
pub(super) const ROUTE_DUAL_SOURCE: u8 = 3;
pub(super) const ROUTE_DESTINATION_READ: u8 = 4;

fn decode_from<T: Copy>(
    all: &[T],
    code: u8,
    encode: fn(T) -> u8,
    unknown: fn(u8) -> DrawnPipelinesDefect,
) -> Result<T, DrawnPipelinesDefect> {
    all.iter()
        .copied()
        .find(|&value| encode(value) == code)
        .ok_or_else(|| unknown(code))
}

pub(super) fn is_valid_blend_route(route: BlendRoute) -> bool {
    match route {
        BlendRoute::Overwrite | BlendRoute::DestinationRead => true,
        BlendRoute::SingleSource(_) | BlendRoute::DualSource(_) => route.blend().is_some(),
    }
}

pub(super) const fn brushing_code(brushing: Brushing) -> u8 {
    match brushing {
        Brushing::Shape => 1,
        Brushing::Layer => 2,
        Brushing::Glyph => 3,
        Brushing::Image => 4,
        Brushing::GlyphImage => 5,
        Brushing::Ramp => 6,
        Brushing::GlyphRamp => 7,
    }
}

pub(super) fn brushing_of_code(code: u8) -> Result<Brushing, DrawnPipelinesDefect> {
    decode_from(&Brushing::ALL, code, brushing_code, |code| {
        DrawnPipelinesDefect::UnknownBrushing { code }
    })
}

const fn blend_mode_code(mode: BlendMode) -> u8 {
    match mode {
        BlendMode::Clear => 1,
        BlendMode::Src => 2,
        BlendMode::Dst => 3,
        BlendMode::SrcOver => 4,
        BlendMode::DstOver => 5,
        BlendMode::SrcIn => 6,
        BlendMode::DstIn => 7,
        BlendMode::SrcOut => 8,
        BlendMode::DstOut => 9,
        BlendMode::SrcAtop => 10,
        BlendMode::DstAtop => 11,
        BlendMode::Xor => 12,
        BlendMode::Plus => 13,
        BlendMode::Modulate => 14,
        BlendMode::Screen => 15,
        BlendMode::Overlay => 16,
        BlendMode::Darken => 17,
        BlendMode::Lighten => 18,
        BlendMode::ColorDodge => 19,
        BlendMode::ColorBurn => 20,
        BlendMode::HardLight => 21,
        BlendMode::SoftLight => 22,
        BlendMode::Difference => 23,
        BlendMode::Exclusion => 24,
        BlendMode::Multiply => 25,
        BlendMode::Hue => 26,
        BlendMode::Saturation => 27,
        BlendMode::Color => 28,
        BlendMode::Luminosity => 29,
    }
}

fn blend_mode_of_code(code: u8) -> Result<BlendMode, DrawnPipelinesDefect> {
    decode_from(&BlendMode::ALL, code, blend_mode_code, |code| {
        DrawnPipelinesDefect::UnknownBlendMode { code }
    })
}

pub(super) const fn blend_route_codes(route: BlendRoute) -> [u8; 2] {
    match route {
        BlendRoute::Overwrite => [ROUTE_OVERWRITE, 0],
        BlendRoute::SingleSource(mode) => [ROUTE_SINGLE_SOURCE, blend_mode_code(mode)],
        BlendRoute::DualSource(mode) => [ROUTE_DUAL_SOURCE, blend_mode_code(mode)],
        BlendRoute::DestinationRead => [ROUTE_DESTINATION_READ, 0],
    }
}

pub(super) fn blend_route_of_codes(
    [route, mode]: [u8; 2],
) -> Result<BlendRoute, DrawnPipelinesDefect> {
    let decoded = match route {
        ROUTE_OVERWRITE if mode == 0 => BlendRoute::Overwrite,
        ROUTE_DESTINATION_READ if mode == 0 => BlendRoute::DestinationRead,
        ROUTE_OVERWRITE | ROUTE_DESTINATION_READ => {
            return Err(DrawnPipelinesDefect::InvalidBlendRoute { route, mode });
        }
        ROUTE_SINGLE_SOURCE => BlendRoute::SingleSource(blend_mode_of_code(mode)?),
        ROUTE_DUAL_SOURCE => BlendRoute::DualSource(blend_mode_of_code(mode)?),
        code => return Err(DrawnPipelinesDefect::UnknownBlendRoute { code }),
    };
    if is_valid_blend_route(decoded) {
        Ok(decoded)
    } else {
        Err(DrawnPipelinesDefect::InvalidBlendRoute { route, mode })
    }
}

pub(super) const fn shader_feature_bit(feature: ShaderFeature) -> u16 {
    match feature {
        ShaderFeature::PartialCoverage => 1 << 0,
        ShaderFeature::AxisRounded => 1 << 1,
        ShaderFeature::Edges => 1 << 2,
        ShaderFeature::Crossings => 1 << 3,
        ShaderFeature::Paths => 1 << 4,
        ShaderFeature::Clips => 1 << 5,
        ShaderFeature::Shadow => 1 << 6,
        ShaderFeature::Gradient => 1 << 7,
        ShaderFeature::Fields => 1 << 8,
    }
}

pub(super) fn shader_group_bits(group: ShaderGroup) -> u16 {
    group
        .features()
        .iter()
        .fold(0, |bits, feature| bits | shader_feature_bit(feature))
}

pub(super) fn shader_group_of_bits(bits: u16) -> Result<ShaderGroup, DrawnPipelinesDefect> {
    let mut remaining = bits;
    let mut features = ShaderFeatures::default();
    for feature in ShaderFeature::ALL {
        let bit = shader_feature_bit(feature);
        if remaining & bit != 0 {
            features = features.with(feature);
            remaining &= !bit;
        }
    }
    if remaining != 0 {
        return Err(DrawnPipelinesDefect::UnknownShaderGroup { bits });
    }
    ShaderGroup::every()
        .find(|group| group.features() == features)
        .ok_or(DrawnPipelinesDefect::UnknownShaderGroup { bits })
}

pub(super) const fn target_format_code(format: TargetFormat) -> u8 {
    match format {
        TargetFormat::Rgba16F => 1,
        TargetFormat::Rgba8Srgb => 2,
        TargetFormat::Bgra8Srgb => 3,
    }
}

pub(super) fn target_format_of_code(code: u8) -> Result<TargetFormat, DrawnPipelinesDefect> {
    decode_from(&TargetFormat::ALL, code, target_format_code, |code| {
        DrawnPipelinesDefect::UnknownTargetFormat { code }
    })
}

pub(super) const fn blur_step_code(step: BlurStep) -> u8 {
    match step {
        BlurStep::Downsample => 1,
        BlurStep::Downsample4 => 2,
        BlurStep::ConvolveRows => 3,
        BlurStep::ConvolveColumns => 4,
        BlurStep::Convolve2d => 5,
        BlurStep::Upsample => 6,
        BlurStep::Upsample4 => 7,
    }
}

pub(super) fn blur_step_of_code(code: u8) -> Result<BlurStep, DrawnPipelinesDefect> {
    decode_from(&BlurStep::ALL, code, blur_step_code, |code| {
        DrawnPipelinesDefect::UnknownBlurStep { code }
    })
}

pub(super) const fn output_texels_code(texels: OutputTexels) -> u8 {
    match texels {
        OutputTexels::Rgba8 => 1,
        OutputTexels::Bgra8 => 2,
        OutputTexels::Rgba8Srgb => 3,
        OutputTexels::Bgra8Srgb => 4,
        OutputTexels::Rgb10A2 => 5,
        OutputTexels::Bgr10A2 => 6,
        OutputTexels::Rgba16F => 7,
    }
}

pub(super) fn output_texels_of_code(code: u8) -> Result<OutputTexels, DrawnPipelinesDefect> {
    decode_from(&OutputTexels::ALL, code, output_texels_code, |code| {
        DrawnPipelinesDefect::UnknownOutputTexels { code }
    })
}

pub(super) const fn shadow_mask_precision_code(precision: MaskPrecision) -> u8 {
    match precision {
        MaskPrecision::Unorm8 => 1,
        MaskPrecision::Float16 => 2,
    }
}

pub(super) fn shadow_mask_precision_of_code(
    code: u8,
) -> Result<MaskPrecision, DrawnPipelinesDefect> {
    decode_from(
        &MaskPrecision::ALL,
        code,
        shadow_mask_precision_code,
        |code| DrawnPipelinesDefect::UnknownShadowMaskFormat { code },
    )
}
