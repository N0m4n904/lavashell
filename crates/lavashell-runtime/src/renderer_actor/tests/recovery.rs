// SPDX-License-Identifier: GPL-3.0-only
use super::*;
use crate::test_renderer::{TestRendererError, TestStartError};
use lavashell_draw::{PathCommand, PathContour, PathData};
use lavashell_platform::{
    ExportedAccess, ExportedFormat, ExportedSurfaceCommand, ExportedSurfaceEvent,
    ExportedSurfaceQueueClosed, ExportedSurfaceRefusal, ExportedSurfaceService,
    ExportedSurfaceSpec, ExportedSurfaces,
};
use std::iter;
use std::num::{NonZeroU8, NonZeroU32};

fn drawn_outcomes(
    renderer: &Renderer<NoControl, TestBackend>,
    outputs: &mpsc::Receiver<RendererOutput>,
    frames: impl IntoIterator<Item = (u64, u64)>,
) -> Result<Vec<Option<FrameOutcome>>, TestError> {
    (frames.into_iter())
        .map(|(surface, sequence)| {
            renderer.send(render(surface, sequence)?)?;
            Ok(drawn_outcome(outputs)?)
        })
        .collect()
}

fn starts_replacing(lost_devices: usize) -> Vec<RendererStart> {
    iter::once(RendererStart::Initial)
        .chain(iter::repeat_n(
            RendererStart::ReplacingALostDevice,
            lost_devices,
        ))
        .collect()
}

fn test_outline(commands: usize) -> PathData {
    PathData::from_contours(vec![PathContour::new(vec![PathCommand::Close; commands])])
}

fn exported_spec() -> ExportedSurfaceSpec {
    ExportedSurfaceSpec {
        width: NonZeroU32::MIN,
        height: NonZeroU32::MIN,
        format: ExportedFormat::Rgba8,
        access: ExportedAccess::Cpu,
        buffers: NonZeroU8::MIN,
        allowed_modifiers: None,
        guest_render_node: None,
    }
}

#[test]
fn a_renderer_replaces_a_device_lost_after_a_finished_frame_and_attaches_the_surfaces_again()
-> TestResult {
    let (starts, started) = mpsc::channel();
    let backend = TestBackend::losing_devices([DeviceLoss::WhileDrawing(2)], starts);
    let (mut renderer, outputs) = start_on(backend)?;
    renderer.send(attach(1)?)?;
    let outcomes = drawn_outcomes(&renderer, &outputs, [(1, 1), (1, 2), (1, 3)])?;
    let expected = [
        FrameOutcome::Shown,
        FrameOutcome::Stale,
        FrameOutcome::Shown,
    ];
    assert_eq!(outcomes, expected.map(Some));
    assert_eq!(started.try_iter().collect::<Vec<_>>(), starts_replacing(1));
    assert!(matches!(
        renderer.stop_and_wait(),
        JoinAttempt::Ended(Ok(()))
    ));
    Ok(())
}

#[test]
fn a_renderer_replaces_a_device_lost_while_nothing_drew_before_it_attaches_a_surface() -> TestResult
{
    let (starts, started) = mpsc::channel();
    let backend = TestBackend::losing_devices([DeviceLoss::AfterFinishing(1)], starts);
    let (mut renderer, outputs) = start_on(backend)?;
    assert_eq!(started.recv()?, RendererStart::Initial);
    renderer.send(attach(1)?)?;
    let shown_before = drawn_outcomes(&renderer, &outputs, [(1, 1)])?;
    assert_eq!(shown_before, [Some(FrameOutcome::Shown)]);
    assert_eq!(started.try_iter().count(), 0);
    renderer.send(attach(2)?)?;
    assert_eq!(started.recv()?, RendererStart::ReplacingALostDevice);
    let shown_after = drawn_outcomes(&renderer, &outputs, [(2, 2), (1, 3)])?;
    assert_eq!(shown_after, [Some(FrameOutcome::Shown); 2]);
    assert_eq!(started.try_iter().count(), 0);
    assert!(matches!(
        renderer.stop_and_wait(),
        JoinAttempt::Ended(Ok(()))
    ));
    Ok(())
}

