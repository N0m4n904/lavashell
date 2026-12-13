// SPDX-License-Identifier: GPL-3.0-only
use super::*;
use crate::deadline_receiver::{Arrival, DeadlineReceiver, Received};
use crate::layer_surface::LayerSurface;
use crate::layers::Layer;
use crate::scheduler::FrameKind;
use crate::start_failure::StartFailure;
use crate::test_error::{TestError, TestResult};
use crate::test_host::{
    StandIn, closed, created, empty_view, host, refused, runtime_setup, surface_requests, window,
};
use crate::test_renderer::TestBackend;
use crate::watches::AfterReady;
use crate::window::Window;
use lavashell_actor::{Receiver, SystemClock, mailbox};
use lavashell_core::frame::FrameTime;
use lavashell_core::geometry::{Size, Viewport};
use lavashell_core::local::LocalReport;
use lavashell_core::output::OutputRequest;
use lavashell_core::platform::{
    ANIMATION_SPEED, AnimationSpeed, LAYOUT_DIRECTION, LayoutDirection, PlatformFacts,
};
use lavashell_core::preferences::{CONTRAST, ContrastPreference};
use lavashell_core::surface::SurfaceId;
use lavashell_core::units::{Density, DpExt};
use lavashell_core::view::{View, frame_into};
use lavashell_ids::IdsExhausted;
use lavashell_platform::{
    OutputId, Readiness, Role, SurfaceAppearance, SurfaceRequest, SurfaceSpec, WatchEvent, WatchId,
    WatchRequest, WindowPlacement, WindowRole,
};
use lavashell_test_fixtures::{NoText, RecordedScene, WithoutFailures, issued_surface_id};
use rustix::event::{EventfdFlags, eventfd};
use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::thread;

fn surface_0() -> Result<SurfaceId, IdsExhausted> {
    issued_surface_id(0)
}

fn surface_1() -> Result<SurfaceId, IdsExhausted> {
    issued_surface_id(1)
}

fn window_surface() -> Result<SurfaceId, IdsExhausted> {
    issued_surface_id(0)
}

struct Views {
    actor: ViewActor<StandIn>,
    inbox: Sender<ViewInput>,
    inputs: DeadlineReceiver<ViewInput>,
    requests: Receiver<PlatformRequest>,
    clock: Arc<dyn Clock>,
}

impl Views {
    fn start(
        setup: RuntimeSetup,
        offered: impl IntoIterator<Item = Capability>,
        host: HostFacts,
    ) -> Result<Self, TestError> {
        Self::start_on(setup, offered, host, Arc::new(SystemClock::start()))
    }

    fn start_on(
        setup: RuntimeSetup,
        offered: impl IntoIterator<Item = Capability>,
        host: HostFacts,
        clock: Arc<dyn Clock>,
    ) -> Result<Self, TestError> {
        let (inbox, items) = mailbox();
        let inputs = DeadlineReceiver::new(items, clock.as_ref()).map_err(ViewError::from)?;
        let (sender, requests) = mailbox();
        let offered = offered.into_iter().collect();
        let connected = Connected {
            backend: Some(TestBackend::default()),
            host,
            clock: Arc::clone(&clock),
            frame_work_hints: None,
        };
        let actor = ViewActor::<StandIn>::start(
            setup,
            SystemFonts::default(),
            &offered,
            connected,
            ViewLinks {
                requests: sender,
                inbox: &inbox,
                home: &ActorHome::Threads,
            },
        )
        .map_err(StartFailure::stop_started_actors)?;
        Ok(Self {
            actor,
            inbox,
            inputs,
            requests,
            clock,
        })
    }

    fn play(&mut self, events: impl IntoIterator<Item = PlatformEvent>) -> Result<(), TestError> {
        self.feed(events.into_iter().map(ViewInput::Platform).collect())
    }

    fn feed(&mut self, inputs: Vec<ViewInput>) -> Result<(), TestError> {
        self.actor.handle_batch(inputs)?;
        self.actor.turn()?;
        Ok(())
    }

