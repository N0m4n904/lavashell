// SPDX-License-Identifier: GPL-3.0-only
use crate::Stopped;
use crate::app::App;
use crate::frame_report::FrameReport;
use crate::layer_surface::LayerSurface;
use crate::layers::Layer;
use crate::renderer_actor::RendererError;
use crate::run::{RunError, RuntimeSetup, SurfaceSetup};
use crate::session_lock::{self, LockConfiguration, SessionLock};
use crate::test_error::{TestError, TestResult};
use crate::test_event_loop::WakeOrder;
use crate::test_host::{created, host, runtime_setup};
use crate::test_renderer::{TestBackend, TestRendererError};
use crate::view_actor::ViewError;
use crate::view_messages::MessageSender;
use crate::window::Window;
use lavashell_actor::{EventLoop, Flow, JoinError, SpawnError};
use lavashell_core::animation::Tween;
use lavashell_core::color::Color;
use lavashell_core::frame::{FrameStage, FrameTime};
use lavashell_core::geometry::{Point, Size, Viewport};
use lavashell_core::keyboard::{Key, KeyStroke};
use lavashell_core::prelude::Modifier;
use lavashell_core::reactive::State;
use lavashell_core::surface::SurfaceId;
use lavashell_core::ui::{PointerButton, Ui};
use lavashell_core::units::{Dp, DpExt};
use lavashell_core::view::View;
use lavashell_ids::IdsExhausted;
use lavashell_platform::{
    DeviceEvent, InputSerial, KeyAction, KeyboardDevice, PlatformEvent, PointerDevice, PressState,
    SurfaceEvent, TimingEvent,
};
use lavashell_platform::{OutputId, RendererStart, SessionLockEvent};
use lavashell_test_fixtures::{input_time_at_millis, issued_surface_id};
use loop_run::{LoopPlatform, LoopRun};
use loop_stand_in::Command;
use std::cell::{Cell, RefCell};
use std::collections::BTreeSet;
use std::rc::Rc;
use std::sync::mpsc;
use std::thread::{self, ThreadId};
use std::time::Duration;

mod loop_run;
mod loop_stand_in;

const UPTIME: Duration = Duration::from_secs(36_000);
const WINDOW_SIZE: Size = Size::new(Dp::new(100.0), Dp::new(100.0));
const MOUSE: PointerDevice = PointerDevice(1);
const KEYBOARD: KeyboardDevice = KeyboardDevice(2);
const SERIAL: InputSerial = InputSerial(3);

type Viewed = Rc<RefCell<Vec<(ThreadId, FrameTime, Size)>>>;

fn window_surface() -> Result<SurfaceId, IdsExhausted> {
    issued_surface_id(0)
}

fn window_of(view: View) -> SurfaceSetup {
    let window = Window::new("window", "test.app").size(WINDOW_SIZE.width, WINDOW_SIZE.height);
    SurfaceSetup::Window(window, Box::new(view))
}

fn empty_window() -> SurfaceSetup {
    window_of(View::new(lavashell_test_fixtures::facts(), |_| {}))
}

fn viewing(surfaces: Vec<SurfaceSetup>) -> (RuntimeSetup, Viewed) {
    let mut setup = runtime_setup(surfaces);
    let viewed = Viewed::default();
    let views = Rc::clone(&viewed);
    setup.observers.view = Some(Box::new(
        move |_, time: FrameTime, viewport: Viewport, _: &View| {
            views
                .borrow_mut()
                .push((thread::current().id(), time, viewport.size));
        },
    ));
    (setup, viewed)
}

fn shown(surface: SurfaceId) -> [Command; 2] {
    let configured = SurfaceEvent::Configured {
        width: Some(WINDOW_SIZE.width),
        height: Some(WINDOW_SIZE.height),
        token: None,
        window: None,
    };
    [
        Command::Attach(surface),
        Command::Event(PlatformEvent::Surface(surface, configured)),
    ]
}

fn display_ready(surface: SurfaceId) -> Command {
    Command::Timing(TimingEvent::DisplayReady(surface))
}

fn device(event: DeviceEvent) -> Command {
    Command::Event(PlatformEvent::Device(event))
}

fn click(surface: SurfaceId, at: Point) -> [Command; 3] {
    let button = |state| DeviceEvent::Button {
        pointer: MOUSE,
        button: PointerButton::Primary,
        state,
        at,
        time: input_time_at_millis(40),
        serial: SERIAL,
    };
    [
        device(DeviceEvent::PointerEnter {
            pointer: MOUSE,
            surface,
            at,
        }),
        device(button(PressState::Pressed)),
        device(button(PressState::Released)),
    ]
}

