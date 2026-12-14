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
