// SPDX-License-Identifier: GPL-3.0-only
use super::input::{pointer_enters, pointer_moves, primary_button};
use super::*;
use crate::hosted_views::{HostedView, HostedViews};
use crate::scheduler::ViewState;
use crate::test_log::recorded;
use lavashell_core::animation::Tween;
use lavashell_core::geometry::{Axis, Color, Point, Rect};
use lavashell_core::input_method::{SessionId, TextCommand};
use lavashell_core::keyboard::{Key, KeyStroke, Shortcut};
use lavashell_core::prelude::{Modifier, TextFieldOptions};
use lavashell_core::reactive::State;
use lavashell_core::scene::DrawCommand;
use lavashell_core::scene::tree::{ApplyError, SceneNodeId, SceneTree};
use lavashell_core::ui::Ui;
use lavashell_core::units::Dp;
use lavashell_core::view::{Cursor, Presence, Transition};
use lavashell_platform::{
    DeviceEvent, InputRequest, InputSerial, KeyAction, KeyboardDevice, PressState, SurfaceEvent,
    TextInputRequest,
};

#[path = "hosted/nested.rs"]
mod nested;
#[path = "hosted/windows.rs"]
mod windows;

const KEYBOARD: KeyboardDevice = KeyboardDevice(1);
const HOST_SIZE: Size = Size::new(Dp::new(300.0), Dp::new(200.0));
const GRAFT_SIZE: Size = Size::new(Dp::new(200.0), Dp::new(100.0));
const FIELD_HEIGHT: Dp = Dp::new(40.0);
const PADDING: Dp = Dp::new(20.0);
const GUEST_COLOR: Color = Color::rgb(0x0030_9060);
const IN_GRAFT: Point = Point::new(Dp::new(40.0), Dp::new(40.0));
const IN_HOST_FIELD: Point = Point::new(Dp::new(40.0), Dp::new(140.0));
const OUTSIDE_EVERY_FIELD: Point = Point::new(Dp::new(260.0), Dp::new(180.0));

fn graft_box() -> Rect {
    Rect::new(PADDING, PADDING, GRAFT_SIZE.width, GRAFT_SIZE.height)
}

struct Host {
    heard: State<Vec<Shortcut>>,
    typed: State<String>,
    guest: Rc<RefCell<Option<HostedView>>>,
    grafts: State<bool>,
}

impl Host {
    fn grafting(guest: Option<HostedView>) -> Self {
        Self {
            heard: State::new(Vec::new()),
            typed: State::new(String::new()),
            guest: Rc::new(RefCell::new(guest)),
            grafts: State::new(true),
        }
    }

    fn view(&self) -> View {
        let (hearing, typing) = (self.heard.clone(), self.typed.clone());
        let (grafted, grafting) = (Rc::clone(&self.guest), self.grafts.clone());
        View::new(lavashell_test_fixtures::facts(), move |ui| {
            let keys = hearing.clone();
            let root = Modifier::new().padding(PADDING).on_key(move |shortcut| {
                keys.update(|heard| heard.push(shortcut));
                false
            });
            let (typing, grafted) = (typing.clone(), Rc::clone(&grafted));
            let grafts = grafting.get();
            ui.layout(Axis::Vertical, root, move |ui| {
                match &*grafted.borrow() {
                    Some(guest) if grafts => guest.graft(ui, GRAFT_SIZE, Modifier::new()),
                    Some(_) | None => {
                        ui.spacer(GRAFT_SIZE.width, GRAFT_SIZE.height, Modifier::new());
                    }
                }
                text_field(
                    ui,
                    &typing,
                    Modifier::new().size(GRAFT_SIZE.width, FIELD_HEIGHT),
                );
            });
        })
    }

    fn window(&self, title: &str) -> SurfaceSetup {
        let window = Window::new(title, "test.app").size(HOST_SIZE.width, HOST_SIZE.height);
        SurfaceSetup::Window(window, Box::new(self.view()))
    }
}

