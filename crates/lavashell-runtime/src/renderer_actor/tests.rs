// SPDX-License-Identifier: GPL-3.0-only
mod recovery;
mod work_duration;
use super::*;
use crate::controls_actor::ControlsError;
use crate::test_error::{TestError, TestResult};
use crate::test_host::{
    MeasuringRenderCpu, PresentingAtFrameTime, ReceivedState, ReceivingState, attachment,
    renderer_setup,
};
use crate::test_renderer::{DeviceLoss, TestBackend};
use lavashell_actor::{SystemClock, mailbox};
use lavashell_core::effects::Backdrop;
use lavashell_core::geometry::{PixelScale, PixelSize, Rect, Size, Viewport};
use lavashell_core::scene::DrawCommand;
use lavashell_core::surface::{SurfaceChange, SurfaceState};
use lavashell_core::units::{Density, DpExt};
use lavashell_ids::IdsExhausted;
use lavashell_renderer::Painter;
use lavashell_test_fixtures::{issued_surface_id, tree_with_leaf};
use lavashell_test_platform_stand_ins::NoControl;
use std::sync::mpsc;

type TestInput = RendererInput<NoControl, TestBackend>;

fn start() -> Result<
    (
        Renderer<NoControl, TestBackend>,
        mpsc::Receiver<RendererOutput>,
    ),
    TestError,
> {
    start_on(TestBackend::default())
}

fn start_on<C: SurfaceControl>(
    backend: TestBackend,
) -> Result<(Renderer<C, TestBackend>, mpsc::Receiver<RendererOutput>), TestError>
where
    TestError: From<SpawnError<RendererError<C, TestBackend>>>,
{
    let (outputs, received) = mpsc::channel();
    let observer = move |output: RendererOutput| outputs.send(output).map_err(|_unsent| Closed);
    let setup = renderer_setup();
    let clock = Arc::new(SystemClock::start());
    let observer = Box::new(observer);
    let renderer = Renderer::start(&ActorHome::Threads, backend, setup, clock, None, observer)?;
    Ok((renderer, received))
}

fn empty_scene() -> Arc<BuiltSurface> {
    BuiltSurface::empty()
}

fn viewport() -> Viewport {
    Viewport::new(Size::new(4.dp(), 4.dp()), Density::ONE)
}

fn scaled(scale: PixelScale) -> ScaledViewport {
    ScaledViewport {
        viewport: viewport(),
        scale,
    }
}

fn render_at(surface: u64, sequence: u64, scale: PixelScale) -> Result<TestInput, IdsExhausted> {
    Ok(RendererInput::Render {
        surface: issued_surface_id(surface)?,
        time: FrameTime {
            sequence,
            ..FrameTime::default()
        },
        scaled_viewport: scaled(scale),
        built: empty_scene(),
    })
}

fn render(surface: u64, sequence: u64) -> Result<TestInput, IdsExhausted> {
    render_at(surface, sequence, PixelScale::SQUARE)
}

fn attach(surface: u64) -> Result<TestInput, IdsExhausted> {
    Ok(RendererInput::Surface(attachment(
        issued_surface_id(surface)?,
        NoControl,
    )))
}

fn outline(surface: u64) -> Result<TestInput, IdsExhausted> {
    Ok(RendererInput::Outline {
        surface: issued_surface_id(surface)?,
        outline: None,
    })
}

fn backdrop_blur<C: SurfaceControl>(
    surface: u64,
) -> Result<RendererInput<C, TestBackend>, IdsExhausted> {
    Ok(RendererInput::BackdropBlur {
        surface: issued_surface_id(surface)?,
        window_outline: None,
    })
}

fn control(surface: u64) -> Result<TestInput, IdsExhausted> {
    Ok(RendererInput::Surface(SurfaceAttachment::Control {
        surface: issued_surface_id(surface)?,
        message: (),
    }))
}

fn detach<C: SurfaceControl>(surface: u64) -> Result<RendererInput<C, TestBackend>, IdsExhausted> {
    Ok(RendererInput::Surface(SurfaceAttachment::Detach(
        issued_surface_id(surface)?,
    )))
}

fn drawn_outcome(
    outputs: &mpsc::Receiver<RendererOutput>,
) -> Result<Option<FrameOutcome>, mpsc::RecvError> {
    loop {
        match outputs.recv()? {
            RendererOutput::Rendered(frame) => return Ok(Some(frame.drawn.outcome)),
            RendererOutput::ContentsLost(_) => {}
            RendererOutput::Committed(..)
            | RendererOutput::Retired(_)
            | RendererOutput::SceneWake(_) => return Ok(None),
        }
    }
}

fn drawn_with_lost_contents(
    outputs: &mpsc::Receiver<RendererOutput>,
) -> Result<(Option<FrameOutcome>, Vec<SurfaceId>), mpsc::RecvError> {
    let mut lost = Vec::new();
    loop {
        match outputs.recv()? {
            RendererOutput::Rendered(frame) => return Ok((Some(frame.drawn.outcome), lost)),
            RendererOutput::ContentsLost(surface) => lost.push(surface),
            RendererOutput::Committed(..)
            | RendererOutput::Retired(_)
            | RendererOutput::SceneWake(_) => return Ok((None, lost)),
        }
    }
}

fn stream_task(task: impl FnOnce(&mut (), &Painter) + Send + 'static) -> TestInput {
    RendererInput::Streams(Box::new(task))
}

