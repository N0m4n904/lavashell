// SPDX-License-Identifier: GPL-3.0-only
use super::*;
use crate::Stopped;
use crate::controls_actor::ControlsError;
use crate::frame_report::FrameReport;
use crate::panels::KeyboardPolicy;
use crate::renderer_actor::RendererError;
use crate::test_error::{TestError, TestResult};
use crate::test_host::{
    Scenario, StandIn, StandInError, closed, end_on_marker, host, refused, run_scripted,
    run_scripted_on, run_unreachable, runtime_setup, surface_requests, window,
};
use crate::test_log::install_recorder;
use crate::test_renderer::{TestBackend, TestRendererError, TestStartError};
use lavashell_core::FlagSet;
use lavashell_core::effects::{ShaderFillId, SourceFilterId};
use lavashell_core::focus_grab::FocusGrab;
use lavashell_core::frame::{FrameStage, FrameTime, PresentationFlags};
use lavashell_core::geometry::{Size, Viewport};
use lavashell_core::panel::{AxisPlacement, Extent};
use lavashell_core::surface::SurfaceId;
use lavashell_core::units::DpExt;
use lavashell_core::window::{
    WindowCapabilities, WindowControl, WindowRequest, WindowRequestRefusal, WindowState,
};
use lavashell_draw::{Program, ProgramLayer, ReadsCoverage, ReadsLayer};
use lavashell_error_chain::next_step::{NamesNextStep, NextStep};
use lavashell_ids::IdsExhausted;
use lavashell_platform::{
    FocusGrabRequest, OutputEvent, OutputId, PlatformEvent, PlatformRequest, SurfaceEvent,
    SurfaceRequest, TimingEvent,
};
use lavashell_test_fixtures::issued_surface_id;
use std::cell::{Cell, RefCell};
use std::panic::resume_unwind;
use std::rc::Rc;
use std::sync::mpsc;
use std::thread;
use std::time::Duration;

const OUTPUT: OutputId = OutputId(1);

fn configured(surface: SurfaceId, size: Size) -> PlatformEvent {
    PlatformEvent::Surface(
        surface,
        SurfaceEvent::Configured {
            width: Some(size.width),
            height: Some(size.height),
            token: None,
            window: None,
        },
    )
}

#[test]
fn a_host_that_cannot_be_reached_ends_the_run_with_the_error_of_the_platform() {
    let outcome = run_unreachable(runtime_setup(vec![window("window")]));
    assert!(matches!(
        outcome,
        Err(RunError::Platform(StandInError::Unreachable))
    ));
}

#[test]
fn a_panel_on_a_platform_without_panels_ends_the_run_before_the_platform_serves() {
    let panel = SurfaceSetup::Panel(Layer::new(LayerSurface::new("bar"), |_| {}));
    let (entered, entries) = mpsc::channel();
    let run = run_scripted(host([]), [], runtime_setup(vec![panel]), move |wire| {
        let _test_gone = entered.send(());
        wire.finish()
    });
    assert!(matches!(
        &run.outcome,
        Err(RunError::Unsupported(missing)) if *missing == BTreeSet::from([Capability::Panels])
    ));
    assert!(entries.recv().is_err());
}

#[test]
fn an_app_without_a_surface_fails_before_the_platform_connects() {
    let app = App::new().facts(lavashell_test_fixtures::facts());
    assert!(matches!(
        run::<StandIn>(app, Store::default(), |_never_connected| {
            Scenario::Unreachable
        }),
        Err(RunError::NoSurfaces)
    ));
}

struct Shimmer;

impl Program for Shimmer {
    type Parameters = [f32; 4];
    type Element = ();
    type Reads = ReadsCoverage;
}

struct Veil;

impl Program for Veil {
    type Parameters = [f32; 1];
    type Element = ();
    type Reads = ReadsLayer;
}

