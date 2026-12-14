// SPDX-License-Identifier: GPL-3.0-only
use crate::native_api::ForeignImports;
use lavashell_core::prelude::StreamId;
use lavashell_error_chain::message_chain;
use lavashell_error_chain::next_step::{NamesNextStep, NextStep};
use lavashell_renderer::MultipleFailures;
use lavashell_renderer_vulkan::Error as RendererError;

#[derive(Debug, thiserror::Error)]
pub enum Error<P: ForeignImports> {
    #[error("cannot create the image reader of a stream")]
    CreateReader(#[source] P::MediaError),
    #[error("cannot listen for the buffers that the producer of a stream frees")]
    ListenForRemovals(#[source] P::MediaError),
    #[error("cannot listen for the frames of a stream")]
    ListenForFrames(#[source] P::MediaError),
    #[error("cannot get the native window of the image reader of a stream")]
    ReaderWindow(#[source] P::MediaError),
    #[error("cannot acquire a frame of a stream")]
    AcquireFrame(#[source] P::MediaError),
    #[error("cannot read the hardware buffer of a frame of a stream")]
    FrameBuffer(#[source] P::MediaError),
    #[error("cannot read the id of the hardware buffer of a frame of a stream")]
    BufferId(#[source] std::io::Error),
    #[error("cannot read the id of a buffer that the producer of a stream freed")]
    RemovedBufferId(#[source] std::io::Error),
    #[error("cannot read the crop of a frame of a stream")]
    FrameCrop(#[source] P::MediaError),
    #[error("cannot check whether the producer of a stream has written a frame")]
    PollAcquireFence(#[source] rustix::io::Errno),
    #[error("the Vulkan device cannot import the frames of streams")]
    Importer(#[source] RendererError),
    #[error("cannot read how the Vulkan device samples the buffer of a frame of a stream")]
    BufferProperties(#[source] P::PropertiesError),
    #[error("cannot import the buffer of a frame of a stream")]
    ImportBuffer(#[source] RendererError),
    #[error("cannot hand the frames of streams back to their producers")]
    HandBack(#[source] P::ReleaseError),
    #[error("cannot copy the release fence for a frame from a stream")]
    CopyReleaseFence(#[source] std::io::Error),
    #[error("cannot submit the completion of the GPU work that reads the frames of streams")]
    SubmitCompletion(#[source] RendererError),
    #[error("cannot read the completion of the GPU work that reads the frames of streams")]
    CompletionStatus(#[source] RendererError),
    #[error("cannot destroy the imports of frames that the GPU has finished with")]
    RetireImports(#[source] RendererError),
    #[error("no stream with the id {0:?} is attached to the renderer")]
    FindStream(StreamId),
    #[error("{}", in_order(.0))]
    Several(Vec<Error<P>>),
}

impl<P: ForeignImports> MultipleFailures for Error<P> {
    fn several(failures: Vec<Self>) -> Self {
        Self::Several(failures)
    }

    fn into_failures(self) -> Vec<Self> {
        match self {
            Self::Several(failures) => failures,
            failure => vec![failure],
        }
    }
}

impl<P: ForeignImports> NamesNextStep for Error<P> {
    fn next_step(&self) -> NextStep {
        match self {
            Self::Importer(error)
            | Self::ImportBuffer(error)
            | Self::SubmitCompletion(error)
            | Self::CompletionStatus(error)
            | Self::RetireImports(error) => error.next_step(),
            Self::Several(failures) => failures.as_slice().next_step(),
            Self::CopyReleaseFence(..) => NextStep::FreeSystemResources,
            Self::PollAcquireFence(errno) => {
                if *errno == rustix::io::Errno::NOMEM {
                    NextStep::FreeSystemResources
                } else {
                    NextStep::ReportTheFailure
                }
            }
            Self::CreateReader(..)
            | Self::ListenForRemovals(..)
            | Self::ListenForFrames(..)
            | Self::ReaderWindow(..)
            | Self::BufferId(..)
            | Self::RemovedBufferId(..)
            | Self::FindStream(..) => NextStep::ReportTheFailure,
            Self::AcquireFrame(..)
            | Self::FrameBuffer(..)
            | Self::FrameCrop(..)
            | Self::BufferProperties(..)
            | Self::HandBack(..) => NextStep::ChangeTheStreamProducer,
        }
    }
}

fn in_order<P: ForeignImports>(failures: &[Error<P>]) -> String {
    let chains: Vec<_> = failures.iter().map(message_chain).collect();
    chains.join("; after that, ")
}