#[derive(Debug, PartialEq, Eq)]
enum Taken {
    Render(u64, u64),
    Outline(u64),
    BackdropBlur(u64),
    Control(u64),
    CommitState(u64),
    AdvanceScene,
    Detach(u64),
    Attach,
    Streams,
    ServiceExportedSurfaces,
    GpuProgress,
    Stop,
}

impl Taken {
    fn of(input: &TestInput) -> Self {
        match input {
            RendererInput::Render { surface, time, .. } => {
                Self::Render(surface.get(), time.sequence)
            }
            RendererInput::Outline { surface, .. } => Self::Outline(surface.get()),
            RendererInput::BackdropBlur { surface, .. } => Self::BackdropBlur(surface.get()),
            RendererInput::Surface(SurfaceAttachment::Control { surface, .. }) => {
                Self::Control(surface.get())
            }
            RendererInput::CommitState { surface, .. } => Self::CommitState(surface.get()),
            RendererInput::AdvanceScene { .. } => Self::AdvanceScene,
            RendererInput::Surface(SurfaceAttachment::Detach(surface)) => {
                Self::Detach(surface.get())
            }
            RendererInput::Surface(SurfaceAttachment::Attach(_)) => Self::Attach,
            RendererInput::Streams(_) => Self::Streams,
            RendererInput::ServiceExportedSurfaces => Self::ServiceExportedSurfaces,
            RendererInput::GpuProgress => Self::GpuProgress,
            RendererInput::Stop => Self::Stop,
        }
    }
}

fn taken(inputs: impl IntoIterator<Item = TestInput>) -> Result<Vec<Taken>, Closed> {
    let (sender, receiver) = mailbox();
    for input in inputs {
        sender.deliver(input)?;
    }
    Ok(receiver.take()?.iter().map(Taken::of).collect())
}

#[test]
fn a_later_frame_or_outline_of_a_surface_replaces_one_not_handled_yet() -> TestResult {
    let inputs = [
        render(1, 1)?,
        outline(1)?,
        render(2, 1)?,
        render(1, 2)?,
        outline(1)?,
    ];
    assert_eq!(
        taken(inputs)?,
        [Taken::Render(2, 1), Taken::Render(1, 2), Taken::Outline(1)]
    );
    Ok(())
}

#[test]
fn a_later_backdrop_blur_of_a_surface_replaces_one_not_handled_yet() -> TestResult {
    let inputs = [
        backdrop_blur(1)?,
        render(1, 1)?,
        backdrop_blur(2)?,
        backdrop_blur(1)?,
    ];
    assert_eq!(
        taken(inputs)?,
        [
            Taken::Render(1, 1),
            Taken::BackdropBlur(2),
            Taken::BackdropBlur(1)
        ]
    );
    Ok(())
}

#[test]
fn a_message_a_commit_or_a_detach_keeps_the_frames_on_either_side() -> TestResult {
    let commit = RendererInput::CommitState {
        surface: issued_surface_id(1)?,
        built: empty_scene(),
    };
    let inputs = [
        render(1, 1)?,
        control(1)?,
        render(1, 2)?,
        commit,
        render(1, 3)?,
        detach(1)?,
        render(1, 4)?,
    ];
    let expected = [
        Taken::Render(1, 1),
        Taken::Control(1),
        Taken::Render(1, 2),
        Taken::CommitState(1),
        Taken::Render(1, 3),
        Taken::Detach(1),
        Taken::Render(1, 4),
    ];
    assert_eq!(taken(inputs)?, expected);
    Ok(())
}

#[test]
fn a_stream_task_keeps_the_frames_on_either_side() -> TestResult {
    let inputs = [render(1, 1)?, stream_task(|(), _| {}), render(1, 2)?];
    let expected = [Taken::Render(1, 1), Taken::Streams, Taken::Render(1, 2)];
    assert_eq!(taken(inputs)?, expected);
    Ok(())
}

#[test]
fn a_later_scene_advance_replaces_one_not_handled_yet() -> TestResult {
    let advance = || RendererInput::AdvanceScene(scaled(PixelScale::SQUARE));
    let inputs = [advance(), render(1, 1)?, advance()];
    assert_eq!(taken(inputs)?, [Taken::Render(1, 1), Taken::AdvanceScene]);
    Ok(())
}

#[test]
fn the_scene_deadline_is_reported_only_when_an_input_changes_it() {
    let passed = Duration::from_secs(1);
    let later = passed + Duration::from_millis(16);
    assert!(scene_wake(Some(passed), Some(passed)).is_none());
    assert!(scene_wake(None, None).is_none());
    assert!(matches!(
        scene_wake(Some(passed), Some(later)),
        Some(RendererOutput::SceneWake(Some(wake))) if wake == later
    ));
    assert!(matches!(
        scene_wake(Some(passed), None),
        Some(RendererOutput::SceneWake(None))
    ));
}

#[test]
fn a_detached_surface_is_reported_after_the_inputs_sent_before_it() -> TestResult {
    let surface = issued_surface_id(3)?;
    let (mut renderer, outputs) = start()?;
    renderer.send(attach(3)?)?;
    renderer.send(control(3)?)?;
    renderer.send(detach(3)?)?;
    assert!(matches!(
        outputs.recv()?,
        RendererOutput::Retired(retired) if retired == surface
    ));
    assert!(matches!(
        renderer.stop_and_wait(),
        JoinAttempt::Ended(Ok(()))
    ));
    Ok(())
}