#[test]
fn a_run_hands_the_platform_the_programs_of_the_shaders_of_the_app() -> TestResult {
    let mut app = App::new()
        .facts(lavashell_test_fixtures::facts())
        .shader_fill::<Shimmer>(
            ShaderFillId(1),
            "fn run_program(local: vec2<f32>) -> vec4<f32> { return vec4<f32>(program_parameter(1u)); }",
            |_parameters_are_not_decoded, _size| Ok([0.0; 4]),
        )
        .source_filter::<Veil>(
            SourceFilterId(2),
            "fn run_program(local: vec2<f32>) -> vec4<f32> { return program_input() * program_parameter(0u); }",
            |_parameters_are_not_decoded| Ok([0.0]),
        );
    app.window(Window::new("window", "test.app"), |_| {})?;
    let mut handed = None;
    let ran = run::<StandIn>(app, Store::default(), |registered| {
        handed = Some(ProgramLayer::registered_in(&registered));
        Scenario::Unreachable
    });
    assert!(matches!(
        ran,
        Err(RunError::Platform(StandInError::Unreachable))
    ));
    let programs = handed.ok_or(TestError::Missing("the store handed to the platform"))??;
    assert!(programs.contains::<Shimmer>());
    assert!(programs.contains::<Veil>());
    Ok(())
}

#[test]
fn a_run_ends_once_its_last_surface_closed_and_the_platform_returned() -> TestResult {
    let window_surface = issued_surface_id(0)?;
    let setup = runtime_setup(vec![window("window")]);
    let run = run_scripted(host([]), Capability::ALL, setup, move |wire| {
        wire.event(closed(window_surface))?;
        wire.finish()
    });
    let requests = run.requests()?;
    assert!(matches!(
        surface_requests(&requests).as_slice(),
        [
            SurfaceRequest::Create {
                surface: created,
                ..
            },
            SurfaceRequest::Destroy(destroyed)
        ] if *created == window_surface && *destroyed == window_surface
    ));
    Ok(())
}

#[test]
fn a_run_ends_once_the_view_shown_in_the_last_window_asked_to_close_it() -> TestResult {
    let window_surface = issued_surface_id(0)?;
    let asked = run_window_whose_view_asks(WindowCapabilities::default(), [WindowRequest::Close])?;
    assert_eq!(asked.answers, [Ok(())]);
    assert_closed_by_the_runtime_alone(&asked.requests, window_surface);
    Ok(())
}

#[test]
fn a_window_control_asked_for_after_a_close_does_not_reach_the_platform() -> TestResult {
    let window_surface = issued_surface_id(0)?;
    let offered = WindowCapabilities::new([WindowControl::Minimize]);
    let asked =
        run_window_whose_view_asks(offered, [WindowRequest::Close, WindowRequest::Minimize])?;
    assert_closed_by_the_runtime_alone(&asked.requests, window_surface);
    Ok(())
}

struct AskedWindow {
    answers: Vec<Result<(), WindowRequestRefusal>>,
    requests: Vec<PlatformRequest>,
}

fn run_window_whose_view_asks<const N: usize>(
    offered: WindowCapabilities,
    asked: [WindowRequest; N],
) -> Result<AskedWindow, TestError> {
    let window_surface = issued_surface_id(0)?;
    let answers = Rc::new(RefCell::new(Vec::new()));
    let answered = Rc::clone(&answers);
    let view = View::new(lavashell_test_fixtures::facts(), move |ui| {
        if let Some(window) = ui.local(&lavashell_core::window::WINDOW) {
            answered
                .borrow_mut()
                .extend(asked.map(|request| window.request(request)));
        }
    });
    let window = Window::new("window", "test.app").size(100.dp(), 100.dp());
    let setup = runtime_setup(vec![SurfaceSetup::Window(window, Box::new(view))]);
    let run = run_scripted(host([]), Capability::ALL, setup, move |wire| {
        wire.attach(window_surface)?;
        wire.event(PlatformEvent::Surface(
            window_surface,
            SurfaceEvent::Configured {
                width: None,
                height: None,
                token: None,
                window: Some(WindowState {
                    capabilities: offered,
                    ..WindowState::default()
                }),
            },
        ))?;
        wire.finish()
    });
    let requests = run.requests()?;
    Ok(AskedWindow {
        answers: answers.take(),
        requests,
    })
}