#[test]
fn a_renderer_replaces_a_device_lost_after_a_finished_frame_when_the_scene_advances() -> TestResult
{
    let (starts, started) = mpsc::channel();
    let backend = TestBackend::losing_devices([DeviceLoss::AfterFinishing(1)], starts);
    let (mut renderer, outputs) = start_on(backend)?;
    assert_eq!(started.recv()?, RendererStart::Initial);
    renderer.send(attach(1)?)?;
    let shown_before = drawn_outcomes(&renderer, &outputs, [(1, 1)])?;
    assert_eq!(shown_before, [Some(FrameOutcome::Shown)]);
    assert_eq!(started.try_iter().count(), 0);
    renderer.send(RendererInput::AdvanceScene(scaled(PixelScale::SQUARE)))?;
    assert_eq!(started.recv()?, RendererStart::ReplacingALostDevice);
    let shown_after = drawn_outcomes(&renderer, &outputs, [(1, 2)])?;
    assert_eq!(shown_after, [Some(FrameOutcome::Shown)]);
    assert_eq!(started.try_iter().count(), 0);
    assert!(matches!(
        renderer.stop_and_wait(),
        JoinAttempt::Ended(Ok(()))
    ));
    Ok(())
}

#[test]
fn an_initial_device_lost_before_completing_a_frame_is_replaced_once() -> TestResult {
    let (starts, started) = mpsc::channel();
    let backend = TestBackend::losing_devices([DeviceLoss::WhileDrawing(1)], starts);
    let (mut renderer, outputs) = start_on(backend)?;
    renderer.send(attach(1)?)?;
    let outcomes = drawn_outcomes(&renderer, &outputs, [(1, 1), (1, 2)])?;
    assert_eq!(
        outcomes,
        [Some(FrameOutcome::Stale), Some(FrameOutcome::Shown)]
    );
    assert_eq!(started.try_iter().collect::<Vec<_>>(), starts_replacing(1));
    assert!(matches!(
        renderer.stop_and_wait(),
        JoinAttempt::Ended(Ok(()))
    ));
    Ok(())
}

#[test]
fn a_replacement_lost_before_completing_a_gpu_frame_stops_the_renderer() -> TestResult {
    let (starts, started) = mpsc::channel();
    let losses = [DeviceLoss::WhileDrawing(1), DeviceLoss::WhileDrawing(1)];
    let (mut renderer, outputs) = start_on(TestBackend::losing_devices(losses, starts))?;
    renderer.send(attach(1)?)?;
    assert_eq!(
        drawn_outcomes(&renderer, &outputs, [(1, 1)])?,
        [Some(FrameOutcome::Stale)]
    );
    renderer.send(render(1, 2)?)?;
    assert!(matches!(
        renderer.stop_and_wait(),
        JoinAttempt::Ended(Err(JoinError::Failed(
            RendererError::ReplacementLostBeforeFirstFrame {
                cause: DeviceLossCause::Draw(TestRendererError::DeviceLost),
            }
        )))
    ));
    assert_eq!(started.try_iter().collect::<Vec<_>>(), starts_replacing(1));
    Ok(())
}

#[test]
fn a_replacement_that_showed_a_frame_without_completing_gpu_work_is_not_replaced() -> TestResult {
    let (starts, started) = mpsc::channel();
    let losses = [DeviceLoss::WhileDrawing(1), DeviceLoss::WhileDrawing(2)];
    let backend = TestBackend::losing_devices(losses, starts).without_completed_gpu_frames([1]);
    let (mut renderer, outputs) = start_on(backend)?;
    renderer.send(attach(1)?)?;
    let outcomes = drawn_outcomes(&renderer, &outputs, [(1, 1), (1, 2)])?;
    assert_eq!(
        outcomes,
        [Some(FrameOutcome::Stale), Some(FrameOutcome::Shown)]
    );
    renderer.send(render(1, 3)?)?;
    assert!(matches!(
        renderer.stop_and_wait(),
        JoinAttempt::Ended(Err(JoinError::Failed(
            RendererError::ReplacementLostBeforeFirstFrame {
                cause: DeviceLossCause::Draw(TestRendererError::DeviceLost),
            }
        )))
    ));
    assert_eq!(started.try_iter().collect::<Vec<_>>(), starts_replacing(1));
    Ok(())
}