fn text_field(ui: &mut Ui, typed: &State<String>, modifier: Modifier) {
    let changed = typed.clone();
    ui.text_input(
        typed.get(),
        TextFieldOptions::default(),
        modifier,
        move |value| {
            changed.set(value);
        },
    );
}

fn guest_field(typed: &State<String>) -> impl FnMut(&mut Ui) + 'static {
    let typing = typed.clone();
    move |ui| {
        let field = Modifier::new()
            .size(GRAFT_SIZE.width, GRAFT_SIZE.height)
            .background(GUEST_COLOR);
        text_field(ui, &typing, field);
    }
}

struct Hosting {
    views: Views,
    host: Host,
    guest_typed: State<String>,
}

impl Hosting {
    fn composed() -> Result<Self, TestError> {
        let hosted = crate::test_host::closed_hosted_views();
        let guest_typed = State::new(String::new());
        let guest = hosted.create(guest_field(&guest_typed))?;
        let host = Host::grafting(Some(guest));
        let views = start_hosting(hosted, vec![host.window("host")])?;
        Ok(Self {
            views,
            host,
            guest_typed,
        })
    }

    fn sessions(
        &mut self,
        events: impl IntoIterator<Item = PlatformEvent>,
    ) -> Result<Vec<TextInputRequest>, TestError> {
        Ok(text_input_requests(self.views.step(events)?))
    }
}

fn start_hosting(hosted: HostedViews, windows: Vec<SurfaceSetup>) -> Result<Views, TestError> {
    let surfaces = windows.len();
    let mut setup = runtime_setup(windows);
    setup.hosted = hosted;
    let mut views = Views::start(setup, Capability::ALL, host([]))?;
    for index in (0..).take(surfaces) {
        let surface = issued_surface_id(index)?;
        views.play([configured_window(surface)])?;
        compose_until_built_on(&mut views, surface, 1)?;
    }
    Ok(views)
}

fn configured_window(surface: SurfaceId) -> PlatformEvent {
    PlatformEvent::Surface(
        surface,
        SurfaceEvent::Configured {
            width: Some(HOST_SIZE.width),
            height: Some(HOST_SIZE.height),
            token: None,
            window: None,
        },
    )
}

fn grafted_fills(views: &Views, surface: SurfaceId, color: Color) -> Vec<Rect> {
    let built = views.actor.built_surface(surface);
    let presented = built.scene.at(Duration::ZERO);
    let leaves = presented.paint_order().leaves();
    leaves
        .filter(|leaf| leaf.key.namespace != SceneTree::ROOT)
        .flat_map(|leaf| {
            (leaf.content.commands().iter()).filter_map(move |command| match command {
                DrawCommand::Fill { shape, brush } if *brush == color.into() => {
                    let drawn = shape.bounds();
                    let far = Point::new(drawn.x + drawn.width, drawn.y + drawn.height);
                    Rect::bounding([drawn.origin(), far].map(|at| leaf.world.map_point(at)))
                }
                _ => None,
            })
        })
        .collect()
}

fn grafted_leaves(views: &Views, surface: SurfaceId) -> usize {
    let built = views.actor.built_surface(surface);
    let presented = built.scene.at(Duration::ZERO);
    (presented.paint_order().leaves())
        .filter(|leaf| leaf.key.namespace != SceneTree::ROOT)
        .count()
}

fn wanted_state(views: &Views, surface: SurfaceId) -> Option<ViewState> {
    match views
        .actor
        .surfaces
        .wanted_frame(surface, false, views.actor.clock.now())?
    {
        SchedulerInput::Wants { view, .. } => Some(view),
        _ => None,
    }
}

fn text_input_requests(requests: Vec<PlatformRequest>) -> Vec<TextInputRequest> {
    (requests.into_iter())
        .filter_map(|request| match request {
            PlatformRequest::TextInput(request) => Some(request),
            _ => None,
        })
        .collect()
}