    fn deliver(&mut self, inputs: Vec<ViewInput>) -> Result<Vec<PlatformRequest>, TestError> {
        self.feed(inputs)?;
        Ok(self.requests.take_arrived()?)
    }

    fn step(
        &mut self,
        events: impl IntoIterator<Item = PlatformEvent>,
    ) -> Result<Vec<PlatformRequest>, TestError> {
        self.play(events)?;
        Ok(self.requests.take_arrived()?)
    }

    fn run(
        &mut self,
        events: impl IntoIterator<Item = PlatformEvent>,
    ) -> Result<Vec<PlatformRequest>, TestError> {
        for event in events {
            self.inbox.push(ViewInput::Platform(event))?;
        }
        self.actor.run(&self.inputs)?;
        Ok(self.requests.take_arrived()?)
    }
}

fn views_of(
    surfaces: Vec<SurfaceSetup>,
    offered: impl IntoIterator<Item = Capability>,
) -> Result<Views, TestError> {
    Views::start(runtime_setup(surfaces), offered, host([]))
}

fn compose_until_built(views: &mut Views, sequence: u64) -> Result<(), TestError> {
    compose_until_built_on(views, window_surface()?, sequence)
}

fn compose_until_built_on(
    views: &mut Views,
    surface: SurfaceId,
    sequence: u64,
) -> Result<(), TestError> {
    let time = FrameTime {
        sequence,
        ..FrameTime::default()
    };
    let frame = SchedulerOutput::Frame {
        surface,
        kind: FrameKind::Compose,
        time,
    };
    views.actor.handle(ViewInput::Scheduler(frame))?;
    views.actor.turn()?;
    loop {
        let Arrival::Received(Received::Items(items)) =
            views.inputs.take_until(None).map_err(ViewError::from)?
        else {
            return Err(TestError::Missing("a built frame of the window"));
        };
        for item in items {
            match item {
                ViewInput::Builder(BuilderReport::Built {
                    surface: built_surface,
                    sequence: Some(built),
                }) if built_surface == surface && built.0 == sequence => return Ok(()),
                ViewInput::Builder(
                    BuilderReport::Built {
                        sequence: Some(_), ..
                    }
                    | BuilderReport::Restart { .. },
                ) => return Err(TestError::Missing("the built frame of this sequence")),
                _ => {}
            }
        }
    }
}

fn wake_at(wake: Duration) -> ViewInput {
    ViewInput::Scheduler(SchedulerOutput::WakeAt(Some(wake)))
}

fn scene_wake_at(deadline: Duration) -> ViewInput {
    ViewInput::Renderer(RendererOutput::SceneWake(Some(deadline)))
}

#[test]
fn a_window_is_requested_as_its_description_says() -> TestResult {
    let described = Window::new("player", "test.app")
        .size(320.dp(), 240.dp())
        .min_size(200.dp(), 100.dp())
        .fullscreen(true);
    let setup = runtime_setup(vec![SurfaceSetup::Window(
        described,
        Box::new(empty_view()),
    )]);
    let mut views = Views::start(setup, Capability::ALL, host([]))?;
    let expected = SurfaceRequest::Create {
        surface: window_surface()?,
        spec: Box::new(SurfaceSpec {
            size: Size::new(320.dp(), 240.dp()),
            appearance: SurfaceAppearance {
                transparent: false,
                output: OutputRequest::default(),
                hdr_metadata: None,
                background_blur: false,
            },
            role: Role::Window(WindowRole {
                title: "player".to_owned(),
                app_id: "test.app".to_owned(),
                min_size: Some(Size::new(200.dp(), 100.dp())),
                placement: WindowPlacement::Fullscreen { output: None },
                draws_decorations: false,
            }),
        }),
    };
    assert_eq!(surface_requests(&views.step([])?), [expected]);
    Ok(())
}

#[test]
fn the_surfaces_of_the_setup_are_requested_in_order_under_consecutive_ids() -> TestResult {
    let mut views = views_of(vec![window("first"), window("second")], Capability::ALL)?;
    let requests = views.step([])?;
    let (first_surface, second_surface) = (surface_0()?, surface_1()?);
    assert!(matches!(
        created(&requests).as_slice(),
        [
            (first_id, SurfaceSpec { role: Role::Window(first), .. }),
            (second_id, SurfaceSpec { role: Role::Window(second), .. }),
        ] if *first_id == first_surface
            && *second_id == second_surface
            && first.title == "first"
            && second.title == "second"
    ));
    Ok(())
}