#[test]
fn a_replacement_that_completed_a_gpu_frame_is_replaced_when_lost_again() -> TestResult {
    let (starts, started) = mpsc::channel();
    let losses = [DeviceLoss::WhileDrawing(1), DeviceLoss::WhileDrawing(2)];
    let (mut renderer, outputs) = start_on(TestBackend::losing_devices(losses, starts))?;
    renderer.send(attach(1)?)?;
    let outcomes = drawn_outcomes(&renderer, &outputs, [(1, 1), (1, 2), (1, 3), (1, 4)])?;
    let expected = [
        FrameOutcome::Stale,
        FrameOutcome::Shown,
        FrameOutcome::Stale,
        FrameOutcome::Shown,
    ];
    assert_eq!(outcomes, expected.map(Some));
    assert_eq!(started.try_iter().collect::<Vec<_>>(), starts_replacing(2));
    assert!(matches!(
        renderer.stop_and_wait(),
        JoinAttempt::Ended(Ok(()))
    ));
    Ok(())
}

#[test]
fn a_replacement_after_a_proven_replacement_starts_unproven_and_stops_on_immediate_loss()
-> TestResult {
    let (starts, started) = mpsc::channel();
    let losses = [
        DeviceLoss::WhileDrawing(1),
        DeviceLoss::WhileDrawing(2),
        DeviceLoss::WhileDrawing(1),
    ];
    let (mut renderer, outputs) = start_on(TestBackend::losing_devices(losses, starts))?;
    renderer.send(attach(1)?)?;
    let outcomes = drawn_outcomes(&renderer, &outputs, [(1, 1), (1, 2), (1, 3)])?;
    let expected = [
        FrameOutcome::Stale,
        FrameOutcome::Shown,
        FrameOutcome::Stale,
    ];
    assert_eq!(outcomes, expected.map(Some));
    renderer.send(render(1, 4)?)?;
    assert!(matches!(
        renderer.stop_and_wait(),
        JoinAttempt::Ended(Err(JoinError::Failed(
            RendererError::ReplacementLostBeforeFirstFrame {
                cause: DeviceLossCause::Draw(TestRendererError::DeviceLost),
            }
        )))
    ));
    assert_eq!(started.try_iter().collect::<Vec<_>>(), starts_replacing(2));
    Ok(())
}

#[test]
fn a_replacement_lost_through_gpu_progress_before_completing_a_frame_stops_the_renderer()
-> TestResult {
    let (starts, started) = mpsc::channel();
    let (progress_tx, progress_rx) = mpsc::channel();
    let backend = TestBackend::losing_devices([DeviceLoss::WhileDrawing(1)], starts)
        .noticing_gpu_progress(progress_tx)
        .losing_on_gpu_progress([1]);
    let (mut renderer, outputs) = start_on(backend)?;
    let initial_progress = progress_rx.recv()?;
    drop(initial_progress);
    renderer.send(attach(1)?)?;
    assert_eq!(
        drawn_outcomes(&renderer, &outputs, [(1, 1)])?,
        [Some(FrameOutcome::Stale)]
    );
    let replacement_progress = progress_rx.recv()?;
    replacement_progress.push(())?;
    assert!(matches!(
        renderer.stop_and_wait(),
        JoinAttempt::Ended(Err(JoinError::Failed(
            RendererError::ReplacementLostBeforeFirstFrame {
                cause: DeviceLossCause::ReportedLost,
            }
        )))
    ));
    assert_eq!(started.try_iter().collect::<Vec<_>>(), starts_replacing(1));
    Ok(())
}

#[test]
fn a_failed_device_start_returns_pending_and_keeps_the_surfaces_for_a_later_frame() -> TestResult {
    let (starts, started) = mpsc::channel();
    let backend =
        TestBackend::losing_devices([DeviceLoss::WhileDrawing(2)], starts).failing_starts([1, 2]);
    let (mut renderer, outputs) = start_on(backend)?;
    renderer.send(attach(1)?)?;
    renderer.send(attach(2)?)?;
    let outcomes = drawn_outcomes(
        &renderer,
        &outputs,
        [(1, 1), (1, 2), (1, 3), (1, 4), (2, 5)],
    )?;
    let expected = [
        FrameOutcome::Shown,
        FrameOutcome::Pending,
        FrameOutcome::Pending,
        FrameOutcome::Shown,
        FrameOutcome::Shown,
    ];
    assert_eq!(outcomes, expected.map(Some));
    assert_eq!(started.try_iter().collect::<Vec<_>>(), starts_replacing(3));
    assert!(matches!(
        renderer.stop_and_wait(),
        JoinAttempt::Ended(Ok(()))
    ));
    Ok(())
}