fn key_press(surface: SurfaceId, key: Key) -> [Command; 2] {
    [
        device(DeviceEvent::KeyboardFocus {
            keyboard: KEYBOARD,
            surface: Some(surface),
        }),
        device(DeviceEvent::Key {
            keyboard: KEYBOARD,
            code: 0,
            stroke: KeyStroke {
                key: Some(key),
                text: None,
            },
            action: KeyAction::Pressed(SERIAL),
        }),
    ]
}

#[test]
fn the_first_frame_for_a_window_is_composed_built_and_rendered_on_the_event_loop_thread()
-> TestResult {
    let (mut setup, viewed) = viewing(vec![empty_window()]);
    let reports = Rc::new(RefCell::new(Vec::new()));
    let reported = Rc::clone(&reports);
    setup.observers.frame_report = Some(Box::new(move |report: FrameReport| {
        reported.borrow_mut().push((report.surface, report.stage));
    }));
    let run = LoopRun::start(setup, UPTIME);
    run.event_loop.run_until_idle();
    let surface = window_surface()?;
    let windows: Vec<SurfaceId> = (created(&run.take_requests()).into_iter())
        .map(|(created, _)| created)
        .collect();
    assert_eq!(windows, [surface]);
    run.play(shown(surface))?;
    let views = thread::current().id();
    let composed: Vec<_> = (viewed.borrow().iter())
        .map(|&(thread, time, size)| (thread, time.sequence, size))
        .collect();
    assert_eq!(composed, [(views, 1, WINDOW_SIZE)]);
    let rendered: Vec<_> = (run.prepared().into_iter())
        .map(|(thread, time)| (thread, time.sequence))
        .collect();
    assert_eq!(rendered, [(views, 1)]);
    assert_eq!(*reports.borrow(), [(surface, FrameStage::Submitted)]);
    assert!(run.take_outcome().is_none());
    Ok(())
}

#[test]
fn pointer_and_key_input_change_the_state_of_the_view_and_render_it_again() -> TestResult {
    let presses = State::new(0_u32);
    let keys = State::new(Vec::new());
    let (shown_presses, shown_keys) = (presses.clone(), keys.clone());
    let view = View::new(lavashell_test_fixtures::facts(), move |ui| {
        let (pressing, hearing) = (shown_presses.clone(), shown_keys.clone());
        shown_presses.track();
        shown_keys.track();
        let target = Modifier::new()
            .on_activate(move |_| pressing.update(|presses| *presses += 1))
            .on_key(move |shortcut| {
                hearing.update(|keys| keys.push(shortcut.key));
                true
            });
        ui.spacer(WINDOW_SIZE.width, WINDOW_SIZE.height, target);
    });
    let (setup, viewed) = viewing(vec![window_of(view)]);
    let run = LoopRun::start(setup, UPTIME);
    let surface = window_surface()?;
    run.play(shown(surface))?;
    run.play([display_ready(surface)])?;
    assert_eq!(run.prepared().len(), 1);
    run.play(click(surface, Point::new(50.dp(), 50.dp())))?;
    assert_eq!(presses.get(), 1);
    assert_eq!(run.prepared().len(), 2);
    run.play([display_ready(surface)])?;
    run.play(key_press(surface, Key::Enter))?;
    assert_eq!(keys.get(), [Key::Enter]);
    assert_eq!(run.prepared().len(), 3);
    assert_eq!(viewed.borrow().len(), 3);
    assert!(run.take_outcome().is_none());
    Ok(())
}

#[test]
fn an_animation_that_starts_later_wakes_the_views_through_a_timer_on_the_event_loop() -> TestResult
{
    let delay = Duration::from_millis(500);
    let fade_in = Duration::from_secs(1);
    let view = View::new(lavashell_test_fixtures::facts(), move |ui| {
        match ui.animate_presence("fade", 1.0_f64, 0.0, Tween::new(fade_in).delay(delay)) {
            Ok(animation) => {
                let faded = Modifier::new()
                    .background(Color::WHITE)
                    .animated_opacity(animation);
                ui.spacer(50.dp(), 50.dp(), faded);
            }
            Err(error) => ui.fail(error),
        }
    });
    let setup = runtime_setup(vec![window_of(view)]);
    let run = LoopRun::start(setup, UPTIME);
    let surface = window_surface()?;
    run.play(shown(surface))?;
    run.play([display_ready(surface)])?;
    let first: Vec<Duration> = run.prepared().iter().map(|(_, time)| time.now).collect();
    assert_eq!(first, [UPTIME]);
    assert_eq!(run.event_loop.next_alarm(), Some(UPTIME + delay));
    assert_eq!(run.event_loop.ring_next_alarm(), Some(UPTIME + delay));
    let woken: Vec<Duration> = run.prepared().iter().map(|(_, time)| time.now).collect();
    assert_eq!(woken, [UPTIME, UPTIME + delay]);
    assert!(run.take_outcome().is_none());
    Ok(())
}