#[test]
fn a_surface_closed_by_the_host_is_destroyed_once_and_ends_the_run() -> TestResult {
    let mut views = views_of(vec![window("window")], Capability::ALL)?;
    assert!(!views.actor.finished());
    let surface = window_surface()?;
    let requests = views.step([closed(surface), closed(surface)])?;
    assert!(matches!(
        surface_requests(&requests).as_slice(),
        [
            SurfaceRequest::Create {
                surface: created,
                ..
            },
            SurfaceRequest::Destroy(destroyed)
        ] if *created == surface && *destroyed == surface
    ));
    assert!(views.actor.finished());
    Ok(())
}

#[test]
fn a_close_of_a_surface_that_is_unknown_changes_nothing() -> TestResult {
    let mut views = views_of(vec![window("window")], Capability::ALL)?;
    let requests = views.step([closed(issued_surface_id(7)?)])?;
    let surface = window_surface()?;
    assert!(matches!(
        surface_requests(&requests).as_slice(),
        [SurfaceRequest::Create {
            surface: created,
            ..
        }] if *created == surface
    ));
    assert!(!views.actor.finished());
    Ok(())
}

#[test]
fn the_reports_of_one_batch_reach_an_open_view_together() -> TestResult {
    let size = Size::new(100.dp(), 100.dp());
    let supplied = lavashell_test_fixtures::facts();
    let initial = (supplied.layout_direction, supplied.animation_speed);
    let seen = Rc::new(RefCell::new(Vec::new()));
    let record = Rc::clone(&seen);
    let mut view = View::new(supplied, move |ui| {
        let layout_and_speed = (ui.local(&LAYOUT_DIRECTION), ui.local(&ANIMATION_SPEED));
        record.borrow_mut().push(layout_and_speed);
    });
    let viewport = Viewport::new(size, Density::ONE);
    (frame_into(
        &mut view,
        viewport,
        &mut NoText,
        &mut RecordedScene::default(),
    ))
    .without_failures()?;
    let window = Window::new("window", "test.app").size(size.width, size.height);
    let mut views = views_of(
        vec![SurfaceSetup::Window(window, Box::new(view))],
        Capability::ALL,
    )?;
    let reports = [
        LocalReport::value(&LAYOUT_DIRECTION, LayoutDirection::RightToLeft),
        LocalReport::value(&ANIMATION_SPEED, AnimationSpeed::Off),
    ];
    views.play(reports.map(PlatformEvent::Local))?;
    let surface = window_surface()?;
    let view = (views.actor.surfaces.records_mut().open_view_mut(surface))
        .ok_or(TestError::Missing("the open window"))?;
    (frame_into(view, viewport, &mut NoText, &mut RecordedScene::default())).without_failures()?;
    assert_eq!(
        *seen.borrow(),
        [initial, (LayoutDirection::RightToLeft, AnimationSpeed::Off)]
    );
    Ok(())
}

#[test]
fn the_view_of_a_layer_is_built_with_the_facts_of_the_setup() -> TestResult {
    let mut setup = runtime_setup(vec![SurfaceSetup::Panel(Layer::new(
        LayerSurface::new("bar"),
        |_| {},
    ))]);
    setup.platform = PlatformFacts::default();
    let views = Views::start(setup, Capability::ALL, host([]))?;
    let view = (views.actor.surfaces.records().open_view(surface_0()?))
        .ok_or(TestError::Missing("the open layer"))?;
    assert_eq!(view.platform(), PlatformFacts::default());
    Ok(())
}

