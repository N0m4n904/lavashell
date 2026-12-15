// SPDX-License-Identifier: GPL-3.0-only
use super::*;
use crate::scene_pipeline::{BuilderReport, BuiltSurface};
use crate::scheduler::FrameSequence;
use crate::test_event_loop::{SteppedEventLoop, WakeOrder};
use lavashell_actor::{EventLoop, Receiver, SteppedClock, mailbox_on};
use lavashell_core::animation::Tween;
use lavashell_core::geometry::Axis;
use lavashell_core::prelude::{Color, Modifier};
use lavashell_core::reactive::State;
use lavashell_core::view::Transition;
use lavashell_platform::SurfaceEvent;

pub(super) struct LoopViews {
    pub(super) event_loop: Rc<SteppedEventLoop>,
    pub(super) actor: ViewActor<StandIn>,
    pub(super) inputs: Receiver<ViewInput>,
    pub(super) requests: Receiver<PlatformRequest>,
}

impl LoopViews {
    pub(super) fn start(setup: RuntimeSetup) -> Result<Self, TestError> {
        let clock = SteppedClock::starting_at(Duration::ZERO);
        let event_loop = Rc::new(SteppedEventLoop::new(
            clock.clone(),
            WakeOrder::FirstWokenFirst,
        ));
        let (inbox, inputs) = mailbox_on(&clock);
        let (requests_tx, requests) = mailbox_on(&clock);
        let offered = Capability::ALL.into_iter().collect();
        let connected = Connected {
            backend: Some(TestBackend::default()),
            host: host([]),
            clock: Arc::new(clock),
            frame_work_hints: None,
        };
        let loop_clone = Rc::clone(&event_loop);
        let loop_handle: Rc<dyn EventLoop> = loop_clone;
        let home = ActorHome::EventLoop(loop_handle);
        let actor = ViewActor::<StandIn>::start(
            setup,
            SystemFonts::default(),
            &offered,
            connected,
            ViewLinks {
                requests: requests_tx,
                inbox: &inbox,
                home: &home,
            },
        )
        .map_err(StartFailure::stop_started_actors)?;
        event_loop.run_until_idle();
        Ok(Self {
            event_loop,
            actor,
            inputs,
            requests,
        })
    }

    pub(super) fn root_compositions(&self, surface: SurfaceId) -> Result<u64, TestError> {
        Ok(self
            .actor
            .surfaces
            .records()
            .open_view(surface)
            .ok_or(TestError::Missing("the open window view"))?
            .stats()
            .root_compositions)
    }

    pub(super) fn frame(
        &mut self,
        surface: SurfaceId,
        kind: FrameKind,
        sequence: u64,
    ) -> Result<(), TestError> {
        let frame = SchedulerOutput::Frame {
            surface,
            kind,
            time: FrameTime {
                sequence,
                ..FrameTime::default()
            },
        };
        self.actor.handle(ViewInput::Scheduler(frame))?;
        self.actor.turn()?;
        Ok(())
    }
}

fn configured_window(surface: SurfaceId) -> PlatformEvent {
    PlatformEvent::Surface(
        surface,
        SurfaceEvent::Configured {
            width: Some(100.dp()),
            height: Some(100.dp()),
            token: None,
            window: None,
        },
    )
}

pub(super) fn changing_view(counter: &State<u32>) -> View {
    let counter = counter.clone();
    View::new(lavashell_test_fixtures::facts(), move |ui| {
        let count = counter.get();
        let transition = Transition::new(Tween::new(Duration::from_millis(100)));
        ui.layout(Axis::Vertical, Modifier::new(), move |ui| {
            for index in 0..count {
                ui.scoped(index, Modifier::new().transition(transition), move |ui| {
                    ui.spacer(10.dp(), 10.dp(), Modifier::new().background(Color::WHITE));
                });
            }
        });
    })
}