#[test]
fn each_frame_is_drawn_at_the_scale_that_it_carries() -> TestResult {
    let (mut renderer, outputs) = start()?;
    renderer.send(attach(1)?)?;
    let wide = PixelScale::filling(viewport(), PixelSize::new(8, 4))?;
    for (sequence, scale) in [(1, wide), (2, PixelScale::SQUARE)] {
        renderer.send(render_at(1, sequence, scale)?)?;
        assert!(matches!(
            outputs.recv()?,
            RendererOutput::Rendered(frame)
                if frame.scaled_viewport.scale == scale && frame.contents == SurfaceContents::Current
        ));
    }
    assert!(matches!(
        renderer.stop_and_wait(),
        JoinAttempt::Ended(Ok(()))
    ));
    Ok(())
}

#[test]
fn a_stream_task_runs_on_the_renderer_with_its_streams() -> TestResult {
    let (mut renderer, _outputs) = start()?;
    let (ran, received) = mpsc::channel();
    renderer.send(stream_task(move |(), _| {
        let _test_waits_below = ran.send(());
    }))?;
    received.recv()?;
    assert!(matches!(
        renderer.stop_and_wait(),
        JoinAttempt::Ended(Ok(()))
    ));
    Ok(())
}

#[test]
fn a_failed_commit_ends_the_renderer_and_stop_returns_the_failure() -> TestResult {
    let surface = issued_surface_id(2)?;
    let (mut renderer, outputs) = start()?;
    let commit = RendererInput::CommitState {
        surface,
        built: empty_scene(),
    };
    renderer.send(commit)?;
    assert!(matches!(
        renderer.stop_and_wait(),
        JoinAttempt::Ended(Err(JoinError::Failed(RendererError::CommitState(
            ControlsError::UnknownSurface(unknown)
        )))) if unknown == surface
    ));
    assert!(outputs.recv().is_err());
    Ok(())
}

#[test]
fn a_message_to_the_control_of_a_surface_without_one_ends_the_renderer_with_a_failure() -> TestResult
{
    let surface = issued_surface_id(3)?;
    let (mut renderer, outputs) = start()?;
    renderer.send(control(3)?)?;
    assert!(matches!(
        renderer.stop_and_wait(),
        JoinAttempt::Ended(Err(JoinError::Failed(RendererError::UnknownSurface(unknown)))) if unknown == surface
    ));
    assert!(outputs.recv().is_err());
    Ok(())
}

#[test]
fn a_stopped_renderer_handles_no_more_inputs() -> TestResult {
    let (mut renderer, outputs) = start()?;
    assert!(matches!(
        renderer.stop_and_wait(),
        JoinAttempt::Ended(Ok(()))
    ));
    assert_eq!(renderer.send(detach(0)?).err(), Some(RendererStopped));
    assert!(outputs.recv().is_err());
    Ok(())
}

#[test]
fn a_renderer_stops_while_a_link_from_a_platform_exists() -> TestResult {
    let (mut renderer, _outputs) = start()?;
    let link = renderer.attachments()?;
    assert!(matches!(
        renderer.stop_and_wait(),
        JoinAttempt::Ended(Ok(()))
    ));
    let detach = link.push(SurfaceAttachment::Detach(issued_surface_id(0)?));
    assert_eq!(detach, Err(Closed));
    Ok(())
}

#[test]
fn the_backend_presents_a_frame_at_the_time_its_surface_control_returns() -> TestResult {
    let (outputs, _received) = mpsc::channel();
    let observer = move |output: RendererOutput| outputs.send(output).map_err(|_unsent| Closed);
    let mut renderer = Renderer::start(
        &ActorHome::Threads,
        TestBackend::default(),
        renderer_setup(),
        Arc::new(SystemClock::start()),
        None,
        Box::new(observer),
    )?;
    let (presentations, requested) = mpsc::channel();
    let surface = issued_surface_id(1)?;
    renderer.send(RendererInput::Surface(attachment(
        surface,
        PresentingAtFrameTime::new(presentations),
    )))?;
    let time = FrameTime {
        presentation: Duration::from_millis(2033),
        ..FrameTime::default()
    };
    renderer.send(RendererInput::Render {
        surface,
        time,
        scaled_viewport: scaled(PixelScale::SQUARE),
        built: empty_scene(),
    })?;
    assert_eq!(requested.recv()?, Some(time.presentation));
    assert!(matches!(
        renderer.stop_and_wait(),
        JoinAttempt::Ended(Ok(()))
    ));
    Ok(())
}

fn rendered_cpu_time(
    outputs: &mpsc::Receiver<RendererOutput>,
) -> Result<Result<Duration, ThreadCpuClockError>, TestError> {
    match outputs.recv()? {
        RendererOutput::Rendered(frame) => Ok(frame.cpu_time),
        RendererOutput::Committed(..)
        | RendererOutput::Retired(_)
        | RendererOutput::ContentsLost(_)
        | RendererOutput::SceneWake(_) => Err(TestError::Missing("rendered frame")),
    }
}

