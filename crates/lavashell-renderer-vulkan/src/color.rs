// SPDX-License-Identifier: GPL-3.0-only
use crate::vulkan::PresentingBackend;
use ash::vk;
use lavashell_core::prelude::*;
use lavashell_platform::SurfaceAlpha;
use lavashell_vulkan::SwapchainImageAccess;

#[derive(Clone, Copy)]
pub(crate) struct Selection {
    pub format: vk::Format,
    pub color_space: vk::ColorSpaceKHR,
    pub info: OutputInfo,
}

fn color_space(profile: OutputProfile) -> vk::ColorSpaceKHR {
    match profile {
        OutputProfile::Srgb => vk::ColorSpaceKHR::SRGB_NONLINEAR,
        OutputProfile::DisplayP3 => vk::ColorSpaceKHR::DISPLAY_P3_NONLINEAR_EXT,
        OutputProfile::Rec2020 => vk::ColorSpaceKHR::BT2020_LINEAR_EXT,
        OutputProfile::Hdr10 => vk::ColorSpaceKHR::HDR10_ST2084_EXT,
        OutputProfile::ScRgb => vk::ColorSpaceKHR::EXTENDED_SRGB_LINEAR_EXT,
    }
}

struct Candidate {
    format: vk::Format,
    precision: Precision,
    color_bits: u8,
    alpha_bits: u8,
    floating_point: bool,
}

impl Candidate {
    const fn unorm(
        format: vk::Format,
        precision: Precision,
        color_bits: u8,
        alpha_bits: u8,
    ) -> Self {
        Self {
            format,
            precision,
            color_bits,
            alpha_bits,
            floating_point: false,
        }
    }
}

const CANDIDATES: [Candidate; 7] = [
    Candidate::unorm(vk::Format::B8G8R8A8_SRGB, Precision::Eight, 8, 8),
    Candidate::unorm(vk::Format::R8G8B8A8_SRGB, Precision::Eight, 8, 8),
    Candidate::unorm(vk::Format::B8G8R8A8_UNORM, Precision::Eight, 8, 8),
    Candidate::unorm(vk::Format::R8G8B8A8_UNORM, Precision::Eight, 8, 8),
    Candidate::unorm(vk::Format::A2B10G10R10_UNORM_PACK32, Precision::Ten, 10, 2),
    Candidate::unorm(vk::Format::A2R10G10B10_UNORM_PACK32, Precision::Ten, 10, 2),
    Candidate {
        format: vk::Format::R16G16B16A16_SFLOAT,
        precision: Precision::Float16,
        color_bits: 16,
        alpha_bits: 16,
        floating_point: true,
    },
];

pub(crate) fn is_hardware_srgb(format: vk::Format) -> bool {
    matches!(
        format,
        vk::Format::B8G8R8A8_SRGB | vk::Format::R8G8B8A8_SRGB
    )
}

fn candidates_holding(
    precision: Precision,
    alpha: SurfaceAlpha,
    access: SwapchainImageAccess,
) -> Vec<&'static Candidate> {
    let allow_hardware_srgb =
        alpha == SurfaceAlpha::Opaque && access == SwapchainImageAccess::SampledSrgb;
    let sort_key = |candidate: &&Candidate| {
        let srgb = is_hardware_srgb(candidate.format);
        (candidate.precision.significand_bits(), !srgb)
    };
    let mut holding: Vec<_> = (CANDIDATES.iter())
        .filter(|candidate| {
            candidate.precision.significand_bits() >= precision.significand_bits()
                && (allow_hardware_srgb || !is_hardware_srgb(candidate.format))
        })
        .collect();
    holding.sort_by_key(sort_key);
    holding
}