#[test]
fn a_restored_device_reports_lost_contents_for_every_reattached_surface() -> TestResult {
    let (starts, started) = mpsc::channel();
    let backend = TestBackend::losing_devices([DeviceLoss::WhileDrawing(2)], starts);
    let (mut renderer, outputs) = start_on(backend)?;
    let first = issued_surface_id(1)?;
    let second = issued_surface_id(2)?;
    renderer.send(attach(1)?)?;
    renderer.send(attach(2)?)?;
    renderer.send(render(1, 1)?)?;
    assert_eq!(
        drawn_with_lost_contents(&outputs)?,
        (Some(FrameOutcome::Shown), Vec::new())
    );
    renderer.send(render(1, 2)?)?;
    let (outcome, lost) = drawn_with_lost_contents(&outputs)?;
    assert_eq!(outcome, Some(FrameOutcome::Stale));
    assert_eq!(lost, vec![first, second]);
    assert_eq!(started.try_iter().collect::<Vec<_>>(), starts_replacing(1));
    assert!(matches!(
        renderer.stop_and_wait(),
        JoinAttempt::Ended(Ok(()))
    ));
    Ok(())
}

#[test]
fn partial_reattach_and_outline_failures_preserve_surfaces_outlines_and_carried_streams()
-> TestResult {
    let (starts, started) = mpsc::channel();
    let (outlines_tx, outlines_rx) = mpsc::channel();
    let (streams_tx, streams_rx) = mpsc::channel();
    let first = issued_surface_id(1)?;
    let second = issued_surface_id(2)?;
    let first_outline = Some(test_outline(1));
    let second_outline = Some(test_outline(2));
    let backend = TestBackend::losing_devices([DeviceLoss::WhileDrawing(1)], starts)
        .failing_attaches([(1, second)])
        .failing_outlines([(2, second)])
        .noticing_outlines(outlines_tx)
        .noticing_stream_tokens(streams_tx);
    let (mut renderer, outputs) = start_on(backend)?;
    renderer.send(attach(1)?)?;
    renderer.send(attach(2)?)?;
    renderer.send(RendererInput::Outline {
        surface: first,
        outline: first_outline.clone(),
    })?;
    renderer.send(RendererInput::Outline {
        surface: second,
        outline: second_outline.clone(),
    })?;
    assert_eq!(outlines_rx.recv()?, (0, first, first_outline.clone()));
    assert_eq!(outlines_rx.recv()?, (0, second, second_outline.clone()));
    assert_eq!(
        drawn_outcomes(&renderer, &outputs, [(1, 1)])?,
        [Some(FrameOutcome::Pending)]
    );
    let (ran_tx, ran_rx) = mpsc::channel();
    renderer.send(stream_task(move |(), _| if ran_tx.send(()).is_err() {}))?;
    assert_eq!(
        drawn_outcomes(&renderer, &outputs, [(1, 2)])?,
        [Some(FrameOutcome::Pending)]
    );
    assert!(ran_rx.try_iter().next().is_none());
    assert_eq!(
        drawn_outcomes(&renderer, &outputs, [(1, 3), (2, 4)])?,
        [Some(FrameOutcome::Shown), Some(FrameOutcome::Shown)]
    );
    ran_rx.recv()?;
    assert_eq!(streams_rx.recv()?, (3, 1));
    let device_3_outlines: Vec<_> = outlines_rx
        .try_iter()
        .filter(|(device, _, _)| *device == 3)
        .collect();
    assert_eq!(
        device_3_outlines,
        vec![(3, first, first_outline), (3, second, second_outline)]
    );
    assert_eq!(started.try_iter().collect::<Vec<_>>(), starts_replacing(3));
    assert!(matches!(
        renderer.stop_and_wait(),
        JoinAttempt::Ended(Ok(()))
    ));
    Ok(())
}