#[test]
fn a_platform_that_closes_stops_the_views_and_removes_every_turn_the_run_added() -> TestResult {
    let setup = runtime_setup(vec![empty_window()]);
    let run = LoopRun::start(setup, UPTIME);
    let surface = window_surface()?;
    run.play(shown(surface))?;
    run.play([Command::Close])?;
    assert!(matches!(
        run.take_outcome(),
        Some(Err(RunError::View(ViewError::Stopped(Stopped::Platform))))
    ));
    assert_eq!(run.event_loop.turns_left(), 0);
    assert_eq!(run.turns_at_end(), Some(0));
    assert_eq!(run.event_loop.next_alarm(), None);
    Ok(())
}

#[test]
fn closing_the_last_window_ends_the_run_cleanly_and_removes_every_turn_the_run_added() -> TestResult
{
    let setup = runtime_setup(vec![empty_window()]);
    let run = LoopRun::start(setup, UPTIME);
    let surface = window_surface()?;
    run.play(shown(surface))?;
    run.play([Command::Event(PlatformEvent::Surface(
        surface,
        SurfaceEvent::Closed,
    ))])?;
    let outcome = run
        .take_outcome()
        .ok_or(TestError::Missing("the end of the run"))?;
    assert!(outcome.is_ok());
    assert_eq!(run.event_loop.turns_left(), 0);
    assert_eq!(run.turns_at_end(), Some(0));
    Ok(())
}

fn platform_waking(order: WakeOrder) -> LoopPlatform {
    LoopPlatform {
        order,
        ..LoopPlatform::default()
    }
}

#[test]
fn the_run_ends_cleanly_whichever_woken_turn_the_event_loop_takes_first() -> TestResult {
    for order in WakeOrder::ALL {
        let setup = runtime_setup(vec![empty_window()]);
        let run = LoopRun::start_on(setup, UPTIME, platform_waking(order));
        let surface = window_surface()?;
        run.play(shown(surface))?;
        run.play([Command::Event(PlatformEvent::Surface(
            surface,
            SurfaceEvent::Closed,
        ))])?;
        let outcome = run
            .take_outcome()
            .ok_or(TestError::Missing("the end of the run"))?;
        assert!(outcome.is_ok(), "{order:?}");
        assert_eq!(run.event_loop.turns_left(), 0, "{order:?}");
        assert_eq!(run.turns_at_end(), Some(0), "{order:?}");
    }
    Ok(())
}

#[test]
fn a_platform_without_panels_ends_a_run_with_a_panel_before_any_turn() {
    let panel = SurfaceSetup::Panel(Layer::new(LayerSurface::new("bar"), |_| {}));
    let setup = runtime_setup(vec![panel]);
    let platform = LoopPlatform {
        offered: BTreeSet::new(),
        ..platform_waking(WakeOrder::FirstWokenFirst)
    };
    let run = LoopRun::start_on(setup, UPTIME, platform);
    assert!(matches!(
        run.take_outcome(),
        Some(Err(RunError::Unsupported(_)))
    ));
    assert_eq!(run.event_loop.turns_left(), 0);
    assert_eq!(run.turns_at_end(), Some(0));
}

#[test]
fn a_renderer_that_fails_on_the_event_loop_ends_the_run_with_its_failure() -> TestResult {
    for order in WakeOrder::ALL {
        let (starts, started) = mpsc::channel();
        let platform = LoopPlatform {
            backend: TestBackend::failing_draw(starts),
            ..platform_waking(order)
        };
        let run = LoopRun::start_on(runtime_setup(vec![empty_window()]), UPTIME, platform);
        run.play(shown(window_surface()?))?;
        assert!(
            matches!(
                run.take_outcome(),
                Some(Err(RunError::RunRenderer(JoinError::Failed(
                    RendererError::Draw(TestRendererError::DrawFailed)
                ))))
            ),
            "{order:?}"
        );
        assert_eq!(run.event_loop.turns_left(), 0, "{order:?}");
        assert_eq!(run.turns_at_end(), Some(0), "{order:?}");
        assert_eq!(
            started.try_iter().collect::<Vec<_>>(),
            [RendererStart::Initial]
        );
    }
    Ok(())
}

#[test]
fn a_renderer_that_cannot_start_ends_the_run_once_the_started_actors_left_the_event_loop() {
    let platform = LoopPlatform {
        backend: TestBackend::registering_effects_twice(),
        ..LoopPlatform::default()
    };
    let run = LoopRun::start_on(runtime_setup(vec![empty_window()]), UPTIME, platform);
    assert!(run.take_outcome().is_none());
    assert_ne!(run.event_loop.turns_left(), 0);
    run.event_loop.run_until_idle();
    assert!(matches!(
        run.take_outcome(),
        Some(Err(RunError::StartRenderer(SpawnError::Start(
            RendererError::Start(_)
        ))))
    ));
    assert_eq!(run.turns_at_end(), Some(0));
    assert_eq!(run.event_loop.turns_left(), 0);
}

