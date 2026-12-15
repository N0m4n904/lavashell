// SPDX-License-Identifier: GPL-3.0-only
use ash::vk;
use lavashell_renderer::{StreamRejection, UnsampledFormat};
use lavashell_vulkan::{ExternalSampling, ForeignFormat, ForeignSampling};

const CHROMA_SAMPLES: vk::FormatFeatureFlags = vk::FormatFeatureFlags::from_raw(
    vk::FormatFeatureFlags::MIDPOINT_CHROMA_SAMPLES.as_raw()
        | vk::FormatFeatureFlags::COSITED_CHROMA_SAMPLES.as_raw(),
);

fn names_defined_conversion_values(foreign: &ForeignFormat) -> bool {
    use vk::ChromaLocation as Chroma;
    use vk::ComponentSwizzle as Swizzle;
    use vk::SamplerYcbcrModelConversion as Model;
    use vk::SamplerYcbcrRange as Range;
    let vk::ComponentMapping { r, g, b, a } = foreign.components;
    matches!(
        foreign.model,
        Model::RGB_IDENTITY
            | Model::YCBCR_IDENTITY
            | Model::YCBCR_709
            | Model::YCBCR_601
            | Model::YCBCR_2020
    ) && matches!(foreign.range, Range::ITU_FULL | Range::ITU_NARROW)
        && (foreign.chroma_offsets.iter())
            .all(|offset| matches!(*offset, Chroma::COSITED_EVEN | Chroma::MIDPOINT))
        && [r, g, b, a].iter().all(|swizzle| {
            matches!(
                *swizzle,
                Swizzle::IDENTITY
                    | Swizzle::ZERO
                    | Swizzle::ONE
                    | Swizzle::R
                    | Swizzle::G
                    | Swizzle::B
                    | Swizzle::A
            )
        })
}

#[derive(Clone, Copy)]
pub(super) enum ImportFormat {
    Rgba,
    Ycbcr(ForeignSampling),
}

impl ImportFormat {
    pub fn of(foreign: &ForeignFormat, converts: bool) -> Result<Self, StreamRejection> {
        if foreign.format == vk::Format::R8G8B8A8_UNORM {
            return Ok(Self::Rgba);
        }
        if !converts {
            return Err(StreamRejection::BufferFormat(
                UnsampledFormat::NeedsYcbcrConversion,
            ));
        }
        let sampling = match foreign.external_format {
            Some(_) => ForeignSampling::ExternalFormat,
            None if foreign.format != vk::Format::UNDEFINED
                && foreign.features.intersects(CHROMA_SAMPLES) =>
            {
                ForeignSampling::ReportedFormat
            }
            None => return Err(StreamRejection::UnusableBuffer),
        };
        if names_defined_conversion_values(foreign) {
            Ok(Self::Ycbcr(sampling))
        } else {
            Err(StreamRejection::UnusableBuffer)
        }
    }

    pub fn sampling(self) -> ForeignSampling {
        match self {
            Self::Rgba => ForeignSampling::ReportedFormat,
            Self::Ycbcr(sampling) => sampling,
        }
    }

    pub fn external_sampling(self, foreign: &ForeignFormat) -> ExternalSampling {
        match self {
            Self::Rgba => ExternalSampling::Rgba,
            Self::Ycbcr(sampling) => ExternalSampling::Converted(foreign.conversion(sampling)),
        }
    }

    pub const fn usage() -> vk::ImageUsageFlags {
        vk::ImageUsageFlags::SAMPLED
    }
}

#[cfg(test)]
mod tests;