fn assert_closed_by_the_runtime_alone(requests: &[PlatformRequest], window_surface: SurfaceId) {
    assert!(!(requests.iter()).any(|request| matches!(request, PlatformRequest::WindowControl(_))));
    assert!(matches!(
        surface_requests(requests).as_slice(),
        [
            SurfaceRequest::Create {
                surface: created,
                ..
            },
            SurfaceRequest::Destroy(destroyed)
        ] if *created == window_surface && *destroyed == window_surface
    ));
}

#[test]
fn a_run_whose_only_surface_the_platform_refused_ends_without_destroying_or_releasing_it()
-> TestResult {
    let window_surface = issued_surface_id(0)?;
    let setup = runtime_setup(vec![window("window")]);
    let run = run_scripted(host([]), Capability::ALL, setup, move |wire| {
        wire.event(refused(window_surface, OUTPUT))?;
        wire.finish()
    });
    let requests = run.requests()?;
    assert!(matches!(
        surface_requests(&requests).as_slice(),
        [SurfaceRequest::Create {
            surface: created,
            ..
        }] if *created == window_surface
    ));
    Ok(())
}

#[test]
fn a_destroyed_surface_is_released_once_the_platform_detached_it_from_the_renderer() -> TestResult {
    release_after_detach(Some(TestBackend::default()))
}

#[test]
fn a_destroyed_surface_is_released_once_the_platform_detached_it_without_a_renderer() -> TestResult
{
    release_after_detach(None)
}

fn release_after_detach(backend: Option<TestBackend>) -> TestResult {
    let window_surface = issued_surface_id(0)?;
    let mut setup = runtime_setup(vec![window("window")]);
    setup.layers_per_output = Some(LayersPerOutput::new(|_| Vec::new()));
    end_on_marker(&mut setup);
    let run = run_scripted_on(
        backend,
        host([]),
        Capability::ALL,
        setup,
        move |mut wire| {
            wire.event(closed(window_surface))?;
            wire.await_surface_request(&SurfaceRequest::Destroy(window_surface))?;
            wire.detach(window_surface)?;
            wire.await_surface_request(&SurfaceRequest::Release(window_surface))?;
            wire.end_marker()?;
            wire.finish()
        },
    );
    let requests = run.requests()?;
    assert!(matches!(
        surface_requests(&requests).as_slice(),
        [
            SurfaceRequest::Create {
                surface: created,
                ..
            },
            SurfaceRequest::Destroy(destroyed),
            SurfaceRequest::Release(released)
        ] if *created == window_surface && *destroyed == window_surface && *released == window_surface
    ));
    Ok(())
}

fn window_lost(surface: SurfaceId) -> PlatformEvent {
    PlatformEvent::Surface(surface, SurfaceEvent::WindowLost)
}