#[test]
fn a_duplicate_attach_while_restoring_fails_the_renderer_actor() -> TestResult {
    let (starts, started) = mpsc::channel();
    let backend =
        TestBackend::losing_devices([DeviceLoss::WhileDrawing(1)], starts).failing_starts([1, 2]);
    let (mut renderer, outputs) = start_on(backend)?;
    let surface = issued_surface_id(1)?;
    renderer.send(attach(1)?)?;
    assert_eq!(
        drawn_outcomes(&renderer, &outputs, [(1, 1)])?,
        [Some(FrameOutcome::Pending)]
    );
    renderer.send(attach(1)?)?;
    assert!(matches!(
        renderer.stop_and_wait(),
        JoinAttempt::Ended(Err(JoinError::Failed(RendererError::AttachedTwice(id))))
            if id == surface
    ));
    drop(started);
    Ok(())
}

type ExportedCreateReply = Result<lavashell_platform::ExportedSurface, ExportedSurfaceRefusal>;

fn forward<T: Send + 'static>(sender: mpsc::Sender<T>) -> Outlet<T> {
    Outlet::new(move |item| match sender.send(item) {
        Ok(()) => Ok(()),
        Err(mpsc::SendError(_)) => Err(Closed),
    })
}

fn send_create_exported(
    exporter: &ExportedSurfaces,
) -> Result<
    (
        mpsc::Receiver<ExportedCreateReply>,
        mpsc::Receiver<ExportedSurfaceEvent>,
    ),
    ExportedSurfaceQueueClosed,
> {
    let (reply_tx, reply_rx) = mpsc::channel();
    let (events_tx, events_rx) = mpsc::channel();
    exporter.send(ExportedSurfaceCommand::Create {
        spec: exported_spec(),
        events: forward(events_tx),
        reply: forward(reply_tx),
    })?;
    Ok((reply_rx, events_rx))
}

struct ExportedTestRenderer {
    renderer: Renderer<NoControl, TestBackend>,
    received: mpsc::Receiver<RendererOutput>,
    exporter: ExportedSurfaces,
    started: mpsc::Receiver<RendererStart>,
    serviced: mpsc::Receiver<usize>,
}

fn start_with_exported_queue(
    modes: impl IntoIterator<Item = ExportedSurfaceService>,
) -> Result<ExportedTestRenderer, TestError> {
    let (starts, started) = mpsc::channel();
    let (serviced_tx, serviced) = mpsc::channel();
    let (exporter, queue) = ExportedSurfaces::channel();
    let backend = TestBackend::losing_devices([DeviceLoss::WhileDrawing(1)], starts)
        .failing_starts([1])
        .servicing_exported_surfaces(modes, serviced_tx);
    let (outputs, received) = mpsc::channel();
    let observer = move |output: RendererOutput| match outputs.send(output) {
        Ok(()) => Ok(()),
        Err(mpsc::SendError(_)) => Err(Closed),
    };
    let setup = RendererSetup {
        exported_surfaces: Some(queue),
        ..renderer_setup()
    };
    let renderer = Renderer::start(
        &ActorHome::Threads,
        backend,
        setup,
        Arc::new(SystemClock::start()),
        None,
        Box::new(observer),
    )?;
    Ok(ExportedTestRenderer {
        renderer,
        received,
        exporter,
        started,
        serviced,
    })
}

#[test]
fn a_restored_device_services_exported_surfaces_queued_while_restoring() -> TestResult {
    let ExportedTestRenderer {
        mut renderer,
        received,
        exporter,
        started,
        serviced,
    } = start_with_exported_queue([
        ExportedSurfaceService::Serviced,
        ExportedSurfaceService::Serviced,
        ExportedSurfaceService::Serviced,
    ])?;
    renderer.send(attach(1)?)?;
    assert_eq!(
        drawn_outcomes(&renderer, &received, [(1, 1)])?,
        [Some(FrameOutcome::Pending)]
    );
    let before: Vec<_> = serviced.try_iter().collect();
    assert!(before.iter().all(|&device| device == 0));
    let Ok((reply_rx, events_rx)) = send_create_exported(&exporter) else {
        return Err(TestError::Missing("an open exported surface queue"));
    };
    assert!(serviced.try_iter().next().is_none());
    assert_eq!(
        drawn_outcomes(&renderer, &received, [(1, 2)])?,
        [Some(FrameOutcome::Shown)]
    );
    assert_eq!(serviced.recv()?, 2);
    assert_eq!(started.try_iter().collect::<Vec<_>>(), starts_replacing(2));
    drop(reply_rx);
    drop(events_rx);
    assert!(matches!(
        renderer.stop_and_wait(),
        JoinAttempt::Ended(Ok(()))
    ));
    Ok(())
}