fn shown_cursors(requests: Vec<PlatformRequest>) -> Vec<Cursor> {
    (requests.into_iter())
        .filter_map(|request| match request {
            PlatformRequest::Input(InputRequest::SetCursor(_, cursor)) => Some(cursor),
            _ => None,
        })
        .collect()
}

fn press_at(surface: SurfaceId, at: Point) -> [PlatformEvent; 3] {
    [
        pointer_enters(surface),
        primary_button(PressState::Pressed, at),
        primary_button(PressState::Released, at),
    ]
}

fn key_press(surface: SurfaceId, key: Key) -> [PlatformEvent; 2] {
    let focus = DeviceEvent::KeyboardFocus {
        keyboard: KEYBOARD,
        surface: Some(surface),
    };
    let press = DeviceEvent::Key {
        keyboard: KEYBOARD,
        code: 87,
        stroke: KeyStroke {
            key: Some(key),
            text: None,
        },
        action: KeyAction::Pressed(InputSerial(2)),
    };
    [PlatformEvent::Device(focus), PlatformEvent::Device(press)]
}

fn commit(surface: SurfaceId, text: &str) -> PlatformEvent {
    let commit = TextCommand::Commit(text.to_owned());
    PlatformEvent::Surface(surface, SurfaceEvent::Text(commit))
}

fn restart(views: &mut Views, surface: SurfaceId) -> TestResult {
    let error = ApplyError::UnknownNode(SceneNodeId(0));
    views
        .actor
        .handle(ViewInput::Builder(BuilderReport::Restart {
            surface,
            error,
        }))?;
    Ok(())
}

#[test]
fn a_hosted_view_is_built_inside_the_window_that_grafts_it_at_its_graft() -> TestResult {
    let hosting = Hosting::composed()?;
    let fills = grafted_fills(&hosting.views, window_surface()?, GUEST_COLOR);
    assert_eq!(fills, [graft_box()]);
    Ok(())
}

#[test]
fn a_press_on_a_hosted_view_publishes_its_text_session_and_text_commands_edit_it() -> TestResult {
    let mut hosting = Hosting::composed()?;
    let surface = window_surface()?;
    let opened = hosting.sessions(press_at(surface, IN_GRAFT))?;
    assert_eq!(opened.len(), 1);
    assert!((opened.iter()).all(|request| request.surface == surface && request.session.is_some()));
    hosting.views.play([commit(surface, "Z")])?;
    assert_eq!(hosting.guest_typed.get(), "Z");
    assert_eq!(hosting.host.typed.get(), "");
    assert_eq!(hosting.host.heard.get(), []);
    Ok(())
}

#[test]
fn a_key_a_hosted_view_leaves_unhandled_reaches_the_window_handlers_without_a_warning() -> TestResult
{
    let mut hosting = Hosting::composed()?;
    let surface = window_surface()?;
    hosting.views.play(press_at(surface, IN_GRAFT))?;
    let (played, logged) = recorded(|| hosting.views.play(key_press(surface, Key::F11)))?;
    played?;
    assert_eq!(hosting.host.heard.get(), [Shortcut::key(Key::F11)]);
    let warnings: Vec<_> = (logged.iter())
        .filter(|(level, _)| *level <= log::Level::Warn)
        .collect();
    assert_eq!(warnings, Vec::<&(log::Level, String)>::new());
    Ok(())
}

#[test]
fn a_dropped_hosted_view_has_its_idle_window_recompose_without_it() -> TestResult {
    let mut hosting = Hosting::composed()?;
    let surface = window_surface()?;
    assert_eq!(
        wanted_state(&hosting.views, surface),
        Some(ViewState::Unchanged)
    );
    let removed = hosting.host.guest.borrow_mut().take();
    assert!(removed.is_some());
    drop(removed);
    assert_eq!(
        wanted_state(&hosting.views, surface),
        Some(ViewState::Changed)
    );
    compose_until_built(&mut hosting.views, 2)?;
    assert_eq!(grafted_leaves(&hosting.views, surface), 0);
    assert_eq!(
        wanted_state(&hosting.views, surface),
        Some(ViewState::Unchanged)
    );
    Ok(())
}