#[test]
fn a_surface_whose_window_was_lost_shows_the_same_view_in_the_next_window() -> TestResult {
    let window_surface = issued_surface_id(0)?;
    let mut setup = runtime_setup(vec![window("window")]);
    let viewed = Rc::new(RefCell::new(Vec::new()));
    let views = Rc::clone(&viewed);
    setup.observers.view = Some(Box::new(move |_, _, viewport: Viewport, _: &View| {
        views.borrow_mut().push(viewport.size);
    }));
    let next = Size::new(120.dp(), 120.dp());
    let seen = Rc::clone(&viewed);
    setup
        .run_end
        .exit_when(move || seen.borrow().contains(&next));
    let run = run_scripted(host([]), Capability::ALL, setup, move |mut wire| {
        wire.attach(window_surface)?;
        wire.event(configured(window_surface, Size::new(100.dp(), 100.dp())))?;
        wire.event(window_lost(window_surface))?;
        wire.await_surface_request(&SurfaceRequest::DetachWindow(window_surface))?;
        wire.detach(window_surface)?;
        wire.await_surface_request(&SurfaceRequest::Release(window_surface))?;
        wire.attach(window_surface)?;
        wire.event(configured(window_surface, next))?;
        wire.finish()
    });
    let requests = run.requests()?;
    assert!(matches!(
        surface_requests(&requests).as_slice(),
        [
            SurfaceRequest::Create {
                surface: created,
                ..
            },
            SurfaceRequest::DetachWindow(detached),
            SurfaceRequest::Release(released),
            ..
        ] if *created == window_surface && *detached == window_surface && *released == window_surface
    ));
    let releases = (surface_requests(&requests).iter())
        .filter(|request| matches!(request, SurfaceRequest::Release(_)))
        .count();
    assert_eq!(releases, 1);
    assert_eq!(viewed.borrow().last(), Some(&next));
    Ok(())
}

#[test]
fn a_surface_closed_while_its_window_is_lost_is_released_once() -> TestResult {
    let window_surface = issued_surface_id(0)?;
    let mut setup = runtime_setup(vec![window("window")]);
    setup.layers_per_output = Some(LayersPerOutput::new(|_| Vec::new()));
    end_on_marker(&mut setup);
    let run = run_scripted(host([]), Capability::ALL, setup, move |mut wire| {
        wire.attach(window_surface)?;
        wire.event(window_lost(window_surface))?;
        wire.await_surface_request(&SurfaceRequest::DetachWindow(window_surface))?;
        wire.event(closed(window_surface))?;
        wire.await_surface_request(&SurfaceRequest::Destroy(window_surface))?;
        wire.detach(window_surface)?;
        wire.detach(window_surface)?;
        wire.await_surface_request(&SurfaceRequest::Release(window_surface))?;
        wire.end_marker()?;
        wire.finish()
    });
    let requests = run.requests()?;
    assert!(matches!(
        surface_requests(&requests).as_slice(),
        [
            SurfaceRequest::Create {
                surface: created,
                ..
            },
            SurfaceRequest::DetachWindow(detached),
            SurfaceRequest::Destroy(destroyed),
            SurfaceRequest::Release(released)
        ] if *created == window_surface
            && *detached == window_surface
            && *destroyed == window_surface
            && *released == window_surface
    ));
    Ok(())
}

#[test]
fn an_error_of_the_platform_after_the_run_ended_is_returned() -> TestResult {
    let window_surface = issued_surface_id(0)?;
    let setup = runtime_setup(vec![window("window")]);
    let run = run_scripted(host([]), Capability::ALL, setup, move |wire| {
        wire.event(closed(window_surface))?;
        wire.finish()?;
        Err(StandInError::Failed)
    });
    assert!(matches!(
        run.outcome,
        Err(RunError::Platform(StandInError::Failed))
    ));
    Ok(())
}

#[test]
fn an_error_of_the_platform_during_the_run_replaces_the_stop_of_the_views() {
    let setup = runtime_setup(vec![window("window")]);
    let run = run_scripted(host([]), Capability::ALL, setup, |_wire| {
        Err(StandInError::Failed)
    });
    assert!(matches!(
        run.outcome,
        Err(RunError::Platform(StandInError::Failed))
    ));
}

#[test]
fn a_platform_that_returns_during_the_run_stops_the_views() {
    let setup = runtime_setup(vec![window("window")]);
    let run = run_scripted(host([]), Capability::ALL, setup, |_wire| Ok(()));
    assert!(matches!(
        run.outcome,
        Err(RunError::View(ViewError::Stopped(Stopped::Platform)))
    ));
}

#[test]
fn a_platform_that_panics_during_the_run_ends_it_with_a_panic_of_the_platform() {
    let setup = runtime_setup(vec![window("window")]);
    let run = run_scripted(host([]), Capability::ALL, setup, |_wire| {
        resume_unwind(Box::new("the platform crashed"))
    });
    assert!(matches!(run.outcome, Err(RunError::PlatformPanicked)));
}