#[test]
fn a_restored_device_without_exported_surface_support_closes_a_queue_filled_while_restoring()
-> TestResult {
    let ExportedTestRenderer {
        mut renderer,
        received,
        exporter,
        started,
        serviced,
    } = start_with_exported_queue([
        ExportedSurfaceService::Serviced,
        ExportedSurfaceService::Unsupported,
        ExportedSurfaceService::Unsupported,
    ])?;
    renderer.send(attach(1)?)?;
    assert_eq!(
        drawn_outcomes(&renderer, &received, [(1, 1)])?,
        [Some(FrameOutcome::Pending)]
    );
    let before: Vec<_> = serviced.try_iter().collect();
    assert!(before.iter().all(|&device| device == 0));
    let Ok((reply_rx, events_rx)) = send_create_exported(&exporter) else {
        return Err(TestError::Missing("an open exported surface queue"));
    };
    assert_eq!(
        drawn_outcomes(&renderer, &received, [(1, 2)])?,
        [Some(FrameOutcome::Shown)]
    );
    assert_eq!(serviced.recv()?, 2);
    assert!(matches!(
        reply_rx.recv()?,
        Err(ExportedSurfaceRefusal::Unavailable)
    ));
    assert!(matches!(
        send_create_exported(&exporter),
        Err(ExportedSurfaceQueueClosed)
    ));
    drop(events_rx);
    drop(started);
    assert!(matches!(
        renderer.stop_and_wait(),
        JoinAttempt::Ended(Ok(()))
    ));
    Ok(())
}

#[test]
fn a_scene_draw_error_keeps_the_renderer_actor_alive_for_later_frames() -> TestResult {
    let backend = TestBackend::default().failing_scene_draws([2]);
    let (mut renderer, outputs) = start_on(backend)?;
    renderer.send(attach(1)?)?;
    let mut results = Vec::new();
    for sequence in 1..=3 {
        renderer.send(render(1, sequence)?)?;
        let frame = match outputs.recv()? {
            RendererOutput::Rendered(frame) => frame,
            RendererOutput::Committed(..)
            | RendererOutput::Retired(..)
            | RendererOutput::ContentsLost(..)
            | RendererOutput::SceneWake(..) => {
                return Err(TestError::Missing("a rendered frame output"));
            }
        };
        results.push((frame.drawn.outcome, frame.drawn.draw_failures.total()));
    }
    assert_eq!(
        results,
        [
            (FrameOutcome::Shown, 0),
            (FrameOutcome::RejectedScene, 1),
            (FrameOutcome::Shown, 0),
        ]
    );
    assert!(matches!(
        renderer.stop_and_wait(),
        JoinAttempt::Ended(Ok(()))
    ));
    Ok(())
}

#[test]
fn a_scene_advance_error_keeps_the_renderer_actor_alive_for_later_frames() -> TestResult {
    let backend = TestBackend::default().failing_scene_advances(1);
    let (mut renderer, outputs) = start_on(backend)?;
    renderer.send(attach(1)?)?;
    renderer.send(RendererInput::AdvanceScene(scaled(PixelScale::SQUARE)))?;
    let outcomes = drawn_outcomes(&renderer, &outputs, [(1, 1)])?;
    assert_eq!(outcomes, [Some(FrameOutcome::Shown)]);
    assert!(matches!(
        renderer.stop_and_wait(),
        JoinAttempt::Ended(Ok(()))
    ));
    Ok(())
}