#[test]
fn a_restarted_window_shows_its_live_hosted_view_again() -> TestResult {
    let mut hosting = Hosting::composed()?;
    let surface = window_surface()?;
    restart(&mut hosting.views, surface)?;
    compose_until_built(&mut hosting.views, 2)?;
    restart(&mut hosting.views, surface)?;
    compose_until_built(&mut hosting.views, 3)?;
    let fills = grafted_fills(&hosting.views, surface, GUEST_COLOR);
    assert_eq!(fills, [graft_box()]);
    Ok(())
}

#[test]
fn a_window_restarted_after_its_hosted_view_drops_builds_without_another_restart() -> TestResult {
    let mut hosting = Hosting::composed()?;
    let surface = window_surface()?;
    drop(hosting.host.guest.borrow_mut().take());
    restart(&mut hosting.views, surface)?;
    compose_until_built(&mut hosting.views, 2)?;
    compose_until_built(&mut hosting.views, 3)?;
    assert_eq!(grafted_leaves(&hosting.views, surface), 0);
    Ok(())
}

#[test]
fn a_hosted_view_created_while_its_host_composes_shows_in_the_first_frame() -> TestResult {
    let hosted = crate::test_host::closed_hosted_views();
    let (creating, created) = (hosted.clone(), Rc::new(RefCell::new(None)));
    let kept = Rc::clone(&created);
    let typed = State::new(String::new());
    let view = View::new(lavashell_test_fixtures::facts(), move |ui| {
        let mut guest = kept.borrow_mut();
        if guest.is_none() {
            *guest = creating.create(guest_field(&typed)).ok();
        }
        ui.layout(Axis::Vertical, Modifier::new().padding(PADDING), |ui| {
            if let Some(guest) = &*guest {
                guest.graft(ui, GRAFT_SIZE, Modifier::new());
            }
        });
    });
    let window = Window::new("host", "test.app").size(HOST_SIZE.width, HOST_SIZE.height);
    let views = start_hosting(hosted, vec![SurfaceSetup::Window(window, Box::new(view))])?;
    assert!(created.borrow().is_some());
    let fills = grafted_fills(&views, window_surface()?, GUEST_COLOR);
    assert_eq!(fills, [graft_box()]);
    Ok(())
}

#[test]
fn the_animation_deadline_of_a_hosted_view_schedules_frames_of_its_window() -> TestResult {
    let hosted = crate::test_host::closed_hosted_views();
    let fade = Duration::from_millis(200);
    let guest = hosted.create(move |ui| {
        let fading = Modifier::new()
            .background(GUEST_COLOR)
            .transition(Transition::new(Tween::new(fade)).enter(Presence::fade()));
        ui.key("fading", fading, |ui| {
            ui.spacer(GRAFT_SIZE.width, GRAFT_SIZE.height, Modifier::new());
        });
    })?;
    let host = Host::grafting(Some(guest));
    let views = start_hosting(hosted, vec![host.window("host")])?;
    let surface = window_surface()?;
    let host_view = (views.actor.surfaces.records().open_view(surface))
        .ok_or(TestError::Missing("the view of the window"))?;
    assert_eq!(host_view.next_deadline(), None);
    let Some(SchedulerInput::Wants { deadline, .. }) =
        views
            .actor
            .surfaces
            .wanted_frame(surface, false, views.actor.clock.now())
    else {
        return Err(TestError::Missing("the frame the window wants"));
    };
    assert_eq!(deadline, Some(fade));
    Ok(())
}

#[test]
fn text_sessions_of_the_host_and_its_hosted_view_never_share_a_number() -> TestResult {
    let mut hosting = Hosting::composed()?;
    let surface = window_surface()?;
    let mut published = Vec::new();
    for at in [IN_HOST_FIELD, IN_GRAFT, OUTSIDE_EVERY_FIELD, IN_HOST_FIELD] {
        let requests = hosting.sessions(press_at(surface, at))?;
        let [TextInputRequest { session, .. }] = &requests[..] else {
            return Err(TestError::Missing("one text session change for each press"));
        };
        published.push(session.as_ref().map(|session| session.id));
    }
    assert_eq!(
        published,
        [Some(1), Some(2), None, Some(3)].map(|id| id.map(SessionId))
    );
    Ok(())
}

