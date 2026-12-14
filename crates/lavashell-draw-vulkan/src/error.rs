// SPDX-License-Identifier: GPL-3.0-only
use crate::BACKEND_NAME;
use ash::vk;
use lavashell_draw::{DrawError, ExternalImageId, ProgramRegisteredTwice, TimingLabel};
use lavashell_draw_gpu::{CountedValue, GpuDrawError};
use lavashell_draw_shaders::{DrawShaderError, ShaderProgram};
use lavashell_error_chain::erased_failure::ErasedFailure;
use lavashell_error_chain::next_step::{NamesNextStep, NextStep};
use lavashell_ids::IdsExhausted;
use lavashell_vulkan::{ExternalSampling, ImageFormat, PipelineError};
use std::num::TryFromIntError;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BackendStep {
    CreatePipelines,
    CreateSurfaceImages,
    ReadMemoryBudget,
    UploadFrameData,
    BindFrameData,
    RecordFrame,
    GenerateImageLevels,
    SubmitFrame,
    WaitForFrame,
    TimePasses,
}

#[derive(Debug, thiserror::Error)]
pub enum VulkanDrawError {
    #[error("a Vulkan call failed in the backend step {step:?}")]
    Vulkan {
        step: BackendStep,
        #[source]
        source: lavashell_vulkan::Error,
    },
    #[error("cannot read the programs registered for drawing")]
    ReadPrograms(#[source] ProgramRegisteredTwice),
    #[error(transparent)]
    Shaders(#[from] DrawShaderError),
    #[error(transparent)]
    Gpu(#[from] GpuDrawError),
    #[error(
        "Vulkan could not create a shader module for the {entry_point} entry point of the {program:?} program"
    )]
    CompileProgram {
        program: ShaderProgram,
        entry_point: &'static str,
        #[source]
        source: lavashell_vulkan::Error,
    },
    #[error(
        "the {entry_point} entry point of the {program:?} program was not checked when the backend started"
    )]
    UncheckedEntryPoint {
        program: ShaderProgram,
        entry_point: &'static str,
    },
    #[error(
        "the {entry_point} entry point of the {program:?} program does not fit the pipeline layout it is drawn with"
    )]
    ProgramInterface {
        program: ShaderProgram,
        entry_point: &'static str,
        #[source]
        source: PipelineError,
    },
    #[error("the frame blurs, but its surface does not have blur scratch images")]
    BlurWithoutScratch,
    #[error("the copied area {area:?} does not fit in the source image of {source_extent:?}")]
    CopyOutsideSource {
        area: vk::Rect2D,
        source_extent: vk::Extent2D,
    },
    #[error(
        "the frame decodes host pixels into offscreen slot {slot}, which the surface does not hold"
    )]
    MissingOffscreenTarget { slot: usize },
    #[error(
        "a draw tries to bind a root render target where only a sampled working image is valid"
    )]
    UnexpectedRenderTargetSample,
    #[error(
        "the render target has the format {format:?} in the color space {color_space:?}, which the backend has no output encoding for on this device"
    )]
    RenderTargetFormat {
        format: ImageFormat,
        color_space: vk::ColorSpaceKHR,
    },
    #[error("a draw samples the external image {image:?}, which the frame did not bind")]
    ExternalImageNotHeld { image: ExternalImageId },
    #[error(
        "a draw samples an external image through {sampling:?}, which the frame did not prepare"
    )]
    ExternalSamplingNotPrepared { sampling: ExternalSampling },
    #[error("a frame allocates more descriptor sets of one layout than it reserved")]
    UnreservedDescriptorSet,
    #[error(
        "a draw uses the pipeline of the {entry_point} entry point of the {program:?} program, which the frame did not prepare"
    )]
    PipelineNotPrepared {
        program: ShaderProgram,
        entry_point: &'static str,
    },
    #[error("the frame did not stamp both edges of its {label:?} pass")]
    UnstampedPass { label: TimingLabel },
    #[error("every id of a drawn frame is used")]
    NumberFrame(#[source] IdsExhausted),
}

impl VulkanDrawError {
    pub(crate) fn at<E: Into<lavashell_vulkan::Error>>(step: BackendStep) -> impl Fn(E) -> Self {
        move |source| Self::Vulkan {
            step,
            source: source.into(),
        }
    }

    pub(crate) const fn compile(
        program: ShaderProgram,
        entry_point: &'static str,
    ) -> impl Fn(lavashell_vulkan::Error) -> Self {
        move |source| Self::CompileProgram {
            program,
            entry_point,
            source,
        }
    }

    pub(crate) fn range(value: CountedValue) -> impl Fn(TryFromIntError) -> Self {
        move |source| Self::Gpu(GpuDrawError::range(value)(source))
    }

    pub(crate) const fn too_large(value: CountedValue) -> Self {
        Self::Gpu(GpuDrawError::TooLarge { value })
    }
}

impl NamesNextStep for VulkanDrawError {
    fn next_step(&self) -> NextStep {
        match self {
            Self::Vulkan { source, .. } | Self::CompileProgram { source, .. } => source.next_step(),
            Self::Gpu(failure) => failure.next_step(),
            Self::ReadPrograms(failure) => failure.next_step(),
            Self::Shaders(_)
            | Self::UncheckedEntryPoint { .. }
            | Self::ProgramInterface { .. }
            | Self::BlurWithoutScratch
            | Self::CopyOutsideSource { .. }
            | Self::MissingOffscreenTarget { .. }
            | Self::UnexpectedRenderTargetSample
            | Self::RenderTargetFormat { .. }
            | Self::ExternalImageNotHeld { .. }
            | Self::ExternalSamplingNotPrepared { .. }
            | Self::UnreservedDescriptorSet
            | Self::PipelineNotPrepared { .. }
            | Self::UnstampedPass { .. }
            | Self::NumberFrame(_) => NextStep::ReportTheFailure,
        }
    }
}

impl From<VulkanDrawError> for DrawError {
    fn from(failure: VulkanDrawError) -> Self {
        match failure {
            VulkanDrawError::Gpu(failure) => failure.into_draw_error(BACKEND_NAME),
            failure => Self::BackendFailed {
                backend: BACKEND_NAME,
                failure: ErasedFailure::of(failure),
            },
        }
    }
}