pub(super) fn hold_scene_intake(
    views: &mut LoopViews,
    surface: SurfaceId,
    counter: &State<u32>,
) -> Result<(), TestError> {
    views
        .actor
        .handle(ViewInput::Platform(configured_window(surface)))?;
    views.actor.turn()?;
    views.event_loop.run_until_idle();
    let arrived = views.inputs.take_arrived()?;
    views.actor.handle_batch(arrived)?;
    views.frame(surface, FrameKind::Compose, 1)?;
    views.event_loop.run_until_idle();
    let arrived = views.inputs.take_arrived()?;
    views.actor.handle_batch(arrived)?;
    views.event_loop.run_until_idle();
    drop(views.inputs.take_arrived()?);
    counter.set(1);
    views.frame(surface, FrameKind::Compose, 2)?;
    counter.set(8);
    views.frame(surface, FrameKind::Compose, 3)?;
    for step in 0..16 {
        if views.actor.actors.scene.intake_held() {
            break;
        }
        assert!(views.event_loop.take_woken_turn().is_some());
        counter.set(10 + step);
        views.frame(surface, FrameKind::Compose, u64::from(4 + step))?;
    }
    assert!(views.actor.actors.scene.intake_held());
    Ok(())
}

fn assert_frame_held_until_intake_opens(kind: FrameKind) -> TestResult {
    let counter = State::new(0);
    let setup = runtime_setup(vec![SurfaceSetup::Window(
        Window::new("window", "test.app"),
        Box::new(changing_view(&counter)),
    )]);
    let mut views = LoopViews::start(setup)?;
    let surface = window_surface()?;
    hold_scene_intake(&mut views, surface, &counter)?;
    let before = views.root_compositions(surface)?;
    counter.update(|value| *value += 1);
    views.frame(surface, kind, 100)?;
    assert_eq!(views.root_compositions(surface)?, before);
    views.event_loop.run_until_idle();
    let arrived = views.inputs.take_arrived()?;
    assert!(
        arrived
            .iter()
            .any(|input| matches!(input, ViewInput::SceneIntakeOpened))
    );
    views.actor.handle_batch(arrived)?;
    assert!(!views.actor.actors.scene.intake_held());
    views.actor.turn()?;
    assert_eq!(views.root_compositions(surface)?, before + 1);
    drop(views.requests);
    Ok(())
}

#[test]
fn late_built_and_state_changed_reports_after_retirement_do_not_leak_into_built() -> TestResult {
    let mut views = views_of(vec![window("window")], Capability::ALL)?;
    let surface = window_surface()?;
    views.play([configured_window(surface)])?;
    compose_until_built(&mut views, 1)?;
    assert!(views.actor.built.contains_key(&surface));
    views.play([closed(surface)])?;
    views.feed(vec![ViewInput::Renderer(RendererOutput::Retired(surface))])?;
    assert!(!views.actor.built.contains_key(&surface));
    views
        .actor
        .handle(ViewInput::Builder(BuilderReport::Built {
            surface,
            sequence: Some(FrameSequence(99)),
            built: BuiltSurface::empty(),
        }))?;
    views
        .actor
        .handle(ViewInput::Builder(BuilderReport::StateChanged {
            surface,
            built: BuiltSurface::empty(),
        }))?;
    assert!(!views.actor.built.contains_key(&surface));
    Ok(())
}

#[test]
fn view_actor_holds_compose_frames_while_scene_intake_is_held_and_resumes_when_it_opens()
-> TestResult {
    assert_frame_held_until_intake_opens(FrameKind::Compose)
}

#[test]
fn view_actor_holds_slot_frames_while_scene_intake_is_held_and_resumes_when_it_opens() -> TestResult
{
    assert_frame_held_until_intake_opens(FrameKind::Slots)
}

#[test]
fn a_newer_wake_time_replaces_an_earlier_one_and_other_inputs_keep_their_order() -> TestResult {
    let (inbox, items) = mailbox();
    inbox.deliver(wake_at(Duration::from_millis(1)))?;
    inbox.deliver(ViewInput::Renderer(RendererOutput::SceneWake(None)))?;
    inbox.deliver(wake_at(Duration::from_millis(2)))?;
    let surface = window_surface()?;
    inbox.deliver(ViewInput::Scheduler(SchedulerOutput::CommitState(surface)))?;
    inbox.deliver(wake_at(Duration::from_millis(3)))?;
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
