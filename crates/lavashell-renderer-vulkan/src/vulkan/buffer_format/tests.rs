// SPDX-License-Identifier: GPL-3.0-only
use super::*;
use std::num::NonZeroU64;

type Imported = Result<(ForeignSampling, vk::ImageUsageFlags), StreamRejection>;

const SAMPLED: vk::FormatFeatureFlags = vk::FormatFeatureFlags::SAMPLED_IMAGE;
const THROUGH_EXTERNAL_FORMAT: Imported = Ok((
    ForeignSampling::ExternalFormat,
    vk::ImageUsageFlags::SAMPLED,
));
const NEEDS_YCBCR_CONVERSION: StreamRejection =
    StreamRejection::BufferFormat(UnsampledFormat::NeedsYcbcrConversion);

fn foreign_format(
    format: vk::Format,
    external_format: u64,
    features: vk::FormatFeatureFlags,
) -> ForeignFormat {
    ForeignFormat {
        format,
        external_format: NonZeroU64::new(external_format),
        features,
        components: vk::ComponentMapping::default(),
        model: vk::SamplerYcbcrModelConversion::default(),
        range: vk::SamplerYcbcrRange::default(),
        chroma_offsets: [vk::ChromaLocation::default(); 2],
    }
}

fn import(foreign: &ForeignFormat, converts: bool) -> Imported {
    ImportFormat::of(foreign, converts).map(|format| (format.sampling(), ImportFormat::usage()))
}

#[test]
fn memory_of_the_rgba_format_imports_without_a_conversion_on_every_device() {
    let rgba = foreign_format(vk::Format::R8G8B8A8_UNORM, 1, SAMPLED);
    for converts in [true, false] {
        let imported = import(&rgba, converts);
        assert_eq!(
            imported,
            Ok((
                ForeignSampling::ReportedFormat,
                vk::ImageUsageFlags::SAMPLED
            ))
        );
    }
}

#[test]
fn memory_in_ycbcr_imports_with_the_conversion_suggested_by_the_driver() {
    let features = SAMPLED
        | vk::FormatFeatureFlags::MIDPOINT_CHROMA_SAMPLES
        | vk::FormatFeatureFlags::SAMPLED_IMAGE_YCBCR_CONVERSION_LINEAR_FILTER;
    let ycbcr = ForeignFormat {
        components: vk::ComponentMapping {
            a: vk::ComponentSwizzle::ONE,
            ..vk::ComponentMapping::default()
        },
        model: vk::SamplerYcbcrModelConversion::YCBCR_709,
        range: vk::SamplerYcbcrRange::ITU_NARROW,
        chroma_offsets: [vk::ChromaLocation::MIDPOINT; 2],
        ..foreign_format(vk::Format::G8_B8R8_2PLANE_420_UNORM, 0x3231_564e, features)
    };
    assert_eq!(import(&ycbcr, true), THROUGH_EXTERNAL_FORMAT);
}

#[test]
fn memory_without_a_vulkan_format_imports_with_the_conversion_of_its_external_format() {
    let undefined = foreign_format(
        vk::Format::UNDEFINED,
        0x22,
        SAMPLED | vk::FormatFeatureFlags::COSITED_CHROMA_SAMPLES,
    );
    assert_eq!(import(&undefined, true), THROUGH_EXTERNAL_FORMAT);
}

#[test]
fn memory_of_another_vulkan_format_in_rgb_imports_with_the_conversion_of_its_external_format() {
    let half_float = foreign_format(vk::Format::R16G16B16A16_SFLOAT, 0x16, SAMPLED);
    assert_eq!(import(&half_float, true), THROUGH_EXTERNAL_FORMAT);
}

#[test]
fn memory_in_a_vulkan_ycbcr_format_without_an_external_format_samples_its_reported_format() {
    let ycbcr = foreign_format(
        vk::Format::G8_B8R8_2PLANE_420_UNORM,
        0,
        SAMPLED | vk::FormatFeatureFlags::MIDPOINT_CHROMA_SAMPLES,
    );
    let imported = import(&ycbcr, true);
    assert_eq!(
        imported,
        Ok((
            ForeignSampling::ReportedFormat,
            vk::ImageUsageFlags::SAMPLED
        ))
    );
}

#[test]
fn a_device_without_ycbcr_conversion_rejects_the_memory_that_needs_one() {
    let ycbcr = ForeignFormat {
        model: vk::SamplerYcbcrModelConversion::YCBCR_601,
        range: vk::SamplerYcbcrRange::ITU_NARROW,
        ..foreign_format(vk::Format::G8_B8_R8_3PLANE_420_UNORM, 0x3231_5659, SAMPLED)
    };
    let undefined = foreign_format(vk::Format::UNDEFINED, 0x22, SAMPLED);
    let half_float = foreign_format(vk::Format::R16G16B16A16_SFLOAT, 0x16, SAMPLED);
    for format in [ycbcr, undefined, half_float] {
        assert_eq!(import(&format, false), Err(NEEDS_YCBCR_CONVERSION));
    }
}

#[test]
fn memory_described_with_values_vulkan_does_not_define_is_unusable() {
    let described = foreign_format(vk::Format::UNDEFINED, 0x22, SAMPLED);
    let unknown_model = ForeignFormat {
        model: vk::SamplerYcbcrModelConversion::from_raw(77),
        ..described
    };
    let unknown_range = ForeignFormat {
        range: vk::SamplerYcbcrRange::from_raw(5),
        ..described
    };
    let unknown_chroma_offset = ForeignFormat {
        chroma_offsets: [
            vk::ChromaLocation::MIDPOINT,
            vk::ChromaLocation::from_raw(3),
        ],
        ..described
    };
    let unknown_swizzle = ForeignFormat {
        components: vk::ComponentMapping {
            r: vk::ComponentSwizzle::from_raw(9),
            ..vk::ComponentMapping::default()
        },
        ..described
    };
    for format in [
        unknown_model,
        unknown_range,
        unknown_chroma_offset,
        unknown_swizzle,
    ] {
        assert_eq!(import(&format, true), Err(StreamRejection::UnusableBuffer));
    }
}

#[test]
fn memory_without_any_format_is_unusable_whatever_it_samples() {
    let chroma = vk::FormatFeatureFlags::MIDPOINT_CHROMA_SAMPLES;
    for features in [SAMPLED, SAMPLED | chroma] {
        let formatless = foreign_format(vk::Format::UNDEFINED, 0, features);
        assert_eq!(
            import(&formatless, true),
            Err(StreamRejection::UnusableBuffer)
        );
    }
}