pub(crate) fn select(
    formats: &[vk::SurfaceFormatKHR],
    backend: &PresentingBackend,
    request: OutputRequest,
    alpha: SurfaceAlpha,
    access: SwapchainImageAccess,
) -> Option<Selection> {
    let space = color_space(request.profile);
    let offered = |candidate: &&&Candidate| {
        (backend.surface_encoding(vk::SurfaceFormatKHR {
            format: candidate.format,
            color_space: space,
        }))
        .is_some()
            && formats.iter().any(|offered| {
                (offered.format == candidate.format || offered.format == vk::Format::UNDEFINED)
                    && offered.color_space == space
            })
    };
    if let Some(candidate) = candidates_holding(request.precision, alpha, access)
        .iter()
        .find(offered)
    {
        return Some(Selection {
            format: candidate.format,
            color_space: space,
            info: OutputInfo {
                requested: request,
                profile: request.profile,
                color_bits: candidate.color_bits,
                alpha_bits: candidate.alpha_bits,
                floating_point: candidate.floating_point,
                fallback: false,
            },
        });
    }
    if request != OutputRequest::default() {
        let mut fallback = select(formats, backend, OutputRequest::default(), alpha, access)?;
        fallback.info.requested = request;
        fallback.info.fallback = true;
        return Some(fallback);
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Error;
    use crate::HeadlessPresentation;
    use crate::test_error::TestError;
    use crate::test_presenting::{drawing_renderer, presenting_backend};

    fn pair(f: vk::Format, c: vk::ColorSpaceKHR) -> vk::SurfaceFormatKHR {
        vk::SurfaceFormatKHR {
            format: f,
            color_space: c,
        }
    }

    #[test]
    fn selection_never_pairs_an_unadvertised_format_with_a_profile() -> Result<(), TestError> {
        let formats = [
            pair(
                vk::Format::B8G8R8A8_UNORM,
                vk::ColorSpaceKHR::SRGB_NONLINEAR,
            ),
            pair(
                vk::Format::A2B10G10R10_UNORM_PACK32,
                vk::ColorSpaceKHR::HDR10_ST2084_EXT,
            ),
        ];
        let gpu = drawing_renderer(&HeadlessPresentation::without_surfaces())?;
        let backend = presenting_backend(&gpu)?;
        let hdr = select(
            &formats,
            &*backend,
            OutputRequest::new(OutputProfile::Hdr10, Precision::Ten),
            SurfaceAlpha::Opaque,
            SwapchainImageAccess::SampledSrgb,
        )
        .ok_or(Error::NoSurfaceFormat)?;
        assert_eq!(hdr.info.color_bits, 10);
        assert!(!hdr.info.fallback);
        let p3 = select(
            &formats,
            &*backend,
            OutputRequest::new(OutputProfile::DisplayP3, Precision::Ten),
            SurfaceAlpha::Opaque,
            SwapchainImageAccess::SampledSrgb,
        )
        .ok_or(Error::NoSurfaceFormat)?;
        assert!(p3.info.fallback);
        assert_eq!(p3.info.profile, OutputProfile::Srgb);
        assert!(
            select(
                &formats[1..],
                &*backend,
                OutputRequest::default(),
                SurfaceAlpha::Opaque,
                SwapchainImageAccess::SampledSrgb,
            )
            .is_none()
        );
        Ok(())
    }

    #[test]
    fn a_twelve_bit_request_falls_back_to_eight_bit_srgb_as_no_sixteen_bit_unorm_output_is_encoded()
    -> Result<(), TestError> {
        let selected = select(
            &[
                pair(
                    vk::Format::R16G16B16A16_UNORM,
                    vk::ColorSpaceKHR::SRGB_NONLINEAR,
                ),
                pair(
                    vk::Format::B8G8R8A8_UNORM,
                    vk::ColorSpaceKHR::SRGB_NONLINEAR,
                ),
            ],
            &*presenting_backend(&drawing_renderer(&HeadlessPresentation::without_surfaces())?)?,
            OutputRequest::new(OutputProfile::Srgb, Precision::Twelve),
            SurfaceAlpha::Opaque,
            SwapchainImageAccess::SampledSrgb,
        )
        .ok_or(Error::NoSurfaceFormat)?;
        assert_eq!(selected.format, vk::Format::B8G8R8A8_UNORM);
        assert_eq!(selected.info.color_bits, 8);
        assert!(selected.info.fallback);
        Ok(())
    }

    #[test]
    fn a_request_takes_the_nearest_offered_precision_that_holds_it_before_falling_back()
    -> Result<(), TestError> {
        let formats = [
            pair(
                vk::Format::A2B10G10R10_UNORM_PACK32,
                vk::ColorSpaceKHR::HDR10_ST2084_EXT,
            ),
            pair(
                vk::Format::B8G8R8A8_UNORM,
                vk::ColorSpaceKHR::SRGB_NONLINEAR,
            ),
        ];
        let selected = select(
            &formats,
            &*presenting_backend(&drawing_renderer(&HeadlessPresentation::without_surfaces())?)?,
            OutputRequest::new(OutputProfile::Hdr10, Precision::Eight),
            SurfaceAlpha::Opaque,
            SwapchainImageAccess::SampledSrgb,
        )
        .ok_or(Error::NoSurfaceFormat)?;
        assert_eq!(selected.format, vk::Format::A2B10G10R10_UNORM_PACK32);
        assert_eq!(selected.info.color_bits, 10);
        assert!(!selected.info.fallback);
        Ok(())
    }

    #[test]
    fn an_hdr10_request_never_takes_an_offered_eight_bit_pq_format() -> Result<(), TestError> {
        let formats = [
            pair(
                vk::Format::B8G8R8A8_UNORM,
                vk::ColorSpaceKHR::HDR10_ST2084_EXT,
            ),
            pair(
                vk::Format::B8G8R8A8_UNORM,
                vk::ColorSpaceKHR::SRGB_NONLINEAR,
            ),
        ];
        let selected = select(
            &formats,
            &*presenting_backend(&drawing_renderer(&HeadlessPresentation::without_surfaces())?)?,
            OutputRequest::new(OutputProfile::Hdr10, Precision::Eight),
            SurfaceAlpha::Opaque,
            SwapchainImageAccess::SampledSrgb,
        )
        .ok_or(Error::NoSurfaceFormat)?;
        assert_eq!(selected.color_space, vk::ColorSpaceKHR::SRGB_NONLINEAR);
        assert!(selected.info.fallback);
        Ok(())
    }

    #[test]
    fn an_opaque_srgb_request_prefers_hardware_srgb_and_a_transparent_one_prefers_unorm()
    -> Result<(), TestError> {
        let gpu = drawing_renderer(&HeadlessPresentation::without_surfaces())?;
        let backend = presenting_backend(&gpu)?;
        let both = [
            pair(
                vk::Format::B8G8R8A8_UNORM,
                vk::ColorSpaceKHR::SRGB_NONLINEAR,
            ),
            pair(vk::Format::R8G8B8A8_SRGB, vk::ColorSpaceKHR::SRGB_NONLINEAR),
            pair(vk::Format::B8G8R8A8_SRGB, vk::ColorSpaceKHR::SRGB_NONLINEAR),
        ];
        let bgra_srgb = select(
            &both,
            &*backend,
            OutputRequest::default(),
            SurfaceAlpha::Opaque,
            SwapchainImageAccess::SampledSrgb,
        )
        .ok_or(Error::NoSurfaceFormat)?;
        assert_eq!(bgra_srgb.format, vk::Format::B8G8R8A8_SRGB);
        assert!(!bgra_srgb.info.fallback);

        let rgba_srgb = select(
            &both[..2],
            &*backend,
            OutputRequest::default(),
            SurfaceAlpha::Opaque,
            SwapchainImageAccess::SampledSrgb,
        )
        .ok_or(Error::NoSurfaceFormat)?;
        assert_eq!(rgba_srgb.format, vk::Format::R8G8B8A8_SRGB);
        assert!(!rgba_srgb.info.fallback);

        let transparent_unorm = select(
            &both,
            &*backend,
            OutputRequest::default(),
            SurfaceAlpha::Transparent,
            SwapchainImageAccess::SampledSrgb,
        )
        .ok_or(Error::NoSurfaceFormat)?;
        assert_eq!(transparent_unorm.format, vk::Format::B8G8R8A8_UNORM);
        assert!(!transparent_unorm.info.fallback);

        let unorm_only = select(
            &both[..1],
            &*backend,
            OutputRequest::default(),
            SurfaceAlpha::Opaque,
            SwapchainImageAccess::SampledSrgb,
        )
        .ok_or(Error::NoSurfaceFormat)?;
        assert_eq!(unorm_only.format, vk::Format::B8G8R8A8_UNORM);
        assert!(!unorm_only.info.fallback);

        assert!(
            select(
                &both[1..2],
                &*backend,
                OutputRequest::default(),
                SurfaceAlpha::Transparent,
                SwapchainImageAccess::SampledSrgb,
            )
            .is_none()
        );

        let p3_formats = [
            pair(
                vk::Format::B8G8R8A8_SRGB,
                vk::ColorSpaceKHR::DISPLAY_P3_NONLINEAR_EXT,
            ),
            pair(
                vk::Format::B8G8R8A8_UNORM,
                vk::ColorSpaceKHR::DISPLAY_P3_NONLINEAR_EXT,
            ),
        ];
        let p3 = select(
            &p3_formats,
            &*backend,
            OutputRequest::new(OutputProfile::DisplayP3, Precision::Eight),
            SurfaceAlpha::Opaque,
            SwapchainImageAccess::SampledSrgb,
        )
        .ok_or(Error::NoSurfaceFormat)?;
        assert_eq!(p3.format, vk::Format::B8G8R8A8_UNORM);
        assert!(!p3.info.fallback);
        Ok(())
    }

    #[test]
    fn write_only_avoids_hardware_srgb_on_opaque_surfaces_while_sampled_srgb_prefers_it()
    -> Result<(), TestError> {
        let gpu = drawing_renderer(&HeadlessPresentation::without_surfaces())?;
        let backend = presenting_backend(&gpu)?;
        let formats = [
            pair(
                vk::Format::R8G8B8A8_UNORM,
                vk::ColorSpaceKHR::SRGB_NONLINEAR,
            ),
            pair(vk::Format::R8G8B8A8_SRGB, vk::ColorSpaceKHR::SRGB_NONLINEAR),
            pair(vk::Format::B8G8R8A8_SRGB, vk::ColorSpaceKHR::SRGB_NONLINEAR),
        ];
        let sampled_srgb = select(
            &formats,
            &*backend,
            OutputRequest::default(),
            SurfaceAlpha::Opaque,
            SwapchainImageAccess::SampledSrgb,
        )
        .ok_or(Error::NoSurfaceFormat)?;
        assert_eq!(sampled_srgb.format, vk::Format::B8G8R8A8_SRGB);

        let write_only = select(
            &formats,
            &*backend,
            OutputRequest::default(),
            SurfaceAlpha::Opaque,
            SwapchainImageAccess::WriteOnly,
        )
        .ok_or(Error::NoSurfaceFormat)?;
        assert_eq!(write_only.format, vk::Format::R8G8B8A8_UNORM);
        assert!(!write_only.info.fallback);

        assert!(
            select(
                &formats[1..],
                &*backend,
                OutputRequest::default(),
                SurfaceAlpha::Opaque,
                SwapchainImageAccess::WriteOnly,
            )
            .is_none()
        );
        Ok(())
    }
}