#[test]
fn every_rendered_frame_carries_the_render_cpu_time_its_pacing_reads() -> TestResult {
    let (mut renderer, outputs) = start()?;
    renderer.send(attach(1)?)?;
    renderer.send(render(1, 1)?)?;
    assert!(rendered_cpu_time(&outputs)?.is_ok());
    assert!(matches!(
        renderer.stop_and_wait(),
        JoinAttempt::Ended(Ok(()))
    ));
    Ok(())
}

#[test]
fn a_surface_control_that_measures_gets_the_render_cpu_of_its_frame() -> TestResult {
    let (outputs, _received) = mpsc::channel();
    let observer = move |output: RendererOutput| outputs.send(output).map_err(|_unsent| Closed);
    let mut renderer = Renderer::start(
        &ActorHome::Threads,
        TestBackend::default(),
        renderer_setup(),
        Arc::new(SystemClock::start()),
        None,
        Box::new(observer),
    )?;
    let (measurements, measured) = mpsc::channel();
    let surface = issued_surface_id(1)?;
    renderer.send(RendererInput::Surface(attachment(
        surface,
        MeasuringRenderCpu::new(measurements),
    )))?;
    renderer.send(RendererInput::Render {
        surface,
        time: FrameTime::default(),
        scaled_viewport: scaled(PixelScale::SQUARE),
        built: empty_scene(),
    })?;
    assert!(measured.recv()?.is_ok());
    assert!(matches!(
        renderer.stop_and_wait(),
        JoinAttempt::Ended(Ok(()))
    ));
    Ok(())
}

fn built_with(state: SurfaceState, commands: Vec<DrawCommand>) -> TestResult<Arc<BuiltSurface>> {
    Ok(Arc::new(BuiltSurface {
        sequence: None,
        scene: tree_with_leaf(commands)?.snapshot(),
        state,
    }))
}

fn card() -> TestResult<DrawCommand> {
    Ok(DrawCommand::Backdrop {
        shape: Rect::new(1.dp(), 1.dp(), 2.dp(), 2.dp()).into(),
        effect: Backdrop::blur(2.dp())?,
    })
}

fn render_built(
    surface: SurfaceId,
    sequence: u64,
    built: Arc<BuiltSurface>,
) -> RendererInput<ReceivingState, TestBackend> {
    RendererInput::Render {
        surface,
        time: FrameTime {
            sequence,
            ..FrameTime::default()
        },
        scaled_viewport: scaled(PixelScale::SQUARE),
        built,
    }
}

fn blurred(cells: Vec<Rect>) -> SurfaceState {
    let mut state = SurfaceState::default();
    state.apply(SurfaceChange::BlurRegion(Some(cells)));
    state
}

#[test]
fn a_surface_blurring_its_backdrops_presents_their_cells_and_commits_the_last_of_them() -> TestResult
{
    let (mut renderer, _outputs) = start_on(TestBackend::default())?;
    let (states, received) = mpsc::channel();
    let surface = issued_surface_id(1)?;
    renderer.send(RendererInput::Surface(attachment(
        surface,
        ReceivingState::new(states),
    )))?;
    renderer.send(backdrop_blur(1)?)?;
    renderer.send(render_built(
        surface,
        1,
        built_with(SurfaceState::default(), vec![card()?])?,
    ))?;
    let cells = vec![Rect::new(1.dp(), 1.dp(), 2.dp(), 2.dp())];
    assert_eq!(received.recv()?, ReceivedState::Presented(blurred(cells)));
    renderer.send(render_built(
        surface,
        2,
        built_with(SurfaceState::default(), Vec::new())?,
    ))?;
    assert_eq!(
        received.recv()?,
        ReceivedState::Presented(blurred(Vec::new()))
    );
    renderer.send(RendererInput::CommitState {
        surface,
        built: empty_scene(),
    })?;
    assert_eq!(
        received.recv()?,
        ReceivedState::Committed(blurred(Vec::new()))
    );
    assert!(matches!(
        renderer.stop_and_wait(),
        JoinAttempt::Ended(Ok(()))
    ));
    Ok(())
}

#[test]
fn a_surface_without_backdrop_blur_presents_its_state_as_built_also_after_reattaching() -> TestResult
{
    let (mut renderer, _outputs) = start_on(TestBackend::default())?;
    let (states, received) = mpsc::channel();
    let surface = issued_surface_id(1)?;
    let whole = blurred(vec![Rect::from_size(viewport().size)]);
    renderer.send(RendererInput::Surface(attachment(
        surface,
        ReceivingState::new(states.clone()),
    )))?;
    renderer.send(render_built(
        surface,
        1,
        built_with(whole.clone(), vec![card()?])?,
    ))?;
    assert_eq!(received.recv()?, ReceivedState::Presented(whole.clone()));
    renderer.send(backdrop_blur(1)?)?;
    renderer.send(detach(1)?)?;
    renderer.send(RendererInput::Surface(attachment(
        surface,
        ReceivingState::new(states),
    )))?;
    renderer.send(render_built(
        surface,
        2,
        built_with(whole.clone(), vec![card()?])?,
    ))?;
    assert_eq!(received.recv()?, ReceivedState::Presented(whole));
    assert!(matches!(
        renderer.stop_and_wait(),
        JoinAttempt::Ended(Ok(()))
    ));
    Ok(())
}