#[test]
fn a_device_loss_reported_only_through_gpu_progress_replaces_the_device_before_the_next_frame()
-> TestResult {
    let (starts, started) = mpsc::channel();
    let (progress_tx, progress_rx) = mpsc::channel();
    let backend = TestBackend::losing_devices([], starts)
        .noticing_gpu_progress(progress_tx)
        .losing_on_gpu_progress([0]);
    let (mut renderer, outputs) = start_on(backend)?;
    let progress = progress_rx.recv()?;
    let surface = issued_surface_id(1)?;
    renderer.send(attach(1)?)?;
    assert_eq!(started.recv()?, RendererStart::Initial);

    progress.push(())?;
    assert!(matches!(
        outputs.recv()?,
        RendererOutput::ContentsLost(lost) if lost == surface
    ));
    assert_eq!(started.recv()?, RendererStart::ReplacingALostDevice);
    assert_eq!(
        drawn_outcomes(&renderer, &outputs, [(1, 1)])?,
        [Some(FrameOutcome::Shown)]
    );
    assert_eq!(started.try_iter().count(), 0);
    assert!(matches!(
        renderer.stop_and_wait(),
        JoinAttempt::Ended(Ok(()))
    ));
    Ok(())
}

#[test]
fn a_lost_device_returning_pending_replaces_the_device_instead_of_reporting_pending() -> TestResult
{
    let (starts, started) = mpsc::channel();
    let backend = TestBackend::losing_devices([DeviceLoss::PendingWhileLost(1)], starts);
    let (mut renderer, outputs) = start_on(backend)?;
    let surface = issued_surface_id(1)?;
    renderer.send(attach(1)?)?;
    renderer.send(render(1, 1)?)?;
    let (outcome, lost) = drawn_with_lost_contents(&outputs)?;
    assert_eq!(outcome, Some(FrameOutcome::Stale));
    assert_eq!(lost, vec![surface]);
    assert_eq!(
        drawn_outcomes(&renderer, &outputs, [(1, 2)])?,
        [Some(FrameOutcome::Shown)]
    );
    assert_eq!(started.try_iter().collect::<Vec<_>>(), starts_replacing(1));
    assert!(matches!(
        renderer.stop_and_wait(),
        JoinAttempt::Ended(Ok(()))
    ));
    Ok(())
}

#[test]
fn attach_failing_with_device_loss_replaces_the_device_and_retries_into_ready() -> TestResult {
    let (starts, started) = mpsc::channel();
    let surface = issued_surface_id(1)?;
    let backend = TestBackend::losing_devices([], starts).losing_attaches([(0, surface)]);
    let (mut renderer, outputs) = start_on(backend)?;
    renderer.send(attach(1)?)?;
    assert_eq!(
        drawn_outcomes(&renderer, &outputs, [(1, 1)])?,
        [Some(FrameOutcome::Shown)]
    );
    assert_eq!(started.try_iter().collect::<Vec<_>>(), starts_replacing(1));
    assert!(matches!(
        renderer.stop_and_wait(),
        JoinAttempt::Ended(Ok(()))
    ));
    Ok(())
}

#[test]
fn attach_failing_with_device_loss_queues_surface_in_restoring_when_replacement_start_is_refused()
-> TestResult {
    let (starts, started) = mpsc::channel();
    let surface = issued_surface_id(1)?;
    let backend = TestBackend::losing_devices([], starts)
        .losing_attaches([(0, surface)])
        .failing_starts([1]);
    let (mut renderer, outputs) = start_on(backend)?;
    renderer.send(attach(1)?)?;
    assert_eq!(
        drawn_outcomes(&renderer, &outputs, [(1, 1)])?,
        [Some(FrameOutcome::Shown)]
    );
    assert_eq!(started.try_iter().collect::<Vec<_>>(), starts_replacing(2));
    assert!(matches!(
        renderer.stop_and_wait(),
        JoinAttempt::Ended(Ok(()))
    ));
    Ok(())
}

#[test]
fn attach_retry_losing_the_replacement_stops_with_replacement_lost_before_first_frame() -> TestResult
{
    let (starts, started) = mpsc::channel();
    let surface = issued_surface_id(1)?;
    let backend =
        TestBackend::losing_devices([], starts).losing_attaches([(0, surface), (1, surface)]);
    let (mut renderer, outputs) = start_on(backend)?;
    renderer.send(attach(1)?)?;
    assert!(matches!(
        renderer.stop_and_wait(),
        JoinAttempt::Ended(Err(JoinError::Failed(
            RendererError::ReplacementLostBeforeFirstFrame {
                cause: DeviceLossCause::Attach(TestRendererError::DeviceLost),
            }
        )))
    ));
    drop(outputs);
    assert_eq!(started.try_iter().collect::<Vec<_>>(), starts_replacing(1));
    Ok(())
}

