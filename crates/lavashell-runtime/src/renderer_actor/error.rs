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
pub enum DeviceLossCause<C: SurfaceControl, B: RendererBackend<C>> {
    #[error("a surface could not be attached")]
    Attach(#[source] SurfaceError<C, B>),
    #[error("the outline of a surface could not be set")]
    Outline(#[source] SurfaceError<C, B>),
    #[error("a frame could not be drawn")]
    Draw(#[source] SurfaceDrawError<C, B>),
    #[error("the contents of a drawn surface could not be checked")]
    ReadContents(#[source] SurfaceError<C, B>),
    #[error("the scene source could not advance")]
    AdvanceScene(#[source] SurfaceError<C, B>),
    #[error("the device was already reported lost before the next renderer operation")]
    ReportedLost,
}

impl<C: SurfaceControl, B: RendererBackend<C>> fmt::Debug for DeviceLossCause<C, B> {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Attach(error) => formatter.debug_tuple("Attach").field(error).finish(),
            Self::Outline(error) => formatter.debug_tuple("Outline").field(error).finish(),
            Self::Draw(error) => formatter.debug_tuple("Draw").field(error).finish(),
            Self::ReadContents(error) => {
                formatter.debug_tuple("ReadContents").field(error).finish()
            }
            Self::AdvanceScene(error) => {
                formatter.debug_tuple("AdvanceScene").field(error).finish()
            }
            Self::ReportedLost => formatter.write_str("ReportedLost"),
        }
    }
}

impl<C: SurfaceControl, B: RendererBackend<C>> NamesNextStep for DeviceLossCause<C, B>
where
    SurfaceError<C, B>: NamesNextStep,
    SurfaceDrawError<C, B>: NamesNextStep,
{
    fn next_step(&self) -> NextStep {
        match self {
            Self::Attach(error)
            | Self::Outline(error)
            | Self::ReadContents(error)
            | Self::AdvanceScene(error) => error.next_step(),
            Self::Draw(error) => error.next_step(),
            Self::ReportedLost => NextStep::UpdateGraphicsDriver,
        }
    }
}

#[derive(thiserror::Error)]
pub enum RendererError<C: SurfaceControl, B: RendererBackend<C>> {
    #[error("the renderer could not start")]
    Start(#[source] B::StartError),
    #[error("cannot restore the GPU device because the device is lost")]
    RestoreDeviceLost(#[source] B::StartError),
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
    #[error("a replacement GPU device was lost before completing a frame")]
    ReplacementLostBeforeFirstFrame {
        #[source]
        cause: DeviceLossCause<C, B>,
    },
    #[error(
        "the platform sent a control message for the surface {0:?}, which does not have a control attached"
    )]
    UnknownSurface(SurfaceId),
    #[error("the surface {0:?} is already attached")]
    AttachedTwice(SurfaceId),
}

impl<C: SurfaceControl, B: RendererBackend<C>> fmt::Debug for RendererError<C, B> {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::ReplacementLostBeforeFirstFrame { cause } => formatter
                .debug_struct("ReplacementLostBeforeFirstFrame")
                .field("cause", cause)
                .finish(),
            Self::Start(error) => formatter.debug_tuple("Start").field(error).finish(),
            Self::RestoreDeviceLost(error) => formatter
                .debug_tuple("RestoreDeviceLost")
                .field(error)
                .finish(),
            Self::Attach(error) => formatter.debug_tuple("Attach").field(error).finish(),
            Self::Outline(error) => formatter.debug_tuple("Outline").field(error).finish(),
            Self::Draw(error) => formatter.debug_tuple("Draw").field(error).finish(),
            Self::ReadContents(error) => {
                formatter.debug_tuple("ReadContents").field(error).finish()
            }
            Self::CommitState(error) => formatter.debug_tuple("CommitState").field(error).finish(),
            Self::AdvanceScene(error) => {
                formatter.debug_tuple("AdvanceScene").field(error).finish()
            }
            Self::UnknownSurface(surface) => formatter
                .debug_tuple("UnknownSurface")
                .field(surface)
                .finish(),
            Self::AttachedTwice(surface) => formatter
                .debug_tuple("AttachedTwice")
                .field(surface)
                .finish(),
        }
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
            Self::Start(error) | Self::RestoreDeviceLost(error) => error.next_step(),
            Self::Attach(error)
            | Self::Outline(error)
            | Self::ReadContents(error)
            | Self::AdvanceScene(error) => error.next_step(),
            Self::Draw(error) => error.next_step(),
            Self::CommitState(error) => error.next_step(),
            Self::ReplacementLostBeforeFirstFrame { cause } => cause.next_step(),
            Self::UnknownSurface(_) | Self::AttachedTwice(_) => NextStep::ReportTheFailure,
        }
    }
}