#[test]
fn a_frame_that_is_not_shown_leaves_the_committed_blur_region_at_the_last_shown_frame() -> TestResult
{
    let (starts, _started) = mpsc::channel();
    let backend = TestBackend::losing_devices([DeviceLoss::WhileDrawing(2)], starts);
    let (mut renderer, outputs) = start_on(backend)?;
    let (states, received) = mpsc::channel();
    let surface = issued_surface_id(1)?;
    renderer.send(RendererInput::Surface(attachment(
        surface,
        ReceivingState::new(states),
    )))?;
    renderer.send(backdrop_blur(1)?)?;
    let shown = blurred(vec![Rect::new(1.dp(), 1.dp(), 2.dp(), 2.dp())]);
    renderer.send(render_built(
        surface,
        1,
        built_with(SurfaceState::default(), vec![card()?])?,
    ))?;
    assert_eq!(received.recv()?, ReceivedState::Presented(shown.clone()));
    assert_eq!(drawn_outcome(&outputs)?, Some(FrameOutcome::Shown));
    renderer.send(render_built(
        surface,
        2,
        built_with(SurfaceState::default(), Vec::new())?,
    ))?;
    assert_eq!(
        received.recv()?,
        ReceivedState::Presented(blurred(Vec::new()))
    );
    assert_eq!(drawn_outcome(&outputs)?, Some(FrameOutcome::Stale));
    renderer.send(RendererInput::CommitState {
        surface,
        built: empty_scene(),
    })?;
    assert_eq!(received.recv()?, ReceivedState::Committed(shown));
    assert!(matches!(
        renderer.stop_and_wait(),
        JoinAttempt::Ended(Ok(()))
    ));
    Ok(())
}

#[test]
fn a_renderer_without_exported_surface_support_closes_the_queue_for_current_and_later_requests()
-> TestResult {
    let (exporter, queue) = lavashell_platform::ExportedSurfaces::channel();
    let (reply_tx, reply_rx) = mpsc::channel();
    let (events_tx, events_rx) = mpsc::channel();
    let spec = lavashell_platform::ExportedSurfaceSpec {
        width: std::num::NonZeroU32::MIN,
        height: std::num::NonZeroU32::MIN,
        format: lavashell_platform::ExportedFormat::Rgba8,
        access: lavashell_platform::ExportedAccess::Cpu,
        buffers: std::num::NonZeroU8::MIN,
        allowed_modifiers: None,
        guest_render_node: None,
    };
    let sent = exporter.send(lavashell_platform::ExportedSurfaceCommand::Create {
        spec: spec.clone(),
        events: Outlet::new(move |event| match events_tx.send(event) {
            Ok(()) => Ok(()),
            Err(mpsc::SendError(_)) => Err(Closed),
        }),
        reply: Outlet::new(move |outcome| match reply_tx.send(outcome) {
            Ok(()) => Ok(()),
            Err(mpsc::SendError(_)) => Err(Closed),
        }),
    });
    assert_eq!(sent, Ok(()));
    let (outputs, received) = mpsc::channel();
    let observer = move |output: RendererOutput| match outputs.send(output) {
        Ok(()) => Ok(()),
        Err(mpsc::SendError(_)) => Err(Closed),
    };
    let setup = RendererSetup {
        exported_surfaces: Some(queue),
        ..renderer_setup()
    };
    let mut renderer: Renderer<NoControl, TestBackend> = Renderer::start(
        &ActorHome::Threads,
        TestBackend::default(),
        setup,
        Arc::new(SystemClock::start()),
        None,
        Box::new(observer),
    )?;
    let first = reply_rx.recv()?;
    assert!(matches!(
        first,
        Err(lavashell_platform::ExportedSurfaceRefusal::Unavailable)
    ));
    drop(events_rx);
    let (later_reply_tx, later_reply_rx) = mpsc::channel();
    let (later_events_tx, later_events_rx) = mpsc::channel();
    let second = exporter.send(lavashell_platform::ExportedSurfaceCommand::Create {
        spec,
        events: Outlet::new(move |event| match later_events_tx.send(event) {
            Ok(()) => Ok(()),
            Err(mpsc::SendError(_)) => Err(Closed),
        }),
        reply: Outlet::new(move |outcome| match later_reply_tx.send(outcome) {
            Ok(()) => Ok(()),
            Err(mpsc::SendError(_)) => Err(Closed),
        }),
    });
    assert_eq!(second, Err(lavashell_platform::ExportedSurfaceQueueClosed));
    drop(later_reply_rx);
    drop(later_events_rx);
    assert!(matches!(
        renderer.stop_and_wait(),
        JoinAttempt::Ended(Ok(()))
    ));
    drop(received);
    Ok(())
}