#[test]
fn a_platform_that_panics_after_the_run_ended_is_reported() -> TestResult {
    let window_surface = issued_surface_id(0)?;
    let setup = runtime_setup(vec![window("window")]);
    let run = run_scripted(host([]), Capability::ALL, setup, move |wire| {
        wire.event(closed(window_surface))?;
        wire.finish()?;
        resume_unwind(Box::new("the platform crashed"))
    });
    assert!(matches!(run.outcome, Err(RunError::PlatformPanicked)));
    Ok(())
}

#[test]
fn a_renderer_that_fails_ends_the_run_with_its_failure() -> TestResult {
    let window_surface = issued_surface_id(0)?;
    let setup = runtime_setup(vec![window("window")]);
    let run = run_scripted(host([]), Capability::ALL, setup, move |wire| {
        wire.event(configured(window_surface, Size::new(100.dp(), 100.dp())))?;
        wire.finish()
    });
    assert!(matches!(
        run.outcome,
        Err(RunError::RunRenderer(JoinError::Failed(
            RendererError::Draw(TestRendererError::Surface(ControlsError::UnknownSurface(
                unknown
            )))
        ))) if unknown == window_surface
    ));
    Ok(())
}

#[test]
fn the_backend_that_the_app_configures_is_the_one_the_renderer_starts() -> TestResult {
    install_recorder()?;
    let window_surface = issued_surface_id(0)?;
    let mut app = App::new().facts(lavashell_test_fixtures::facts());
    app.window(Window::new("window", "test.app"), |_| {})?;
    let (start_notice, starts) = mpsc::channel();
    let (log, _requests_kept_for_the_log) = mpsc::channel();
    let scenario = Scenario::Scripted {
        backend: Some(TestBackend::default()),
        host: host([]),
        offered: Capability::ALL.into_iter().collect(),
        script: Box::new(move |wire| {
            wire.event(closed(window_surface))?;
            wire.finish()
        }),
        log,
    };
    run_with_backend::<StandIn>(
        app,
        Store::default(),
        |_programs_without_a_painter| scenario,
        |_unconfigured| TestBackend::noticing_start(start_notice),
    )?;
    assert_eq!(starts.try_iter().count(), 1);
    Ok(())
}

#[test]
fn without_a_renderer_frames_go_on_at_the_refresh_of_the_output_none_is_drawn_and_none_is_viewed_twice()
-> TestResult {
    let window_surface = issued_surface_id(0)?;
    let mut setup = runtime_setup(vec![window("window")]);
    let frames = Rc::new(Cell::new(0_u32));
    let counted = Rc::clone(&frames);
    setup.observers.frame = Some(Box::new(move |_: FrameTime| counted.set(counted.get() + 1)));
    let drawn = Rc::new(Cell::new(false));
    let submitted = Rc::clone(&drawn);
    setup.observers.frame_report = Some(Box::new(move |_: FrameReport| submitted.set(true)));
    let viewed = Rc::new(RefCell::new(Vec::new()));
    let views = Rc::clone(&viewed);
    setup.observers.view = Some(Box::new(move |_, timing: FrameTime, _, _: &View| {
        views.borrow_mut().push(timing.sequence);
    }));
    setup.run_end.exit_when(move || frames.get() == 3);
    let run = run_scripted_on(None, host([OUTPUT]), Capability::ALL, setup, move |wire| {
        wire.attach(window_surface)?;
        wire.event(PlatformEvent::Output(OutputEvent::Added(OUTPUT)))?;
        wire.event(PlatformEvent::Output(OutputEvent::Entered(
            OUTPUT,
            window_surface,
        )))?;
        let refresh = Some(Duration::from_millis(1));
        wire.event(PlatformEvent::Output(OutputEvent::Refresh(OUTPUT, refresh)))?;
        wire.event(configured(window_surface, Size::new(100.dp(), 100.dp())))?;
        wire.finish()
    });
    run.outcome?;
    assert!(!drawn.get());
    let viewed = viewed.take();
    assert_ne!(viewed, Vec::<u64>::new());
    assert_eq!(BTreeSet::from_iter(&viewed).len(), viewed.len());
    Ok(())
}

