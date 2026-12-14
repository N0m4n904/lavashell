// SPDX-License-Identifier: GPL-3.0-only
use super::StartedRenderer;
use lavashell_core::surface::SurfaceId;
use lavashell_error_chain::next_step::{NamesNextStep, NextStep};
use lavashell_platform::{Backend, Platform, RendererBackend, SurfaceControl, SurfaceRenderer};
use std::fmt;

pub type PlatformRendererError<P> =
    RendererError<<P as Platform>::Control, <P as Platform>::Backend>;

type SurfaceError<C, B> = <StartedRenderer<C, B> as SurfaceRenderer<
    C,
    <B as Backend>::Surface,
    <B as Backend>::Streams,
>>::Error;

type SurfaceDrawError<C, B> = <StartedRenderer<C, B> as SurfaceRenderer<
    C,
    <B as Backend>::Surface,
    <B as Backend>::Streams,
>>::DrawError;

type SurfaceCommitError<C, B> = <StartedRenderer<C, B> as SurfaceRenderer<
    C,
    <B as Backend>::Surface,
    <B as Backend>::Streams,
>>::CommitError;

#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
#[error("the renderer stopped")]
pub struct RendererStopped;

#[derive(thiserror::Error)]
pub enum RendererError<C: SurfaceControl, B: RendererBackend<C>> {
    #[error("the renderer could not start")]
    Start(#[source] B::StartError),
    #[error("a surface could not be attached")]
    Attach(#[source] SurfaceError<C, B>),
    #[error("the outline of a surface could not be set")]
    Outline(#[source] SurfaceError<C, B>),
    #[error("a frame could not be drawn")]
    Draw(#[source] SurfaceDrawError<C, B>),
    #[error("the contents of a drawn surface could not be checked")]
    ReadContents(#[source] SurfaceError<C, B>),
    #[error("the state of a surface could not be committed without a frame")]
    CommitState(#[source] SurfaceCommitError<C, B>),
    #[error("the scene source could not advance")]
    AdvanceScene(#[source] SurfaceError<C, B>),
    #[error(
        "the platform sent a control message for the surface {0:?}, which does not have a control attached"
    )]
    UnknownSurface(SurfaceId),
    #[error("the surface {0:?} is already attached")]
    AttachedTwice(SurfaceId),
}

impl<C: SurfaceControl, B: RendererBackend<C>> fmt::Debug for RendererError<C, B> {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        let (name, source): (&str, &dyn fmt::Debug) = match self {
            Self::Start(error) => ("Start", error),
            Self::Attach(error) => ("Attach", error),
            Self::Outline(error) => ("Outline", error),
            Self::Draw(error) => ("Draw", error),
            Self::ReadContents(error) => ("ReadContents", error),
            Self::CommitState(error) => ("CommitState", error),
            Self::AdvanceScene(error) => ("AdvanceScene", error),
            Self::UnknownSurface(surface) => ("UnknownSurface", surface),
            Self::AttachedTwice(surface) => ("AttachedTwice", surface),
        };
        formatter.debug_tuple(name).field(source).finish()
    }
}

impl<C: SurfaceControl, B: RendererBackend<C>> NamesNextStep for RendererError<C, B>
where
    B::StartError: NamesNextStep,
    SurfaceError<C, B>: NamesNextStep,
    SurfaceDrawError<C, B>: NamesNextStep,
    SurfaceCommitError<C, B>: NamesNextStep,
{
    fn next_step(&self) -> NextStep {
        match self {
            Self::Start(error) => error.next_step(),
            Self::Attach(error)
            | Self::Outline(error)
            | Self::ReadContents(error)
            | Self::AdvanceScene(error) => error.next_step(),
            Self::Draw(error) => error.next_step(),
            Self::CommitState(error) => error.next_step(),
            Self::UnknownSurface(_) | Self::AttachedTwice(_) => NextStep::ReportTheFailure,
        }
    }
}