#[derive(Debug, thiserror::Error)]
enum DeferredRetireError {
    #[error("deferred retirement test device lost")]
    DeviceLost,
    #[error(transparent)]
    Inner(#[from] crate::test_renderer::TestRendererError<std::convert::Infallible>),
}

impl lavashell_error_chain::next_step::NamesNextStep for DeferredRetireError {
    fn next_step(&self) -> lavashell_error_chain::next_step::NextStep {
        lavashell_error_chain::next_step::NextStep::ReportTheFailure
    }
}

enum DeferredEvent {
    Release(SurfaceId),
    LoseNextDraw,
}

struct DeferredRetireBackend {
    receivers:
        lavashell_actor::DrainReceiver<lavashell_actor::DrainReceiver<DeferredEvent, ()>, ()>,
    progress_tx: mpsc::Sender<Outlet<()>>,
    shutdown_tx: Option<mpsc::Sender<()>>,
    inner: TestBackend,
}

struct DeferredRetireRenderer {
    inner: <TestBackend as RendererBackend<NoControl>>::Renderer,
    events: Option<lavashell_actor::DrainReceiver<DeferredEvent, ()>>,
    shutdown_tx: Option<mpsc::Sender<()>>,
    attached: Vec<SurfaceId>,
    retiring: Vec<SurfaceId>,
    lose_on_draw: bool,
    lost: bool,
}

impl DeferredRetireRenderer {
    fn drain_events(&mut self) -> Vec<SurfaceId> {
        let Some(events) = &self.events else {
            return Vec::new();
        };
        let mut arrived = Vec::new();
        events.drain(&mut arrived);
        let mut released = Vec::new();
        for event in arrived {
            match event {
                DeferredEvent::Release(surface) => released.push(surface),
                DeferredEvent::LoseNextDraw => self.lose_on_draw = true,
            }
        }
        released
    }
}

impl lavashell_platform::Backend for DeferredRetireBackend {
    type Surface = ();
    type Streams = ();

    fn shows_scene(&self) -> bool {
        false
    }
}

impl lavashell_platform::RendererBackend<NoControl> for DeferredRetireBackend {
    type Renderer = DeferredRetireRenderer;
    type StartError = crate::test_renderer::TestStartError;

    fn start(
        &self,
        setup: &RendererSetup,
        start: RendererStart,
    ) -> Result<DeferredRetireRenderer, crate::test_renderer::TestStartError> {
        if let Some(outlet) = setup.gpu_progress.clone() {
            assert!(self.progress_tx.send(outlet).is_ok());
        }
        let mut arrived = Vec::new();
        self.receivers.drain(&mut arrived);
        let inner = self.inner.start(setup, start)?;
        Ok(DeferredRetireRenderer {
            inner,
            events: arrived.into_iter().next(),
            shutdown_tx: self.shutdown_tx.clone(),
            attached: Vec::new(),
            retiring: Vec::new(),
            lose_on_draw: false,
            lost: false,
        })
    }

    fn start_error_is_device_lost(&self, error: &crate::test_renderer::TestStartError) -> bool {
        <TestBackend as lavashell_platform::RendererBackend<NoControl>>::start_error_is_device_lost(
            &self.inner,
            error,
        )
    }
}

impl SurfaceRenderer<NoControl, (), ()> for DeferredRetireRenderer {
    type Error = DeferredRetireError;
    type DrawError = DeferredRetireError;
    type CommitError = ControlsError<std::convert::Infallible>;
    type CarriedStreams = u64;

    fn attach(
        &mut self,
        attach: lavashell_platform::Attach<NoControl, ()>,
    ) -> Result<(), Box<lavashell_platform::AttachError<Self::Error, NoControl, ()>>> {
        let surface = attach.surface;
        self.attached.push(surface);
        self.inner.attach(attach).map_err(|failed| {
            lavashell_platform::AttachError::boxed(
                DeferredRetireError::Inner(failed.error),
                failed.attach,
            )
        })
    }

    fn into_reattachments(self) -> Vec<lavashell_platform::Reattach<NoControl, ()>> {
        self.inner.into_reattachments()
    }

    fn take_streams(&mut self) -> u64 {
        self.inner.take_streams()
    }

    fn adopt_streams(&mut self, streams: u64) {
        self.inner.adopt_streams(streams);
    }

    fn retire(&mut self, surface: SurfaceId) -> Option<NoControl> {
        self.attached.retain(|attached| *attached != surface);
        if !self.lost {
            self.retiring.push(surface);
        }
        self.inner.retire(surface).or(Some(NoControl))
    }

    fn retire_completed(&mut self) -> Vec<SurfaceId> {
        if self.lost {
            return std::mem::take(&mut self.retiring);
        }
        let released = self.drain_events();
        let mut completed = Vec::new();
        self.retiring.retain(|surface| {
            if released.contains(surface) {
                completed.push(*surface);
                false
            } else {
                true
            }
        });
        completed
    }

    fn retiring_surfaces(&self) -> Vec<SurfaceId> {
        self.retiring.clone()
    }

    fn begin_shutdown(&mut self) -> lavashell_platform::ShutdownProgress {
        let mut retired = Vec::new();
        for surface in std::mem::take(&mut self.attached) {
            if !self.lost && self.events.is_some() {
                self.retiring.push(surface);
            } else {
                retired.push(surface);
            }
            assert!(self.inner.retire(surface).is_some());
        }
        let mut progress = self.poll_shutdown();
        retired.extend(progress.retired);
        progress.retired = retired;
        if let Some(shutdown_tx) = self.shutdown_tx.take() {
            assert!(shutdown_tx.send(()).is_ok());
        }
        progress
    }

    fn poll_shutdown(&mut self) -> lavashell_platform::ShutdownProgress {
        let retired = self.retire_completed();
        lavashell_platform::ShutdownProgress {
            retired,
            finished: self.retiring.is_empty(),
        }
    }

    fn control_mut(&mut self, surface: SurfaceId) -> Option<&mut NoControl> {
        self.inner.control_mut(surface)
    }

    fn set_outline(
        &mut self,
        surface: SurfaceId,
        outline: Option<PathData>,
    ) -> Result<(), Self::Error> {
        Ok(self.inner.set_outline(surface, outline)?)
    }

