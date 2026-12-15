// SPDX-License-Identifier: GPL-3.0-only
use super::DrawFailure;
use lavashell_core::prelude::NumberError;
use lavashell_draw::DrawError;
use lavashell_error_chain::next_step::{NamesNextStep, NextStep};
use std::fmt;

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum DrawingFailure {
    NumberOutsideItsBounds,
    InvertedRect,
    EllipticalFieldCorner,
    EmptyFieldBand,
    UnusableExtent,
    SingularTransform,
    DegenerateGradient,
    PathTooDetailed,
    BlurTooWide,
    GlyphMask,
    UnregisteredProgram,
    ProgramCallSize,
    UnboundExternalImage,
    MismatchedDrawState,
    BackendFailed,
}

impl NamesNextStep for DrawingFailure {
    fn next_step(&self) -> NextStep {
        match self {
            Self::NumberOutsideItsBounds
            | Self::InvertedRect
            | Self::EllipticalFieldCorner
            | Self::EmptyFieldBand
            | Self::UnusableExtent
            | Self::SingularTransform
            | Self::DegenerateGradient
            | Self::PathTooDetailed
            | Self::BlurTooWide => NextStep::ChangeTheScene,
            Self::GlyphMask
            | Self::UnregisteredProgram
            | Self::ProgramCallSize
            | Self::UnboundExternalImage
            | Self::MismatchedDrawState
            | Self::BackendFailed => NextStep::ReportTheFailure,
        }
    }
}

impl fmt::Display for DrawingFailure {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::NumberOutsideItsBounds => {
                "a length, a radius, an opacity or another number of a draw is negative, zero, \
                 fractional or above one where the draw does not allow it, so the renderer leaves \
                 out the draw"
            }
            Self::InvertedRect => {
                "a rectangle of a draw ends before it starts, so the renderer leaves out the draw"
            }
            Self::EllipticalFieldCorner => {
                "a shape that an effect reads as a field has elliptical corners, where a field \
                 takes circular corners only, so the renderer leaves out the draw"
            }
            Self::EmptyFieldBand => {
                "a band of a shape field ends at a level no farther out than the level it starts \
                 at, so the renderer leaves out the draw"
            }
            Self::UnusableExtent => {
                "an area that a draw needs is empty or larger than the largest framebuffer, so \
                 the renderer leaves out the draw"
            }
            Self::SingularTransform => {
                "a transform of a draw squashes it flat, so it cannot be inverted and the \
                 renderer leaves out the draw"
            }
            Self::DegenerateGradient => {
                "a gradient has stops out of order, a linear gradient starts where it ends, or a \
                 conical gradient has two identical circles, so the renderer leaves out the draw \
                 it fills"
            }
            Self::PathTooDetailed => {
                "a curve of a path needs more line segments than a curve may have, so the \
                 renderer leaves out the draw"
            }
            Self::BlurTooWide => {
                "a blur is wider than a target can hold, so the renderer leaves out the draw"
            }
            Self::GlyphMask => {
                "the mask of a glyph cannot be rasterised, so the renderer leaves out its text"
            }
            Self::UnregisteredProgram => {
                "a draw calls a program that no crate registered, so the renderer leaves out the \
                 draw"
            }
            Self::ProgramCallSize => {
                "a draw calls a program with parameters or elements of another size than the \
                 program takes, so the renderer leaves out the draw"
            }
            Self::UnboundExternalImage => {
                "a draw samples an external image that the target does not bind, so the renderer \
                 leaves out the draw"
            }
            Self::MismatchedDrawState => {
                "the renderer handed the drawing library pixels, a target or a frame order that \
                 do not fit together, so the renderer leaves out the draw"
            }
            Self::BackendFailed => {
                "the drawing backend failed on a draw, so the renderer leaves out the draw"
            }
        })
    }
}

impl DrawFailure {
    #[must_use]
    pub fn of_error(mut error: &(dyn std::error::Error + 'static)) -> Self {
        loop {
            if let Some(draw_error) = error.downcast_ref::<DrawError>() {
                return Self::of(draw_error);
            }
            let Some(source) = error.source() else {
                return Self::Drawing(DrawingFailure::BackendFailed);
            };
            error = source;
        }
    }

    pub(crate) fn of(error: &DrawError) -> Self {
        match error {
            DrawError::Lowering { source, .. } => Self::of(source),
            DrawError::Scalar(_)
            | DrawError::TransformOverflow
            | DrawError::GeometryOverflow
            | DrawError::OutsideWorkingRange { .. } => Self::NumberRange,
            DrawError::NotNonNegative(_)
            | DrawError::NotPositive(_)
            | DrawError::OutsideUnitInterval(_) => {
                Self::Drawing(DrawingFailure::NumberOutsideItsBounds)
            }
            DrawError::InvertedRect { .. } => Self::Drawing(DrawingFailure::InvertedRect),
            DrawError::EllipticalFieldCorner { .. } => {
                Self::Drawing(DrawingFailure::EllipticalFieldCorner)
            }
            DrawError::EmptyFieldBand { .. } => Self::Drawing(DrawingFailure::EmptyFieldBand),
            DrawError::EmptyExtent { .. } | DrawError::ExtentTooLarge { .. } => {
                Self::Drawing(DrawingFailure::UnusableExtent)
            }
            DrawError::SingularTransform(_) => Self::Drawing(DrawingFailure::SingularTransform),
            DrawError::UnsortedGradientStops
            | DrawError::CoincidentLinearGradientEnds
            | DrawError::IdenticalConicalGradientCircles => {
                Self::Drawing(DrawingFailure::DegenerateGradient)
            }
            DrawError::PathTooDetailed { .. } => Self::Drawing(DrawingFailure::PathTooDetailed),
            DrawError::BlurTooWide { .. } => Self::Drawing(DrawingFailure::BlurTooWide),
            DrawError::RasterizeGlyph { .. } => Self::Drawing(DrawingFailure::GlyphMask),
            DrawError::UnregisteredProgram { .. } => {
                Self::Drawing(DrawingFailure::UnregisteredProgram)
            }
            DrawError::ProgramParameters { .. } => Self::Drawing(DrawingFailure::ProgramCallSize),
            DrawError::UnboundExternalImage(_) => {
                Self::Drawing(DrawingFailure::UnboundExternalImage)
            }
            DrawError::PixelBufferLength { .. }
            | DrawError::OptionalMaskMismatch { .. }
            | DrawError::TargetExtentMismatch { .. }
            | DrawError::UnfinishedFrameAfterTheDrawnOne { .. }
            | DrawError::MissingShape => Self::Drawing(DrawingFailure::MismatchedDrawState),
            DrawError::TargetBusy | DrawError::BackendFailed { .. } => {
                Self::Drawing(DrawingFailure::BackendFailed)
            }
        }
    }
}

impl From<NumberError> for DrawFailure {
    fn from(error: NumberError) -> Self {
        match error {
            NumberError::Negative | NumberError::NotWhole => {
                Self::Drawing(DrawingFailure::NumberOutsideItsBounds)
            }
            NumberError::NotFinite | NumberError::OutOfRange | NumberError::Count(_) => {
                Self::NumberRange
            }
        }
    }
}

#[cfg(test)]
mod tests;