#[test]
fn without_a_renderer_the_runtime_views_a_committed_panel_at_its_size_and_acquires_the_focus_grab()
-> TestResult {
    let panel = issued_surface_id(0)?;
    let tall = AxisPlacement::Start(Extent::dp(48.dp())?);
    let mut launcher = (LayerSurface::new("launcher").placement(AxisPlacement::Fill, tall))
        .focus_grab(FocusGrab::new(|| true, || {}));
    launcher.panel.keyboard = KeyboardPolicy::OnDemand;
    let mut setup = runtime_setup(vec![SurfaceSetup::Panel(Layer::new(launcher, |_| {}))]);
    let viewed = Rc::new(Cell::new(None));
    let seen = Rc::clone(&viewed);
    setup.observers.view = Some(Box::new(move |_, _, viewport: Viewport, _: &View| {
        seen.set(Some(viewport.size));
    }));
    let shown = Rc::clone(&viewed);
    setup.run_end.exit_when(move || shown.get().is_some());
    let size = Size::new(1366.dp(), 48.dp());
    let run = run_scripted_on(None, host([]), Capability::ALL, setup, move |wire| {
        wire.attach(panel)?;
        wire.event(configured(panel, size))?;
        wire.finish()
    });
    let requests = run.requests()?;
    assert_eq!(viewed.get(), Some(size));
    assert!(requests.iter().any(|request| matches!(
        request,
        PlatformRequest::FocusGrab(FocusGrabRequest::Acquire(acquired)) if *acquired == panel
    )));
    Ok(())
}

#[test]
fn frame_reports_reach_the_frame_observer_on_the_thread_of_the_views() -> TestResult {
    let window_surface = issued_surface_id(0)?;
    let (seen, reports) = mpsc::channel();
    let mut setup = runtime_setup(vec![window("window")]);
    setup.observers.frame_report = Some(Box::new(move |report: FrameReport| {
        let _observer_gone = seen.send((thread::current().id(), report.surface, report.stage));
    }));
    let run = run_scripted(host([]), Capability::ALL, setup, move |wire| {
        let frame = FrameTime::default();
        wire.timing(TimingEvent::Discarded {
            surface: window_surface,
            frame,
        })?;
        wire.timing(TimingEvent::Presented {
            surface: window_surface,
            frame,
            time: None,
            refresh: None,
            flags: PresentationFlags::default(),
        })?;
        wire.event(closed(window_surface))?;
        wire.finish()
    });
    run.outcome?;
    let views = thread::current().id();
    let expected = [
        (views, window_surface, FrameStage::Discarded),
        (views, window_surface, FrameStage::Presented),
    ];
    assert_eq!(reports.iter().collect::<Vec<_>>(), expected);
    Ok(())
}

impl NamesNextStep for StandInError {
    fn next_step(&self) -> NextStep {
        NextStep::FreeGpuMemory
    }
}

#[test]
fn a_run_error_passes_up_the_next_step_of_the_platform_or_the_renderer_error_it_wraps() {
    let platform = StandInError::Failed;
    let step = platform.next_step();
    assert_eq!(RunError::<StandIn>::Platform(platform).next_step(), step);
    let shaper = lavashell_renderer::Error::NumberTimingLabel(IdsExhausted);
    let step = shaper.next_step();
    assert_eq!(RunError::<StandIn>::CreateShaper(shaper).next_step(), step);
}