fn locking(handle: &SessionLock) -> RuntimeSetup {
    let mut setup = runtime_setup(Vec::new());
    setup.session_lock = Some(LockConfiguration::new(handle.clone(), |_| |_: &mut Ui| {}));
    setup
}

#[test]
fn views_that_fail_to_open_their_surfaces_end_the_run_once_every_started_actor_left_the_loop() {
    let run = LoopRun::start(locking(&SessionLock::new()), UPTIME);
    assert!(run.take_outcome().is_none());
    run.event_loop.run_until_idle();
    assert!(matches!(
        run.take_outcome(),
        Some(Err(RunError::View(ViewError::SessionLock(
            session_lock::Error::WithoutOutput
        ))))
    ));
    assert_eq!(run.turns_at_end(), Some(0));
    assert_eq!(run.event_loop.turns_left(), 0);
}

#[test]
fn a_view_failure_stops_the_running_actors_and_ends_the_run_with_the_failure() -> TestResult {
    let platform = LoopPlatform {
        host: host([OutputId(1)]),
        ..LoopPlatform::default()
    };
    let run = LoopRun::start_on(locking(&SessionLock::new()), UPTIME, platform);
    run.event_loop.run_until_idle();
    let running = run.event_loop.turns_left();
    assert!(running > 2, "{running}");
    assert!(run.take_outcome().is_none());
    run.play([Command::Event(PlatformEvent::Lock(
        SessionLockEvent::Finished,
    ))])?;
    assert!(matches!(
        run.take_outcome(),
        Some(Err(RunError::View(ViewError::SessionLock(
            session_lock::Error::Ended
        ))))
    ));
    assert_eq!(run.turns_at_end(), Some(0));
    assert_eq!(run.event_loop.turns_left(), 0);
    Ok(())
}

const SELF_SENT_MESSAGES: u32 = 50;

#[test]
fn a_view_that_keeps_messaging_itself_lets_every_other_woken_turn_run_between_its_turns() {
    let mut setup = runtime_setup(vec![empty_window()]);
    let delivered = Rc::new(Cell::new(0_u32));
    let resend: Rc<RefCell<Option<MessageSender<u32>>>> = Rc::default();
    let (counting, resending) = (Rc::clone(&delivered), Rc::clone(&resend));
    let sender = setup.messages.add(move |number: u32| {
        counting.set(counting.get() + 1);
        if number < SELF_SENT_MESSAGES
            && let Some(sender) = resending.borrow().as_ref()
        {
            assert_eq!(sender.send(number + 1), Ok(()));
        }
    });
    *resend.borrow_mut() = Some(sender.clone());
    let run = LoopRun::start(setup, UPTIME);
    run.event_loop.run_until_idle();
    let probed = Rc::new(Cell::new(None));
    let (probing, seen) = (Rc::clone(&probed), Rc::clone(&delivered));
    let probe: &dyn EventLoop = run.event_loop.as_ref();
    let wake_probe = probe.add_turns(Box::new(move || {
        probing.set(Some(seen.get()));
        Flow::Stop
    }));
    assert_eq!(sender.send(1), Ok(()));
    wake_probe();
    run.event_loop.run_until_idle();
    assert_eq!(probed.get(), Some(1));
    assert_eq!(delivered.get(), SELF_SENT_MESSAGES);
    assert!(run.take_outcome().is_none());
}

#[test]
fn an_app_without_a_surface_run_on_an_event_loop_ends_before_any_turn() -> TestResult {
    let run = LoopRun::start_app(App::new().facts(lavashell_test_fixtures::facts()), UPTIME)?;
    assert!(matches!(
        run.take_outcome(),
        Some(Err(RunError::NoSurfaces))
    ));
    assert_eq!(run.turns_at_end(), Some(0));
    Ok(())
}

#[test]
fn an_app_run_on_an_event_loop_shows_its_window_and_ends_once_the_window_closes() -> TestResult {
    let mut app = App::new().facts(lavashell_test_fixtures::facts());
    let window = Window::new("window", "test.app").size(WINDOW_SIZE.width, WINDOW_SIZE.height);
    app.window(window, |_| {})?;
    let run = LoopRun::start_app(app, UPTIME)?;
    run.event_loop.run_until_idle();
    let surface = window_surface()?;
    run.play(shown(surface))?;
    assert_eq!(run.prepared().len(), 1);
    run.play([Command::Event(PlatformEvent::Surface(
        surface,
        SurfaceEvent::Closed,
    ))])?;
    assert!(matches!(run.take_outcome(), Some(Ok(()))));
    assert_eq!(run.turns_at_end(), Some(0));
    assert_eq!(run.event_loop.turns_left(), 0);
    Ok(())
}