#[test]
fn the_cursor_over_a_hosted_view_is_the_cursor_its_view_shows() -> TestResult {
    let mut hosting = Hosting::composed()?;
    let surface = window_surface()?;
    let mut cursors = Vec::new();
    for at in [OUTSIDE_EVERY_FIELD, IN_GRAFT, OUTSIDE_EVERY_FIELD] {
        let requests = hosting
            .views
            .step([pointer_enters(surface), pointer_moves(at)])?;
        cursors.push(shown_cursors(requests).last().copied());
    }
    assert_eq!(
        cursors,
        [Cursor::Default, Cursor::Text, Cursor::Default].map(Some)
    );
    Ok(())
}

struct PacedGuest {
    deadline: Option<Duration>,
    presented: std::cell::RefCell<Vec<(Duration, Option<Duration>)>>,
}

#[derive(Clone)]
struct SharedPacedGuest(Rc<PacedGuest>);

impl crate::ProcessGuest for SharedPacedGuest {
    fn wake_on_arrival(&self, _wake: lavashell_actor::Outlet<()>) {}

    fn deliver(&self, _delivery: lavashell_core::view::GraftDelivery) {}

    fn receive(&self) -> Vec<lavashell_core::view::BubbleTicket> {
        Vec::new()
    }

    fn needs_frame(&self, now: Duration) -> bool {
        self.0.deadline.is_some_and(|due| due <= now)
    }

    fn next_deadline(&self) -> Option<Duration> {
        self.0.deadline
    }

    fn frame_into(
        &self,
        _viewport: lavashell_core::geometry::Viewport,
        _timing: FrameTime,
        _sink: &mut dyn lavashell_core::scene::ChangeSink<Error = lavashell_actor::Closed>,
    ) -> Result<(), lavashell_actor::Closed> {
        Ok(())
    }

    fn presented(&self, at: Duration, refresh: Option<Duration>) {
        self.0.presented.borrow_mut().push((at, refresh));
    }

    fn cursor(&self) -> Cursor {
        Cursor::default()
    }

    fn text_session(&self) -> Option<lavashell_core::input_method::TextSession> {
        None
    }

    fn apply_text(&self, _command: lavashell_core::input_method::TextCommand) {}

    fn set_accessibility_active(&self, _active: bool) {}

    fn accessibility_revision(&self) -> Option<u64> {
        None
    }

    fn accessibility_tree(&self) -> Option<lavashell_core::accessibility::AccessibilityTree> {
        None
    }

    fn accessibility_action(
        &self,
        _request: lavashell_core::accessibility::ActionRequest,
    ) -> lavashell_core::accessibility::ActionOutcome {
        lavashell_core::accessibility::ActionOutcome::Ignored(
            lavashell_core::accessibility::IgnoredBecause::UnknownTarget,
        )
    }
}