#[test]
fn a_renderer_failure_takes_the_next_step_of_the_renderer_error_it_wraps() {
    let start = TestStartError::Painter(lavashell_renderer::Error::NumberTimingLabel(IdsExhausted));
    let step = start.next_step();
    let failed = RunError::<StandIn>::StartRenderer(SpawnError::Start(RendererError::Start(start)));
    assert_eq!(failed.next_step(), step);
}

#[test]
fn a_renderer_that_fails_while_running_takes_the_next_step_of_the_error_it_wraps() -> TestResult {
    let window_surface = issued_surface_id(0)?;
    let unknown = ControlsError::UnknownSurface(window_surface);
    let step = unknown.next_step();
    let draw = RendererError::Draw(TestRendererError::Surface(unknown));
    let failed = RunError::<StandIn>::RunRenderer(JoinError::Failed(draw));
    assert_eq!(failed.next_step(), step);
    Ok(())
}

#[test]
fn a_scene_pipeline_without_a_thread_asks_to_free_system_resources() {
    let failed =
        RunError::<StandIn>::SceneFailed(Arc::new(scene_pipeline::Error::StartChoreographer(
            SpawnError::Thread(std::io::Error::from_raw_os_error(11)),
        )));
    assert_eq!(failed.next_step(), NextStep::FreeSystemResources);
}

#[test]
fn an_unrendered_run_closes_the_exported_surface_queue_for_current_and_later_requests() -> TestResult
{
    let window_surface = issued_surface_id(0)?;
    let setup = runtime_setup(vec![window("window")]);
    let exporter = setup.hosted.exported_surfaces();
    let spec = lavashell_platform::ExportedSurfaceSpec {
        width: std::num::NonZeroU32::MIN,
        height: std::num::NonZeroU32::MIN,
        format: lavashell_platform::ExportedFormat::Rgba8,
        access: lavashell_platform::ExportedAccess::Cpu,
        buffers: std::num::NonZeroU8::MIN,
        allowed_modifiers: None,
        guest_render_node: None,
    };
    let (reply_tx, reply_rx) = mpsc::channel();
    let (events_tx, events_rx) = mpsc::channel();
    assert_eq!(
        exporter.send(lavashell_platform::ExportedSurfaceCommand::Create {
            spec: spec.clone(),
            events: lavashell_actor::Outlet::new(move |event| match events_tx.send(event) {
                Ok(()) => Ok(()),
                Err(mpsc::SendError(_)) => Err(lavashell_actor::Closed),
            }),
            reply: lavashell_actor::Outlet::new(move |outcome| match reply_tx.send(outcome) {
                Ok(()) => Ok(()),
                Err(mpsc::SendError(_)) => Err(lavashell_actor::Closed),
            }),
        }),
        Ok(())
    );
    let run = run_scripted_on(None, host([]), Capability::ALL, setup, move |wire| {
        wire.event(closed(window_surface))?;
        wire.finish()
    });
    let requests = run.requests()?;
    assert!(!requests.is_empty());
    let first = reply_rx.recv()?;
    assert!(matches!(
        first,
        Err(lavashell_platform::ExportedSurfaceRefusal::Unavailable)
    ));
    drop(events_rx);
    let (later_reply_tx, later_reply_rx) = mpsc::channel();
    let (later_events_tx, later_events_rx) = mpsc::channel();
    assert_eq!(
        exporter.send(lavashell_platform::ExportedSurfaceCommand::Create {
            spec,
            events: lavashell_actor::Outlet::new(move |event| match later_events_tx.send(event) {
                Ok(()) => Ok(()),
                Err(mpsc::SendError(_)) => Err(lavashell_actor::Closed),
            }),
            reply: lavashell_actor::Outlet::new(move |outcome| {
                match later_reply_tx.send(outcome) {
                    Ok(()) => Ok(()),
                    Err(mpsc::SendError(_)) => Err(lavashell_actor::Closed),
                }
            }),
        }),
        Err(lavashell_platform::ExportedSurfaceQueueClosed)
    );
    drop((later_reply_rx, later_events_rx));
    Ok(())
}

mod cache_store;
mod facts;
mod layers;
