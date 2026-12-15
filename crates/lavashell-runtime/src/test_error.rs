// SPDX-License-Identifier: GPL-3.0-only

use crate::renderer_actor::{RendererError, RendererStopped};
use crate::run::RunError;
use crate::scene_pipeline::BuilderReport;
use crate::test_host::{MeasuringRenderCpu, PresentingAtFrameTime, ReceivingState, StandIn};
use crate::test_renderer::TestBackend;
use crate::view_actor::ViewError;
use lavashell_actor::{Closed, JoinError, SpawnError};
use lavashell_core::animation::PlaybackRateError;
use lavashell_core::frame::{FrameIntervalIsZero, ThreadCpuClockError};
use lavashell_core::transfer::TransferError;
use lavashell_core::units::NumberError;
use lavashell_core::view::FrameError;
use lavashell_core::window::ExportedIdentifierRefusal;
use lavashell_ids::IdsExhausted;
use lavashell_test_fixtures::FrameFailure;
use lavashell_test_platform_stand_ins::NoControl;
use rustix::io::Errno;
use std::io;
use std::sync::Arc;
use std::sync::mpsc::RecvError;

#[derive(Debug, thiserror::Error)]
pub(crate) enum TestError {
    #[error("a view could not frame")]
    Frame(#[from] FrameError),
    #[error("a view failed to send a frame to the scene builder")]
    SendFrame(#[from] FrameError<Closed>),
    #[error("a frame of a view failed")]
    FrameFailure(#[from] FrameFailure),
    #[error("a number is not valid")]
    Number(#[from] NumberError),
    #[error("a playback rate is not valid")]
    PlaybackRate(#[from] PlaybackRateError),
    #[error("a frame interval is zero")]
    FrameInterval(#[from] FrameIntervalIsZero),
    #[error("the ids of the test ran out")]
    Ids(#[from] IdsExhausted),
    #[error("a mailbox of the test closed")]
    Closed(#[from] Closed),
    #[error("the run failed")]
    Run(#[from] RunError<StandIn>),
    #[error("the app is not set up to run")]
    Setup(#[from] crate::app::SetupError),
    #[error("a view failed")]
    View(#[from] ViewError),
    #[error("a channel of the test closed before it sent a value")]
    Receive(#[from] RecvError),
    #[error("a file descriptor could not be created")]
    Descriptor(#[from] Errno),
    #[error(transparent)]
    AccessibilityTest(#[from] crate::accessibility::test_error::AccessibilityTestError),
    #[error(transparent)]
    TestLog(#[from] crate::test_log::TestLogError),
    #[error(transparent)]
    PanelsTest(#[from] crate::panels::test_error::PanelsTestError),
    #[error(transparent)]
    SurfaceRecordsTest(#[from] crate::surface_records::test_error::SurfaceRecordsTestError),
    #[error(transparent)]
    Watches(#[from] crate::watches::Error),
    #[error("the clipboard failed")]
    Clipboard(#[from] crate::clipboard::Error),
    #[error("the surface records failed")]
    Records(#[from] crate::surface_records::Error),
    #[error("the transfer data is not valid")]
    Transfer(#[from] TransferError),
    #[error("a preedit could not be made")]
    Preedit(#[from] lavashell_core::input_method::PreeditError),
    #[error("the exported window identifier is not valid")]
    ExportedIdentifier(#[from] ExportedIdentifierRefusal),
    #[error("a pipe or socket of the test failed")]
    Pipe(#[from] io::Error),
    #[error("the deadline receiver failed")]
    DeadlineReceiver(#[from] crate::deadline_receiver::Error),
    #[error("the session lock failed")]
    SessionLock(#[from] crate::session_lock::Error),
    #[error("a transfer through a pipe failed")]
    PipeTransfer(#[from] crate::pipe_transfers::Error),
    #[error("the platform facts could not be sent")]
    Facts(#[from] crate::platform_facts::Error),
    #[error(transparent)]
    Scheduler(#[from] crate::scheduler::tests::MissingOutput),
    #[error("the scheduler could not start or stop")]
    SchedulerActor(#[from] crate::scheduler_actor::Error),
    #[error("the renderer could not start")]
    RendererStart(#[from] SpawnError<RendererError<NoControl, TestBackend>>),
    #[error("the renderer failed")]
    RendererJoin(#[from] JoinError<RendererError<NoControl, TestBackend>>),
    #[error("the renderer of a surface that presents at frame times could not start")]
    PresentingRendererStart(#[from] SpawnError<RendererError<PresentingAtFrameTime, TestBackend>>),
    #[error("the renderer of a surface that presents at frame times failed")]
    PresentingRendererJoin(#[from] JoinError<RendererError<PresentingAtFrameTime, TestBackend>>),
    #[error("the renderer of a surface that measures its render CPU could not start")]
    MeasuringRendererStart(#[from] SpawnError<RendererError<MeasuringRenderCpu, TestBackend>>),
    #[error("the renderer of a surface that measures its render CPU failed")]
    MeasuringRendererJoin(#[from] JoinError<RendererError<MeasuringRenderCpu, TestBackend>>),
    #[error("the renderer of a surface that receives its state failed to start")]
    ReceivingRendererStart(#[from] SpawnError<RendererError<ReceivingState, TestBackend>>),
    #[error("the renderer of a surface that receives its state failed")]
    ReceivingRendererJoin(#[from] JoinError<RendererError<ReceivingState, TestBackend>>),
    #[error("a window outline could not be traced")]
    Outline(#[from] lavashell_renderer::OutlineError),
    #[error("a scene could not be built")]
    Scene(#[from] lavashell_core::scene::tree::ApplyError),
    #[error("the drawing library refused the registered programs")]
    Programs(#[from] lavashell_draw::ProgramRegisteredTwice),
    #[error("the renderer stopped")]
    RendererStopped(#[from] RendererStopped),
    #[error("a painter could not be created")]
    Painter(#[from] lavashell_renderer::Error),
    #[error("the scene pipeline failed to start")]
    ScenePipeline(#[from] crate::scene_pipeline::Error),
    #[error("the scene pipeline stopped with a failure")]
    SceneStopped(#[from] Arc<crate::scene_pipeline::Error>),
    #[error("the scene builder sent another report: {0:?}")]
    UnexpectedReport(BuilderReport),
    #[error(transparent)]
    Cache(#[from] lavashell_platform::CacheError),
    #[error("the memory cache store actor could not start")]
    CacheStoreStart(#[from] SpawnError<std::convert::Infallible>),
    #[error("{0} is missing")]
    Missing(&'static str),
}

pub(crate) type TestResult<T = ()> = Result<T, TestError>;

pub(crate) fn negative_cpu_time() -> TestResult<ThreadCpuClockError> {
    let negative = (u32::try_from(-1_i64).err())
        .ok_or(TestError::Missing("the error of a negative CPU time"))?;
    Ok(ThreadCpuClockError::from(negative))
}