#[test]
fn process_guest_deadlines_and_presentations_reach_the_guest() -> TestResult {
    use crate::frame_report::FrameReport;
    use lavashell_core::frame::FrameStage;
    use std::cell::RefCell;

    let deadline = Duration::from_millis(50);
    let guest_impl = SharedPacedGuest(Rc::new(PacedGuest {
        deadline: Some(deadline),
        presented: RefCell::new(Vec::new()),
    }));
    let hosted = crate::test_host::closed_hosted_views();
    let guest = hosted.create_for_process(guest_impl.clone())?;
    let host = Host::grafting(Some(guest));
    let mut views = start_hosting(hosted, vec![host.window("host")])?;
    let surface = window_surface()?;
    let Some(SchedulerInput::Wants {
        view: before_view,
        deadline: before_deadline,
        ..
    }) = views
        .actor
        .surfaces
        .wanted_frame(surface, false, Duration::from_millis(49))
    else {
        return Err(TestError::Missing("the frame wanted before the deadline"));
    };
    assert_eq!(before_view, ViewState::Unchanged);
    assert_eq!(before_deadline, Some(deadline));
    let Some(SchedulerInput::Wants {
        view: at_view,
        deadline: at_deadline,
        ..
    }) = views
        .actor
        .surfaces
        .wanted_frame(surface, false, Duration::from_millis(50))
    else {
        return Err(TestError::Missing("the frame wanted at the deadline"));
    };
    assert_eq!(at_view, ViewState::Slots);
    assert_eq!(at_deadline, Some(deadline));
    let measured_refresh = Duration::from_nanos(8_333_333);
    views
        .actor
        .scheduler_output(crate::scheduler::SchedulerOutput::Report(Box::new(
            FrameReport {
                surface,
                timing: FrameTime {
                    now: Duration::from_millis(50),
                    presentation: Duration::from_millis(66),
                    delta: Duration::from_millis(16),
                    refresh: Some(Duration::from_millis(16)),
                    sequence: 7,
                },
                stage: FrameStage::Presented,
                observed: Duration::from_millis(67),
                presentation_time: Some(Duration::from_millis(67)),
                presented_refresh: Some(measured_refresh),
                metrics: None,
                flags: None,
                submission: None,
            },
        )))?;
    assert_eq!(
        *guest_impl.0.presented.borrow(),
        vec![(Duration::from_millis(67), Some(measured_refresh))]
    );
    Ok(())
}

#[test]
fn a_scrolling_hosted_guest_updates_through_slots_without_composing_the_host() -> TestResult {
    use super::frames::start_frame;
    use crate::scheduler::FrameKind;
    use lavashell_core::scroll::ScrollState;

    let hosted = crate::test_host::closed_hosted_views();
    let scroll = ScrollState::new(Axis::Vertical);
    let list = scroll.clone();
    let guest = hosted.create(move |ui| {
        ui.scroll(
            list.clone(),
            Modifier::new().size(GRAFT_SIZE.width, GRAFT_SIZE.height),
            |ui| {
                ui.spacer(
                    GRAFT_SIZE.width,
                    40.dp(),
                    Modifier::new().background(GUEST_COLOR),
                );
                ui.spacer(GRAFT_SIZE.width, 200.dp(), Modifier::new());
            },
        );
    })?;
    let host = Host::grafting(Some(guest));
    let mut views = start_hosting(hosted, vec![host.window("host")])?;
    let surface = window_surface()?;
    let before = views
        .actor
        .surfaces
        .records()
        .open_view(surface)
        .ok_or(TestError::Missing("the host view"))?
        .stats();
    let before_fills = grafted_fills(&views, surface, GUEST_COLOR);
    scroll.jump_to(25.dp());
    assert_eq!(wanted_state(&views, surface), Some(ViewState::Slots));
    start_frame(
        &mut views,
        FrameKind::Slots,
        FrameTime {
            sequence: 2,
            now: Duration::from_millis(16),
            presentation: Duration::from_millis(16),
            ..FrameTime::default()
        },
    )?;
    wait_until_built(&mut views, surface, 2)?;
    let after = views
        .actor
        .surfaces
        .records()
        .open_view(surface)
        .ok_or(TestError::Missing("the host view"))?
        .stats();
    assert_eq!(after.root_compositions, before.root_compositions);
    assert_eq!(after.layouts, before.layouts);
    assert_eq!(after.paints, before.paints);
    assert_eq!(scroll.offset(), 25.dp());
    let after_fills = grafted_fills(&views, surface, GUEST_COLOR);
    assert_eq!(
        after_fills,
        before_fills
            .into_iter()
            .map(|rect| rect.translated(Point::new(Dp::ZERO, -25.dp())))
            .collect::<Vec<_>>()
    );
    Ok(())
}
