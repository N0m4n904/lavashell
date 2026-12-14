// SPDX-License-Identifier: GPL-3.0-only

use crate::paint::StreamRejection;
use crate::{Error, Painter};
use lavashell_error_chain::message_chain;
use lavashell_error_chain::next_step::{NamesNextStep, NextStep};
use std::{cell::RefCell, collections::BTreeMap, fmt, num::NonZeroU64, rc::Rc};

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum DrawFailure {
    ImageSize,
    ImageUndecodable,
    ImagePixels,
    ImageIds,
    StreamUnbound,
    StreamStale,
    StreamRejected(StreamRejection),
    NumberRange,
    Drawing(DrawingFailure),
    GradientWithoutStops,
    SystemFonts,
    NoFamily,
    MisplacedTextSpan,
    TextTooLong,
    TextShaping,
    FaceIds,
    ColorGlyph,
    UnregisteredSourceFilter,
    UnregisteredShaderFill,
}

impl NamesNextStep for DrawFailure {
    fn next_step(&self) -> NextStep {
        match self {
            Self::StreamRejected(StreamRejection::ImportFailed) => NextStep::FreeGpuMemory,
            Self::Drawing(failure) => failure.next_step(),
            Self::StreamRejected(
                StreamRejection::TooLarge
                | StreamRejection::UnusableBuffer
                | StreamRejection::BufferFormat(_)
                | StreamRejection::CropOutside,
            ) => NextStep::ChangeTheStreamProducer,
            Self::SystemFonts
            | Self::NoFamily
            | Self::TextShaping
            | Self::ColorGlyph
            | Self::ImageIds
            | Self::FaceIds
            | Self::UnregisteredSourceFilter
            | Self::UnregisteredShaderFill => NextStep::ReportTheFailure,
            Self::ImageSize
            | Self::ImageUndecodable
            | Self::ImagePixels
            | Self::StreamUnbound
            | Self::StreamStale
            | Self::NumberRange
            | Self::GradientWithoutStops
            | Self::MisplacedTextSpan
            | Self::TextTooLong => NextStep::ChangeTheScene,
        }
    }
}

impl fmt::Display for DrawFailure {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let message = match self {
            Self::ImageSize => {
                "an image declares another size than its decoded pixels, so the renderer leaves out \
                 the image"
            }
            Self::ImageUndecodable => {
                "an image has encoded bytes that the renderer cannot decode, so the renderer leaves \
                 out the image"
            }
            Self::ImagePixels => {
                "an image has more pixels than the largest image the renderer draws, so the \
                 renderer does not decode it and leaves it out"
            }
            Self::ImageIds => {
                "the process has used up its image ids, so the renderer leaves out each image it \
                 has not decoded yet"
            }
            Self::StreamUnbound => {
                "the program paints a stream image without a frame bound for the stream that the \
                 image shows, so the renderer leaves out the image"
            }
            Self::StreamStale => {
                "a stream image belongs to another frame than the frame bound for the stream, so \
                 the renderer leaves out the image"
            }
            Self::StreamRejected(rejection) => return fmt::Display::fmt(&rejection, f),
            Self::Drawing(failure) => return fmt::Display::fmt(&failure, f),
            Self::NumberRange => {
                "a length, a color or another number of a draw lies beyond the range of the \
                 floats that the GPU uses, so the renderer leaves out the draw"
            }
            Self::GradientWithoutStops => {
                "a gradient has no colour stops, so the renderer leaves out the draw it fills"
            }
            Self::SystemFonts => {
                "the renderer cannot list the system fonts, so it draws text only in the fonts \
                 the app registers"
            }
            Self::NoFamily => {
                "none of the font families listed for a text has a face, so the renderer cannot \
                 draw its glyphs"
            }
            Self::MisplacedTextSpan => {
                "a text span is empty, reaches beyond its text, splits a character or overlaps an \
                 earlier span, so the renderer shows its part of the text in the style of the text"
            }
            Self::TextTooLong => {
                "a text is longer than the shaper can address, so the renderer leaves out the text"
            }
            Self::FaceIds => {
                "the process has used up its font face ids, so the renderer leaves out each text \
                 in a face it has not loaded yet"
            }
            Self::TextShaping => {
                "a text cannot be shaped with its font, so the renderer leaves out the text"
            }
            Self::ColorGlyph => {
                "a color glyph of a font cannot be painted from its color table, so the renderer \
                 leaves out the text"
            }
            Self::UnregisteredSourceFilter => {
                "a layer names a source filter that no program registered, so the renderer leaves \
                 out the layer"
            }
            Self::UnregisteredShaderFill => {
                "a shape names a shader fill that no program registered, so the renderer leaves \
                 out the fill"
            }
        };
        f.write_str(message)
    }
}