    fn run_on_streams(&mut self, task: lavashell_platform::StreamTask<()>) {
        self.inner.run_on_streams(task);
    }

    fn scene_deadline(&self) -> Option<Duration> {
        self.inner.scene_deadline()
    }

    fn advance_scene(
        &mut self,
        scaled_viewport: ScaledViewport,
        now: Duration,
    ) -> Result<(), Self::Error> {
        Ok(self.inner.advance_scene(scaled_viewport, now)?)
    }

    fn draw(
        &mut self,
        surface: SurfaceId,
        frame: lavashell_platform::PresentFrame<'_>,
        snapshot: &lavashell_core::scene::tree::SceneSnapshot,
    ) -> Result<lavashell_platform::Drawn, Self::DrawError> {
        drop(self.drain_events());
        if self.lose_on_draw {
            self.lose_on_draw = false;
            self.lost = true;
            return Err(DeferredRetireError::DeviceLost);
        }
        Ok(self.inner.draw(surface, frame, snapshot)?)
    }

    fn contents(
        &self,
        surface: SurfaceId,
        scaled_viewport: ScaledViewport,
    ) -> Result<SurfaceContents, Self::Error> {
        Ok(self.inner.contents(surface, scaled_viewport)?)
    }

    fn commit_state(
        &mut self,
        surface: SurfaceId,
        state: &lavashell_core::surface::SurfaceState,
    ) -> Result<CommitOutcome, Self::CommitError> {
        self.inner.commit_state(surface, state)
    }

    fn device_lost(&self) -> bool {
        self.lost
    }