#[test]
fn a_window_sized_by_its_content_is_measured_with_the_overrides() -> TestResult {
    let read = Rc::new(RefCell::new(Vec::new()));
    let reading = Rc::clone(&read);
    let view = View::new(lavashell_test_fixtures::facts(), move |ui| {
        reading.borrow_mut().push(ui.local(&CONTRAST));
    });
    let window = Window::new("window", "test.app");
    let mut setup = runtime_setup(vec![SurfaceSetup::Window(window, Box::new(view))]);
    setup.preference_overrides.contrast = Some(ContrastPreference::More);
    let _views = Views::start(setup, Capability::ALL, host([]))?;
    assert_eq!(*read.borrow(), [ContrastPreference::More]);
    Ok(())
}

#[test]
fn a_refused_surface_leaves_no_record_and_the_other_surfaces_stay_open() -> TestResult {
    let mut views = views_of(vec![window("first"), window("second")], Capability::ALL)?;
    let _creates_of_both_windows = views.step([refused(surface_0()?, OutputId(1))])?;
    let records = views.actor.surfaces.records();
    assert_eq!(records.lifecycle(surface_0()?), None);
    assert!(records.is_open(surface_1()?));
    assert_eq!(
        views.actor.surfaces.ids().collect::<Vec<_>>(),
        [surface_1()?]
    );
    assert!(!views.actor.finished());
    Ok(())
}

#[test]
fn a_surface_destroyed_before_its_refusal_arrived_leaves_no_record() -> TestResult {
    let mut views = views_of(vec![window("first"), window("second")], Capability::ALL)?;
    let destroyed = views.step([closed(surface_0()?)])?;
    assert!(surface_requests(&destroyed).contains(&SurfaceRequest::Destroy(surface_0()?)));
    let _nothing_is_sent_for_the_refusal = views.step([refused(surface_0()?, OutputId(1))])?;
    assert_eq!(views.actor.surfaces.records().lifecycle(surface_0()?), None);
    assert!(views.actor.surfaces.records().is_open(surface_1()?));
    Ok(())
}

#[test]
fn the_stop_of_an_actor_ends_the_views_with_the_error_of_that_actor() -> TestResult {
    let mut views = views_of(vec![window("window")], Capability::ALL)?;
    let mut stop = |stopped| views.actor.handle(ViewInput::Stopped(stopped));
    let parts = [
        Stopped::Scene,
        Stopped::Renderer,
        Stopped::Scheduler,
        Stopped::Platform,
    ];
    for stopped in parts {
        assert!(matches!(stop(stopped), Err(ViewError::Stopped(part)) if part == stopped));
    }
    Ok(())
}

#[test]
fn a_run_ends_with_the_error_of_an_actor_that_stopped() -> TestResult {
    let mut views = views_of(vec![window("window")], Capability::ALL)?;
    views.inbox.push(ViewInput::Stopped(Stopped::Scheduler))?;
    let ended = views.actor.run(&views.inputs);
    assert!(matches!(ended, Err(ViewError::Stopped(Stopped::Scheduler))));
    Ok(())
}

#[test]
fn a_stop_notice_reports_its_actor_when_it_is_dropped() -> TestResult {
    let (inbox, items) = mailbox();
    drop(StopNotice::new(&inbox, Stopped::Scheduler));
    drop(inbox);
    let taken = items.take()?;
    assert!(matches!(
        taken.as_slice(),
        [ViewInput::Stopped(Stopped::Scheduler)]
    ));
    Ok(())
}

#[test]
fn a_newer_wake_time_replaces_an_earlier_one_and_other_inputs_keep_their_order() -> TestResult {
    let (inbox, items) = mailbox();
    inbox.push(wake_at(Duration::from_millis(1)))?;
    inbox.push(ViewInput::Renderer(RendererOutput::SceneWake(None)))?;
    inbox.push(wake_at(Duration::from_millis(2)))?;
    let surface = window_surface()?;
    inbox.push(ViewInput::Scheduler(SchedulerOutput::CommitState(surface)))?;
    inbox.push(wake_at(Duration::from_millis(3)))?;
    let two = Some(Duration::from_millis(2));
    let three = Some(Duration::from_millis(3));
    let taken = items.take()?;
    assert!(matches!(
        taken.as_slice(),
        [
            ViewInput::Renderer(RendererOutput::SceneWake(None)),
            ViewInput::Scheduler(SchedulerOutput::WakeAt(second)),
            ViewInput::Scheduler(SchedulerOutput::CommitState(committed)),
            ViewInput::Scheduler(SchedulerOutput::WakeAt(third)),
        ] if *second == two && *committed == surface && *third == three
    ));
    Ok(())
}