impl std::error::Error for DrawFailure {}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct DrawFailures(BTreeMap<DrawFailure, NonZeroU64>);

impl DrawFailures {
    #[must_use]
    pub fn count(&self, failure: DrawFailure) -> u64 {
        self.0.get(&failure).map_or(0, |count| count.get())
    }

    pub fn iter(&self) -> impl Iterator<Item = (DrawFailure, NonZeroU64)> + '_ {
        self.0.iter().map(|(failure, count)| (*failure, *count))
    }

    #[must_use]
    pub fn total(&self) -> u64 {
        (self.0.values()).fold(0, |total, count| total.saturating_add(count.get()))
    }

    fn add(&mut self, failure: DrawFailure) {
        let _earlier_count = (self.0)
            .entry(failure)
            .and_modify(|count| *count = count.saturating_add(1))
            .or_insert(NonZeroU64::MIN);
    }
}

impl FromIterator<DrawFailure> for DrawFailures {
    fn from_iter<I: IntoIterator<Item = DrawFailure>>(failures: I) -> Self {
        let mut counted = Self::default();
        for failure in failures {
            counted.add(failure);
        }
        counted
    }
}

#[derive(Default)]
struct RecordedFailures {
    since_start: BTreeMap<DrawFailure, u64>,
    unreported: DrawFailures,
}

#[derive(Clone, Default)]
pub(crate) struct Failures(Rc<RefCell<RecordedFailures>>);

impl Failures {
    pub fn record(&self, failure: DrawFailure) {
        self.log(failure, None);
    }

    pub fn record_caused(&self, failure: DrawFailure, cause: &(dyn std::error::Error + 'static)) {
        self.log(failure, Some(cause));
    }

    pub fn take_unreported(&self) -> DrawFailures {
        std::mem::take(&mut self.0.borrow_mut().unreported)
    }

    fn log(&self, failure: DrawFailure, cause: Option<&(dyn std::error::Error + 'static)>) {
        let count = self.tally(failure);
        if !count.is_power_of_two() {
            return;
        }
        let next_step = (cause.and_then(<dyn std::error::Error>::downcast_ref::<Error>))
            .map_or(failure.next_step(), Error::next_step);
        let cause = fmt::from_fn(|f| match cause {
            Some(cause) => write!(f, "; the cause this time: {}", message_chain(cause)),
            None => Ok(()),
        });
        log::warn!(
            "{failure}{cause} (recorded {count} times since the renderer started; the renderer logs \
             it each time the count doubles). {next_step}"
        );
    }

    fn tally(&self, failure: DrawFailure) -> u64 {
        let mut recorded = self.0.borrow_mut();
        recorded.unreported.add(failure);
        let count = recorded.since_start.entry(failure).or_default();
        *count += 1;
        *count
    }
}

impl Painter {
    pub fn take_draw_failures(&self) -> DrawFailures {
        self.failures.take_unreported()
    }

    pub fn record_rejected_scene(&self, error: &(dyn std::error::Error + 'static)) {
        self.failures
            .record_caused(DrawFailure::of_error(error), error);
    }
}

mod drawing;
#[cfg(test)]
pub(crate) mod recorded_counts;

pub use drawing::DrawingFailure;

#[cfg(test)]
mod tests;