    fn has_finished_a_frame(&self) -> bool {
        self.inner.has_finished_a_frame()
    }
}

#[test]
fn deferred_surface_retirement_emits_retired_only_after_gpu_progress_and_immediately_on_device_loss()
-> TestResult {
    let (events_tx, events_rx) = lavashell_actor::drain_queue();
    let (receivers_tx, receivers_rx) = lavashell_actor::drain_queue();
    assert!(receivers_tx.send(events_rx).is_ok());
    drop(receivers_tx);
    let (progress_tx, progress_rx) = mpsc::channel();
    let backend = DeferredRetireBackend {
        receivers: receivers_rx,
        progress_tx,
        shutdown_tx: None,
        inner: TestBackend::default(),
    };
    let (outputs_tx, outputs_rx) = mpsc::channel();
    let started: Result<Renderer<NoControl, DeferredRetireBackend>, _> = Renderer::start(
        &ActorHome::Threads,
        backend,
        renderer_setup(),
        Arc::new(SystemClock::start()),
        None,
        Box::new(move |output| match outputs_tx.send(output) {
            Ok(()) => Ok(()),
            Err(mpsc::SendError(unsent)) => {
                drop(unsent);
                Err(Closed)
            }
        }),
    );
    let Ok(mut renderer) = started else {
        return Err(TestError::from(Closed));
    };
    let progress = progress_rx.recv()?;

    let first = issued_surface_id(1)?;
    let second = issued_surface_id(2)?;
    let third = issued_surface_id(3)?;
    renderer.send(RendererInput::Surface(attachment(first, NoControl)))?;
    renderer.send(RendererInput::Surface(attachment(second, NoControl)))?;
    renderer.send(RendererInput::Surface(attachment(third, NoControl)))?;
    renderer.send(RendererInput::Surface(SurfaceAttachment::Detach(first)))?;
    renderer.send(RendererInput::CommitState {
        surface: second,
        built: empty_scene(),
    })?;
    let first_output = outputs_rx.recv()?;
    assert!(matches!(
        first_output,
        RendererOutput::Committed(surface, CommitOutcome::Committed) if surface == second
    ));

    assert!(events_tx.send(DeferredEvent::Release(first)).is_ok());
    progress.push(())?;
    let retired = outputs_rx.recv()?;
    assert!(matches!(retired, RendererOutput::Retired(surface) if surface == first));

    renderer.send(RendererInput::Surface(SurfaceAttachment::Detach(second)))?;
    assert!(events_tx.send(DeferredEvent::LoseNextDraw).is_ok());
    renderer.send(RendererInput::Render {
        surface: third,
        time: FrameTime {
            sequence: 1,
            ..FrameTime::default()
        },
        scaled_viewport: scaled(PixelScale::SQUARE),
        built: empty_scene(),
    })?;
    let mut saw_retired_second = false;
    while !saw_retired_second {
        match outputs_rx.recv()? {
            RendererOutput::Retired(surface) if surface == second => {
                saw_retired_second = true;
            }
            RendererOutput::Rendered(_)
            | RendererOutput::Committed(..)
            | RendererOutput::Retired(_)
            | RendererOutput::ContentsLost(_)
            | RendererOutput::SceneWake(_) => {}
        }
    }
    assert!(saw_retired_second);
    assert!(matches!(
        renderer.stop_and_wait(),
        JoinAttempt::Ended(Ok(()))
    ));
    Ok(())
}

#[test]
fn stopping_a_renderer_drains_live_surfaces_and_emits_retired_before_ending() -> TestResult {
    let (events_tx, events_rx) = lavashell_actor::drain_queue();
    let (receivers_tx, receivers_rx) = lavashell_actor::drain_queue();
    assert!(receivers_tx.send(events_rx).is_ok());
    drop(receivers_tx);
    let (progress_tx, progress_rx) = mpsc::channel();
    let (shutdown_tx, shutdown_rx) = mpsc::channel();
    let backend = DeferredRetireBackend {
        receivers: receivers_rx,
        progress_tx,
        shutdown_tx: Some(shutdown_tx),
        inner: TestBackend::default(),
    };
    let (outputs_tx, outputs_rx) = mpsc::channel();
    let started: Result<Renderer<NoControl, DeferredRetireBackend>, _> = Renderer::start(
        &ActorHome::Threads,
        backend,
        renderer_setup(),
        Arc::new(SystemClock::start()),
        None,
        Box::new(move |output| match outputs_tx.send(output) {
            Ok(()) => Ok(()),
            Err(mpsc::SendError(unsent)) => {
                drop(unsent);
                Err(Closed)
            }
        }),
    );
    let Ok(mut renderer) = started else {
        return Err(TestError::from(Closed));
    };
    let progress = progress_rx.recv()?;
    let surface = issued_surface_id(4)?;
    renderer.send(RendererInput::Surface(attachment(surface, NoControl)))?;
    renderer.send(RendererInput::CommitState {
        surface,
        built: empty_scene(),
    })?;
    assert!(matches!(
        outputs_rx.recv()?,
        RendererOutput::Committed(committed, CommitOutcome::Committed) if committed == surface
    ));

    renderer.request_stop();
    shutdown_rx.recv()?;
    assert!(matches!(renderer.try_join(), JoinAttempt::Running));
    assert!(events_tx.send(DeferredEvent::Release(surface)).is_ok());
    progress.push(())?;
    assert!(matches!(
        outputs_rx.recv()?,
        RendererOutput::Retired(retired) if retired == surface
    ));
    assert!(matches!(
        renderer.stop_and_wait(),
        JoinAttempt::Ended(Ok(()))
    ));
    Ok(())
}

#[test]
fn stopping_while_restoring_emits_retired_for_every_queued_surface() -> TestResult {
    let (starts, started) = mpsc::channel();
    let backend =
        TestBackend::losing_devices([DeviceLoss::WhileDrawing(1)], starts).failing_starts([1]);
    let (mut renderer, outputs) = start_on(backend)?;
    let first = issued_surface_id(1)?;
    let second = issued_surface_id(2)?;
    renderer.send(attach(1)?)?;
    renderer.send(attach(2)?)?;
    renderer.send(render(1, 1)?)?;
    assert_eq!(drawn_outcome(&outputs)?, Some(FrameOutcome::Pending));

    assert!(matches!(
        renderer.stop_and_wait(),
        JoinAttempt::Ended(Ok(()))
    ));
    let mut retired = Vec::new();
    while let Ok(output) = outputs.recv() {
        if let RendererOutput::Retired(surface) = output {
            retired.push(surface);
        }
    }
    assert_eq!(retired, [first, second]);
    assert_eq!(started.try_iter().count(), 2);
    Ok(())
}

#[test]
fn attach_arriving_while_draining_emits_retired_immediately() -> TestResult {
    let (events_tx, events_rx) = lavashell_actor::drain_queue();
    let (receivers_tx, receivers_rx) = lavashell_actor::drain_queue();
    assert!(receivers_tx.send(events_rx).is_ok());
    drop(receivers_tx);
    let (progress_tx, progress_rx) = mpsc::channel();
    let (shutdown_tx, shutdown_rx) = mpsc::channel();
    let backend = DeferredRetireBackend {
        receivers: receivers_rx,
        progress_tx,
        shutdown_tx: Some(shutdown_tx),
        inner: TestBackend::default(),
    };
    let (outputs_tx, outputs_rx) = mpsc::channel();
    let started: Result<Renderer<NoControl, DeferredRetireBackend>, _> = Renderer::start(
        &ActorHome::Threads,
        backend,
        renderer_setup(),
        Arc::new(SystemClock::start()),
        None,
        Box::new(move |output| match outputs_tx.send(output) {
            Ok(()) => Ok(()),
            Err(mpsc::SendError(unsent)) => {
                drop(unsent);
                Err(Closed)
            }
        }),
    );
    let Ok(mut renderer) = started else {
        return Err(TestError::from(Closed));
    };
    let progress = progress_rx.recv()?;
    let attachments = renderer.attachments()?;
    let existing = issued_surface_id(4)?;
    let late = issued_surface_id(5)?;
    renderer.send(RendererInput::Surface(attachment(existing, NoControl)))?;
    renderer.send(RendererInput::CommitState {
        surface: existing,
        built: empty_scene(),
    })?;
    assert!(matches!(
        outputs_rx.recv()?,
        RendererOutput::Committed(committed, CommitOutcome::Committed) if committed == existing
    ));

    renderer.request_stop();
    shutdown_rx.recv()?;
    assert!(matches!(renderer.try_join(), JoinAttempt::Running));
    attachments.push(attachment(late, NoControl))?;
    assert!(matches!(
        outputs_rx.recv()?,
        RendererOutput::Retired(retired) if retired == late
    ));
    assert!(events_tx.send(DeferredEvent::Release(existing)).is_ok());
    progress.push(())?;
    assert!(matches!(
        outputs_rx.recv()?,
        RendererOutput::Retired(retired) if retired == existing
    ));
    assert!(matches!(
        renderer.stop_and_wait(),
        JoinAttempt::Ended(Ok(()))
    ));
    Ok(())
}