#[test]
fn a_wake_time_that_is_due_ends_the_wait_only_once() -> TestResult {
    let mut views = views_of(vec![window("window")], Capability::ALL)?;
    assert_eq!(views.actor.take_deadline(), None);
    views.actor.handle(wake_at(Duration::ZERO))?;
    let due = views.actor.take_deadline();
    assert!(due.is_some_and(|at| at <= views.clock.now()));
    assert_eq!(views.actor.take_deadline(), None);
    Ok(())
}

#[test]
fn the_wait_ends_at_the_earliest_scene_deadline_or_wake_time_that_is_still_ahead() -> TestResult {
    let mut views = views_of(vec![window("window")], Capability::ALL)?;
    let passed = views.clock.now();
    let ahead = passed + Duration::from_secs(500);
    views.actor.handle(scene_wake_at(passed))?;
    assert_eq!(views.actor.take_deadline(), None);
    views.actor.handle(scene_wake_at(ahead))?;
    views.actor.handle(wake_at(Duration::from_secs(5000)))?;
    assert_eq!(views.actor.take_deadline(), Some(ahead));
    Ok(())
}

#[test]
fn the_exit_time_of_the_run_ends_the_wait_unless_a_wake_time_is_due_sooner() -> TestResult {
    let mut setup = runtime_setup(vec![window("window")]);
    setup.run_end.exit_after(Duration::from_secs(5000));
    let mut views = Views::start(setup, Capability::ALL, host([]))?;
    let exit = views.actor.take_deadline();
    assert!(exit.is_some_and(|at| at > views.clock.now()));
    let sooner = Duration::from_secs(10);
    views.actor.handle(wake_at(sooner))?;
    assert_eq!(views.actor.take_deadline(), Some(sooner));
    Ok(())
}

#[test]
fn a_watch_of_the_app_is_requested_from_the_platform_and_a_ready_report_runs_it() -> TestResult {
    let setup = runtime_setup(vec![window("window")]);
    let ran = Rc::new(Cell::new(false));
    let seen = Rc::clone(&ran);
    let on_ready = move |_: WatchId| {
        seen.set(true);
        AfterReady::End
    };
    let descriptor = eventfd(0, EventfdFlags::CLOEXEC)?;
    let watches = &setup.watches;
    let watch = watches.watch(descriptor, Readiness::Readable, on_ready)?;
    let mut views = Views::start(setup, Capability::ALL, host([]))?;
    let ready = PlatformEvent::Watch(WatchEvent::Ready(watch));
    let requests = views.run([ready, closed(window_surface()?)])?;
    assert!(ran.get());
    assert!(requests.iter().any(|request| matches!(
        request,
        PlatformRequest::Watch(WatchRequest::Watch(id, _, Readiness::Readable)) if *id == watch
    )));
    Ok(())
}

#[test]
fn a_message_sent_from_another_thread_runs_the_handler_on_the_thread_the_views_run_on() -> TestResult
{
    let mut setup = runtime_setup(vec![window("window")]);
    let handled = Rc::new(Cell::new(None));
    let seen = Rc::clone(&handled);
    let sender = (setup.messages).add(move |message: u32| {
        seen.set(Some((message, thread::current().id())));
    });
    let mut views = Views::start(setup, Capability::ALL, host([]))?;
    let sent = thread::scope(|scope| scope.spawn(move || sender.send(7)).join());
    assert!(matches!(sent, Ok(Ok(()))));
    let _requests_the_window_sends_are_not_checked_here = views.run([closed(window_surface()?)])?;
    assert_eq!(handled.get(), Some((7, thread::current().id())));
    Ok(())
}

mod cursors;
mod drag_region_presses;
mod exported_windows;
mod facts;
mod font_roles;
mod frame_work_hints;
mod frames;
mod hosted;
mod input;
mod layers;
mod outputs;
mod panel_resizes;
mod text_input;
mod window_geometry;