#[test]
fn try_restore_losing_the_replacement_during_reattach_stops_the_renderer() -> TestResult {
    let (starts, started) = mpsc::channel();
    let surface = issued_surface_id(1)?;
    let backend = TestBackend::losing_devices([DeviceLoss::WhileDrawing(1)], starts)
        .losing_attaches([(1, surface)]);
    let (mut renderer, outputs) = start_on(backend)?;
    renderer.send(attach(1)?)?;
    renderer.send(render(1, 1)?)?;
    assert!(matches!(
        renderer.stop_and_wait(),
        JoinAttempt::Ended(Err(JoinError::Failed(
            RendererError::ReplacementLostBeforeFirstFrame {
                cause: DeviceLossCause::Attach(TestRendererError::DeviceLost),
            }
        )))
    ));
    drop(outputs);
    assert_eq!(started.try_iter().collect::<Vec<_>>(), starts_replacing(1));
    Ok(())
}

#[test]
fn try_restore_failing_start_with_device_loss_stops_instead_of_looping() -> TestResult {
    let (starts, started) = mpsc::channel();
    let backend =
        TestBackend::losing_devices([DeviceLoss::WhileDrawing(1)], starts).losing_starts([1]);
    let (mut renderer, outputs) = start_on(backend)?;
    renderer.send(attach(1)?)?;
    renderer.send(render(1, 1)?)?;
    assert!(matches!(
        renderer.stop_and_wait(),
        JoinAttempt::Ended(Err(JoinError::Failed(RendererError::RestoreDeviceLost(
            TestStartError::DeviceLost(1)
        ))))
    ));
    drop(outputs);
    assert_eq!(started.try_iter().collect::<Vec<_>>(), starts_replacing(1));
    Ok(())
}

#[test]
fn a_replacement_lost_while_reading_contents_before_completing_a_frame_stops_the_renderer()
-> TestResult {
    let (starts, started) = mpsc::channel();
    let losses = [
        DeviceLoss::WhileDrawing(1),
        DeviceLoss::WhileReadingContents(1),
    ];
    let backend = TestBackend::losing_devices(losses, starts).without_completed_gpu_frames([1]);
    let (mut renderer, outputs) = start_on(backend)?;
    renderer.send(attach(1)?)?;
    assert_eq!(
        drawn_outcomes(&renderer, &outputs, [(1, 1)])?,
        [Some(FrameOutcome::Stale)]
    );
    renderer.send(render(1, 2)?)?;
    assert!(matches!(
        renderer.stop_and_wait(),
        JoinAttempt::Ended(Err(JoinError::Failed(
            RendererError::ReplacementLostBeforeFirstFrame {
                cause: DeviceLossCause::ReadContents(TestRendererError::DeviceLost),
            }
        )))
    ));
    assert_eq!(started.try_iter().collect::<Vec<_>>(), starts_replacing(1));
    Ok(())
}

#[test]
fn a_replacement_lost_while_advancing_the_scene_before_completing_a_frame_stops_the_renderer()
-> TestResult {
    let (starts, started) = mpsc::channel();
    let losses = [DeviceLoss::WhileDrawing(1), DeviceLoss::WhileAdvancingScene];
    let (mut renderer, outputs) = start_on(TestBackend::losing_devices(losses, starts))?;
    renderer.send(attach(1)?)?;
    assert_eq!(
        drawn_outcomes(&renderer, &outputs, [(1, 1)])?,
        [Some(FrameOutcome::Stale)]
    );
    renderer.send(RendererInput::AdvanceScene(scaled(PixelScale::SQUARE)))?;
    assert!(matches!(
        renderer.stop_and_wait(),
        JoinAttempt::Ended(Err(JoinError::Failed(
            RendererError::ReplacementLostBeforeFirstFrame {
                cause: DeviceLossCause::AdvanceScene(TestRendererError::DeviceLost),
            }
        )))
    ));
    assert_eq!(started.try_iter().collect::<Vec<_>>(), starts_replacing(1));
    Ok(())
}
