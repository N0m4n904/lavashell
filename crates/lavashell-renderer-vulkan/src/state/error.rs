// SPDX-License-Identifier: GPL-3.0-only
use super::Drawn;
use crate::Error;
use ash::vk;
use lavashell_core::surface::SurfaceId;
use lavashell_core::units::NumberError;
use lavashell_error_chain::next_step::{NamesNextStep, NextStep};
use lavashell_renderer::FramePlanError;
use lavashell_store::SelectionError;
use std::convert::Infallible;

#[derive(Debug, thiserror::Error)]
pub enum StateError {
    #[error("the Vulkan renderer could not start")]
    CreateRenderer(#[source] Error),
    #[error("the painter could not start")]
    CreatePainter(#[source] lavashell_renderer::Error),
    #[error("no drawing backend registered for swapchain images could start")]
    SelectDrawBackend(#[source] SelectionError<lavashell_draw::DrawError>),
    #[error("the Vulkan target of a surface could not be created")]
    CreateTarget(#[source] Error),
    #[error("the HDR metadata of a surface was rejected")]
    SetHdrMetadata(#[source] Error),
    #[error("the surface {0:?} is attached already")]
    AttachedTwice(SurfaceId),
    #[error("the surface {0:?} is not attached")]
    UnknownSurface(SurfaceId),
    #[error("no buffer of whole pixels covers the size of a surface")]
    BufferSize(#[source] NumberError),
    #[error("the contents of a drawn surface could not be checked")]
    ReadContents(#[source] Error),
    #[error("the scene images that the GPU is done with could not be released")]
    ReleaseSceneImports(#[source] Error),
    #[error("the completion of a scene could not be read")]
    SceneCompletion(#[source] Error),
    #[error("the scene source could not produce a scene")]
    ProduceScene(#[source] Error),
    #[error("the scene mailbox did not accept a produced scene")]
    PublishScene(#[source] Error),
}

fn error_chain_is_device_lost(mut current: Option<&(dyn std::error::Error + 'static)>) -> bool {
    while let Some(error) = current {
        if let Some(vulkan) = error.downcast_ref::<lavashell_vulkan::Error>()
            && vulkan.is_device_lost()
        {
            return true;
        }
        if let Some(renderer) = error.downcast_ref::<Error>()
            && renderer.is_device_lost()
        {
            return true;
        }
        if let Some(&result) = error.downcast_ref::<vk::Result>()
            && result == vk::Result::ERROR_DEVICE_LOST
        {
            return true;
        }
        current = error.source();
    }
    false
}

impl StateError {
    #[must_use]
    pub fn is_device_lost(&self) -> bool {
        match self {
            Self::SelectDrawBackend(SelectionError::NoneAvailable { failures }) => failures
                .iter()
                .any(|failure| error_chain_is_device_lost(Some(&failure.error))),
            other => error_chain_is_device_lost(Some(other)),
        }
    }
}

impl NamesNextStep for StateError {
    fn next_step(&self) -> NextStep {
        match self {
            Self::CreatePainter(error) => error.next_step(),
            Self::SelectDrawBackend(error) => error.next_step(),
            Self::CreateRenderer(error)
            | Self::CreateTarget(error)
            | Self::SetHdrMetadata(error)
            | Self::ReadContents(error)
            | Self::ReleaseSceneImports(error)
            | Self::SceneCompletion(error)
            | Self::ProduceScene(error)
            | Self::PublishScene(error) => error.next_step(),
            Self::AttachedTwice(_) | Self::UnknownSurface(_) | Self::BufferSize(_) => {
                NextStep::ReportTheFailure
            }
        }
    }
}

#[derive(Debug, thiserror::Error)]
pub enum StartError<S> {
    #[error(transparent)]
    State(#[from] StateError),
    #[error("the streams of the renderer could not start")]
    Streams(#[source] S),
}

impl<S: std::error::Error + 'static> StartError<S> {
    #[must_use]
    pub fn is_device_lost(&self) -> bool {
        match self {
            Self::State(error) => error.is_device_lost(),
            Self::Streams(error) => error_chain_is_device_lost(Some(error)),
        }
    }
}

impl StartError<Infallible> {
    pub(super) fn into_state(self) -> StateError {
        match self {
            Self::State(cause) => cause,
            Self::Streams(never) => match never {},
        }
    }
}

impl<S: NamesNextStep> NamesNextStep for StartError<S> {
    fn next_step(&self) -> NextStep {
        match self {
            Self::State(error) => error.next_step(),
            Self::Streams(error) => error.next_step(),
        }
    }
}

#[derive(Debug, thiserror::Error)]
pub enum FrameError<C> {
    #[error(transparent)]
    State(#[from] StateError),
    #[error("a frame could not be drawn")]
    Draw(#[source] Error),
    #[error("a frame could not be planned")]
    Plan(#[source] FramePlanError<Error>),
    #[error("the platform could not prepare the present of a frame")]
    Control(#[source] C),
}

impl<C: NamesNextStep> NamesNextStep for FrameError<C> {
    fn next_step(&self) -> NextStep {
        match self {
            Self::State(error) => error.next_step(),
            Self::Draw(error) => error.next_step(),
            Self::Plan(error) => error.next_step(),
            Self::Control(error) => error.next_step(),
        }
    }
}

#[derive(Debug, thiserror::Error)]
pub enum DrawError<C, S = Infallible> {
    #[error(transparent)]
    Frame(#[from] FrameError<C>),
    #[error(
        "the frame was drawn, but the frames of the streams drawn by it could not be imported or returned"
    )]
    StreamsOfShownFrame {
        drawn: Box<Drawn>,
        #[source]
        streams: Box<S>,
    },
    #[error("the frame failed, and the frames of the streams drawn by it failed too: {streams}")]
    FrameAndStreams {
        #[source]
        frame: FrameError<C>,
        streams: Box<S>,
    },
}

impl<C, S> From<StateError> for DrawError<C, S> {
    fn from(failure: StateError) -> Self {
        Self::Frame(FrameError::State(failure))
    }
}

impl<C, S> DrawError<C, S> {
    pub fn combine(
        frame: Result<Drawn, FrameError<C>>,
        streams: Result<(), S>,
    ) -> Result<Drawn, Self> {
        match (frame, streams) {
            (frame, Ok(())) => frame.map_err(Self::Frame),
            (Ok(drawn), Err(streams)) => Err(Self::StreamsOfShownFrame {
                drawn: Box::new(drawn),
                streams: Box::new(streams),
            }),
            (Err(frame), Err(streams)) => Err(Self::FrameAndStreams {
                frame,
                streams: Box::new(streams),
            }),
        }
    }
}

impl<C: NamesNextStep, S: NamesNextStep> NamesNextStep for DrawError<C, S> {
    fn next_step(&self) -> NextStep {
        match self {
            Self::Frame(frame) => frame.next_step(),
            Self::StreamsOfShownFrame { streams, .. } => streams.next_step(),
            Self::FrameAndStreams { frame, streams } => {
                let (frame_step, stream_step) = (frame.next_step(), streams.next_step());
                if frame_step == NextStep::ChangeTheScene {
                    stream_step
                } else if stream_step == NextStep::ReportTheFailure {
                    NextStep::ReportTheFailure
                } else {
                    frame_step
                }
            }
        }
    }
}

#[derive(Debug, thiserror::Error)]
pub enum CommitError<E> {
    #[error(transparent)]
    State(#[from] StateError),
    #[error("the platform could not commit the state of a surface")]
    Control(#[source] E),
}

impl<E: NamesNextStep> NamesNextStep for CommitError<E> {
    fn next_step(&self) -> NextStep {
        match self {
            Self::State(error) => error.next_step(),
            Self::Control(error) => error.next_step(),
        }
    }
}

#[cfg(test)]
mod tests;
