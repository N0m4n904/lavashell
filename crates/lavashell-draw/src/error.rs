// SPDX-License-Identifier: GPL-3.0-only
use crate::geometry::PixelExtent;
use crate::glyph::{AtlasFormat, GlyphMaskKey};
use crate::image_brush::ExternalImageId;
use crate::program::ProgramId;
use crate::scalar::ScalarError;
use crate::scene::CommandKind;
use lavashell_error_chain::erased_failure::ErasedFailure;
use lavashell_error_chain::next_step::{NamesNextStep, NextStep};

#[derive(Debug, thiserror::Error)]
pub enum DrawError {
    #[error(transparent)]
    Scalar(#[from] ScalarError),
    #[error("value {0} must be non-negative")]
    NotNonNegative(f64),
    #[error("value {0} must be strictly positive")]
    NotPositive(f64),
    #[error("value {0} must lie in [0.0, 1.0]")]
    OutsideUnitInterval(f64),
    #[error("rectangle coordinates are inverted: [{min_x}, {max_x}] x [{min_y}, {max_y}]")]
    InvertedRect {
        min_x: f64,
        min_y: f64,
        max_x: f64,
        max_y: f64,
    },
    #[error("a field corner is elliptical, {x} by {y}, where a field takes circular corners only")]
    EllipticalFieldCorner { x: f64, y: f64 },
    #[error("a field band from level {inner} to level {outer} holds no level")]
    EmptyFieldBand { inner: f64, outer: f64 },
    #[error("pixel extent must have non-zero width and height, got {width}x{height}")]
    EmptyExtent { width: u32, height: u32 },
    #[error(
        "the extent {width}x{height} is larger than the largest framebuffer of {largest} pixels"
    )]
    ExtentTooLarge {
        width: u32,
        height: u32,
        largest: u32,
    },
    #[error("transform matrix {0:?} does not have a finite inverse")]
    SingularTransform([f64; 6]),
    #[error("composing the transforms gives values outside the finite range")]
    TransformOverflow,
    #[error("the transformed geometry leaves the finite range")]
    GeometryOverflow,
    #[error("the colour channel {value} lies outside the range a working target holds")]
    OutsideWorkingRange { value: f64 },
    #[error("gradient stop positions must be non-decreasing")]
    UnsortedGradientStops,
    #[error("a linear gradient needs start and end points a normal distance apart")]
    CoincidentLinearGradientEnds,
    #[error("a two-point conical gradient needs two distinct circles")]
    IdenticalConicalGradientCircles,
    #[error("a curve needs {steps} line segments, more than the {largest} a curve may have")]
    PathTooDetailed { steps: f64, largest: f64 },
    #[error("a blur of sigma {sigma} needs a kernel wider than a target can hold")]
    BlurTooWide { sigma: f64 },
    #[error("the pixel buffer contains {actual} pixels, but the extent needs {expected}")]
    PixelBufferLength { expected: usize, actual: usize },
    #[error(
        "an optional mask declared as {expected_format:?} {expected_extent} rasterised as {actual_format:?} {actual_extent}"
    )]
    OptionalMaskMismatch {
        expected_format: AtlasFormat,
        expected_extent: PixelExtent,
        actual_format: AtlasFormat,
        actual_extent: PixelExtent,
    },
    #[error("the plan has the extent {plan}, but the target has the extent {target}")]
    TargetExtentMismatch {
        plan: PixelExtent,
        target: PixelExtent,
    },
    #[error("the recorded {command:?} command cannot be drawn")]
    Lowering {
        command: CommandKind,
        #[source]
        source: Box<DrawError>,
    },
    #[error("the mask of glyph {key:?} cannot be rasterised")]
    RasterizeGlyph {
        key: GlyphMaskKey,
        #[source]
        failure: ErasedFailure,
    },
    #[error("a program call names the program {program}, which is not registered")]
    UnregisteredProgram { program: ProgramId },
    #[error("an image brush samples the external image {0:?}, which the target does not bind")]
    UnboundExternalImage(ExternalImageId),
    #[error(
        "a call of the program {program} holds {found} parameter bytes where the program takes {expected}"
    )]
    ProgramParameters {
        program: ProgramId,
        expected: usize,
        found: usize,
    },
    #[error(
        "frame {first_unfinished} cannot be unfinished while frame {drawing} is drawn before it"
    )]
    UnfinishedFrameAfterTheDrawnOne { drawing: u64, first_unfinished: u64 },
    #[error("a planned shape reference is outside the shape arena")]
    MissingShape,
    #[error("every frame slot for the target is still in flight on the GPU")]
    TargetBusy,
    #[error("the {backend} backend failed")]
    BackendFailed {
        backend: &'static str,
        #[source]
        failure: ErasedFailure,
    },
}

impl DrawError {
    pub(crate) fn lowering(command: CommandKind) -> impl FnOnce(Self) -> Self {
        move |source| Self::Lowering {
            command,
            source: Box::new(source),
        }
    }
}

impl NamesNextStep for DrawError {
    fn next_step(&self) -> NextStep {
        match self {
            Self::BackendFailed { failure, .. } | Self::RasterizeGlyph { failure, .. } => {
                failure.next_step()
            }
            Self::Lowering { source, .. } => source.next_step(),
            Self::Scalar(error) => error.next_step(),
            Self::TargetBusy
            | Self::TargetExtentMismatch { .. }
            | Self::PixelBufferLength { .. }
            | Self::OptionalMaskMismatch { .. }
            | Self::UnregisteredProgram { .. }
            | Self::UnboundExternalImage(_)
            | Self::ProgramParameters { .. }
            | Self::UnfinishedFrameAfterTheDrawnOne { .. }
            | Self::MissingShape => NextStep::ReportTheFailure,
            Self::NotNonNegative(_)
            | Self::NotPositive(_)
            | Self::OutsideUnitInterval(_)
            | Self::InvertedRect { .. }
            | Self::EllipticalFieldCorner { .. }
            | Self::EmptyFieldBand { .. }
            | Self::EmptyExtent { .. }
            | Self::ExtentTooLarge { .. }
            | Self::SingularTransform(_)
            | Self::TransformOverflow
            | Self::GeometryOverflow
            | Self::OutsideWorkingRange { .. }
            | Self::UnsortedGradientStops
            | Self::CoincidentLinearGradientEnds
            | Self::IdenticalConicalGradientCircles
            | Self::PathTooDetailed { .. }
            | Self::BlurTooWide { .. } => NextStep::ChangeTheScene,
        }
    }
}
