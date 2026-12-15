// SPDX-License-Identifier: GPL-3.0-only
use super::input::{pointer_enters, primary_button};
use super::intake::{LoopViews, changing_view, hold_scene_intake};
use super::*;
use crate::frame_report::FrameReport;
use crate::renderer_actor::{Rendered, RendererInput};
use crate::scheduler::{FrameKind, FrameSequence, ViewState};
use crate::test_error::negative_cpu_time;
use crate::test_host::attachment;
use lavashell_actor::SteppedClock;
use lavashell_core::accessibility::Role as AccessibleRole;
use lavashell_core::animation::Tween;
use lavashell_core::frame::{FrameDemand, FrameTime, ThreadCpuClockError};
use lavashell_core::geometry::{Axis, Color, Insets, Point, Viewport};
use lavashell_core::reactive::State;
use lavashell_core::scene::TextStyle;
use lavashell_core::scroll::ScrollState;
use lavashell_core::style::{BorderStyle, INTERACTION_STYLE, InteractionStyle, TooltipStyle};
use lavashell_core::ui::{Modifier, TextFieldOptions};
use lavashell_core::units::{Dp, NonNegativeDp, SpExt};
use lavashell_core::view::{Cursor, InputEvent, View};
use lavashell_platform::{
    AccessibilityEvent, AccessibilityRequest, DeviceEvent, Drawn, FrameOutcome, InputRequest,
    PointerDevice, PressState, SurfaceContents, SurfaceEvent, TimingEvent,
};
use lavashell_renderer::{DrawFailure, DrawFailures};
use lavashell_test_platform_stand_ins::NoControl;
use std::cell::RefCell;

pub(super) fn configured(size: Size) -> Result<PlatformEvent, IdsExhausted> {
    Ok(PlatformEvent::Surface(
        window_surface()?,
        SurfaceEvent::Configured {
            width: Some(size.width),
            height: Some(size.height),
            token: None,
            window: None,
        },
    ))
}

pub(super) fn start_frame(views: &mut Views, kind: FrameKind, time: FrameTime) -> TestResult {
    let frame = SchedulerOutput::Frame {
        surface: window_surface()?,
        kind,
        time,
    };
    views.actor.handle(ViewInput::Scheduler(frame))?;
    views.actor.turn()?;
    Ok(())
}

fn shown(
    views: &Views,
    time: FrameTime,
    cpu_time: Result<Duration, ThreadCpuClockError>,
) -> Result<ViewInput, TestError> {
    rendered(
        views,
        time,
        cpu_time,
        Drawn::unmeasured(FrameOutcome::Shown),
    )
}

fn rendered(
    views: &Views,
    time: FrameTime,
    cpu_time: Result<Duration, ThreadCpuClockError>,
    drawn: Drawn,
) -> Result<ViewInput, TestError> {
    let surface = window_surface()?;
    let scaled_viewport = (views.actor.surfaces.records().open_scaled_viewport(surface))
        .ok_or(TestError::Missing("the scaled viewport of the window"))?;
    let rendered = Box::new(Rendered {
        surface,
        time,
        scaled_viewport,
        drawn,
        contents: SurfaceContents::Current,
        next_change: None,
        cpu_time,
        work_duration: Duration::ZERO,
    });
    Ok(ViewInput::Renderer(RendererOutput::Rendered(rendered)))
}

#[test]
fn a_frame_resized_while_it_is_drawn_is_viewed_at_the_size_it_was_composed_at() -> TestResult {
    let mut setup = runtime_setup(vec![window("window")]);
    let viewed = Rc::new(RefCell::new(Vec::new()));
    let seen = Rc::clone(&viewed);
    setup.observers.view = Some(Box::new(move |_, _, viewport: Viewport, _: &View| {
        seen.borrow_mut().push(viewport.size);
    }));
    let mut views = Views::start(setup, Capability::ALL, host([]))?;
    let composed = Size::new(100.dp(), 100.dp());
    views.play([configured(composed)?])?;
    let time = FrameTime::default();
    start_frame(&mut views, FrameKind::Compose, time)?;
    start_frame(&mut views, FrameKind::Render, time)?;
    views.play([configured(Size::new(200.dp(), 100.dp()))?])?;
    let rendered = shown(&views, time, Ok(Duration::ZERO))?;
    views.actor.handle(rendered)?;
    assert_eq!(viewed.take(), [composed]);
    Ok(())
}

#[test]
fn a_frame_report_carries_the_failure_of_the_render_cpu_clock_beside_the_view_cpu_time()
-> TestResult {
    let mut setup = runtime_setup(vec![window("window")]);
    let reported = Rc::new(RefCell::new(Vec::new()));
    let reports = Rc::clone(&reported);
    setup.observers.frame_report = Some(Box::new(move |report: FrameReport| {
        reports
            .borrow_mut()
            .extend(report.submission.map(|submission| {
                (
                    submission.view_cpu_time.map(|_measured| ()),
                    submission.render_cpu_time,
                )
            }));
    }));
    let mut views = Views::start(setup, Capability::ALL, host([]))?;
    views.play([configured(Size::new(100.dp(), 100.dp()))?])?;
    let time = FrameTime::default();
    start_frame(&mut views, FrameKind::Compose, time)?;
    start_frame(&mut views, FrameKind::Render, time)?;
    let clock_failure = negative_cpu_time()?;
    let rendered = shown(&views, time, Err(clock_failure))?;
    views.actor.handle(rendered)?;
    assert_eq!(reported.take(), [(Ok(()), Err(clock_failure))]);
    Ok(())
}

#[test]
fn a_frame_report_counts_each_kind_of_draw_the_renderer_left_out_of_the_frame() -> TestResult {
    let mut setup = runtime_setup(vec![window("window")]);
    let reported = Rc::new(RefCell::new(Vec::new()));
    let reports = Rc::clone(&reported);
    setup.observers.frame_report = Some(Box::new(move |report: FrameReport| {
        (reports.borrow_mut()).extend(report.submission.map(|submission| submission.draw_failures));
    }));
    let mut views = Views::start(setup, Capability::ALL, host([]))?;
    views.play([configured(Size::new(100.dp(), 100.dp()))?])?;
    let time = FrameTime::default();
    start_frame(&mut views, FrameKind::Compose, time)?;
    start_frame(&mut views, FrameKind::Render, time)?;
    let refused: DrawFailures = [
        DrawFailure::NumberRange,
        DrawFailure::NumberRange,
        DrawFailure::TextShaping,
    ]
    .into_iter()
    .collect();
    let drawn = Drawn {
        draw_failures: refused.clone(),
        ..Drawn::unmeasured(FrameOutcome::Shown)
    };
    views
        .actor
        .handle(rendered(&views, time, Ok(Duration::ZERO), drawn)?)?;
    assert_eq!(reported.take(), [refused]);
    Ok(())
}

#[test]
fn the_first_tick_on_a_clock_that_counts_from_long_before_the_run_passes_no_time() -> TestResult {
    let uptime = Duration::from_secs(36_000);
    let step = Duration::from_millis(16);
    let clock = SteppedClock::starting_at(uptime);
    let mut setup = runtime_setup(vec![window("window")]);
    let ticks = Rc::new(RefCell::new(Vec::new()));
    let recorded = Rc::clone(&ticks);
    setup.observers.tick = Some(Box::new(move |since_last_tick| {
        recorded.borrow_mut().push(since_last_tick);
    }));
    let mut views = Views::start_on(setup, Capability::ALL, host([]), Arc::new(clock.clone()))?;
    views.play([configured(Size::new(100.dp(), 100.dp()))?])?;
    start_frame(&mut views, FrameKind::Compose, FrameTime::default())?;
    clock.advance_to(uptime + step);
    start_frame(&mut views, FrameKind::Compose, FrameTime::default())?;
    assert_eq!(ticks.take(), [Duration::ZERO, step]);
    Ok(())
}

#[test]
fn an_animation_started_while_a_window_is_measured_runs_from_the_time_of_the_clock() -> TestResult {
    let uptime = Duration::from_secs(36_000);
    let fade_in = Duration::from_secs(1);
    let started = Rc::new(RefCell::new(None));
    let starting = Rc::clone(&started);
    let view = View::new(lavashell_test_fixtures::facts(), move |ui| {
        match ui.animate_presence("fade", 1.0_f64, 0.0, Tween::new(fade_in)) {
            Ok(animation) => *starting.borrow_mut() = Some(animation),
            Err(error) => ui.fail(error),
        }
    });
    let window = Window::new("window", "test.app");
    let setup = runtime_setup(vec![SurfaceSetup::Window(window, Box::new(view))]);
    let clock = Arc::new(SteppedClock::starting_at(uptime));
    let mut views = Views::start_on(setup, Capability::ALL, host([]), clock)?;
    views.play([configured(Size::new(100.dp(), 100.dp()))?])?;
    let halfway = uptime + fade_in / 2;
    let frame = FrameTime {
        now: halfway,
        presentation: halfway,
        ..FrameTime::default()
    };
    start_frame(&mut views, FrameKind::Compose, frame)?;
    let animation = (started.borrow().clone()).ok_or(TestError::Missing("the fade animation"))?;
    assert!(animation.is_running());
    assert!(animation.get() > 0.0 && animation.get() < 1.0);
    Ok(())
}

fn window_showing(number: &State<u32>) -> SurfaceSetup {
    let shown = number.clone();
    let view = View::new(lavashell_test_fixtures::facts(), move |_| shown.track());
    SurfaceSetup::Window(
        Window::new("window", "test.app").size(100.dp(), 100.dp()),
        Box::new(view),
    )
}

pub(super) fn composed(setup: RuntimeSetup) -> Result<Views, TestError> {
    let mut views = Views::start(setup, Capability::ALL, host([]))?;
    views.play([configured(Size::new(100.dp(), 100.dp()))?])?;
    start_frame(&mut views, FrameKind::Compose, FrameTime::default())?;
    Ok(views)
}

pub(super) fn wanted_view_state(views: &Views) -> Result<ViewState, TestError> {
    let Some(SchedulerInput::Wants { view, .. }) =
        views
            .actor
            .surfaces
            .wanted_frame(window_surface()?, false, views.actor.clock.now())
    else {
        return Err(TestError::Missing("the frame the window wants"));
    };
    Ok(view)
}

fn view_state_after_a_render(outcome: FrameOutcome) -> Result<ViewState, TestError> {
    let mut views = composed(runtime_setup(vec![window("window")]))?;
    let time = FrameTime::default();
    start_frame(&mut views, FrameKind::Render, time)?;
    let report = rendered(&views, time, Ok(Duration::ZERO), Drawn::unmeasured(outcome))?;
    views.actor.handle(report)?;
    wanted_view_state(&views)
}

#[test]
fn a_pending_frame_leaves_the_view_unchanged_for_the_scheduler_to_draw_again() -> TestResult {
    assert_eq!(
        view_state_after_a_render(FrameOutcome::Pending)?,
        ViewState::Unchanged
    );
    Ok(())
}

#[test]
fn a_frame_of_an_empty_surface_leaves_the_view_unchanged() -> TestResult {
    assert_eq!(
        view_state_after_a_render(FrameOutcome::EmptySurface)?,
        ViewState::Unchanged
    );
    Ok(())
}

#[test]
fn a_rejected_scene_frame_leaves_the_view_unchanged_and_reports_the_frame() -> TestResult {
    let reports = Rc::new(RefCell::new(Vec::new()));
    let recorded = Rc::clone(&reports);
    let mut setup = runtime_setup(vec![window("window")]);
    setup.observers.frame_report = Some(Box::new(move |report| recorded.borrow_mut().push(report)));
    let mut views = composed(setup)?;
    let time = frame_at(2, 16);
    start_frame(&mut views, FrameKind::Render, time)?;
    let refused: DrawFailures = [DrawFailure::NumberRange, DrawFailure::GradientWithoutStops]
        .into_iter()
        .collect();
    let drawn = Drawn {
        draw_failures: refused.clone(),
        ..Drawn::unmeasured(FrameOutcome::RejectedScene)
    };
    let report = rendered(&views, time, Ok(Duration::from_millis(1)), drawn)?;
    views.actor.handle(report)?;
    assert_eq!(wanted_view_state(&views)?, ViewState::Unchanged);
    let reported = reports.take();
    assert_eq!(reported.len(), 1);
    let submission = reported[0]
        .submission
        .as_ref()
        .ok_or(TestError::Missing("frame report submission"))?;
    assert_eq!(submission.draw_failures, refused);
    Ok(())
}

#[test]
fn a_stale_frame_marks_the_view_changed() -> TestResult {
    assert_eq!(
        view_state_after_a_render(FrameOutcome::Stale)?,
        ViewState::Changed
    );
    Ok(())
}

#[test]
fn a_message_whose_handler_sets_state_a_view_reads_marks_the_view_changed() -> TestResult {
    let number = State::new(0_u32);
    let mut setup = runtime_setup(vec![window_showing(&number)]);
    let sender = (setup.messages).add(move |message: u32| number.set(message));
    let mut views = composed(setup)?;
    assert_eq!(wanted_view_state(&views)?, ViewState::Unchanged);
    assert_eq!(sender.send(7), Ok(()));
    views.actor.handle(ViewInput::Messages)?;
    assert_eq!(wanted_view_state(&views)?, ViewState::Changed);
    Ok(())
}

#[test]
fn a_message_whose_handler_changes_nothing_a_view_reads_leaves_the_view_unchanged() -> TestResult {
    let number = State::new(0_u32);
    let mut setup = runtime_setup(vec![window_showing(&number)]);
    let sender = (setup.messages).add(|_: u32| {});
    let mut views = composed(setup)?;
    assert_eq!(sender.send(7), Ok(()));
    views.actor.handle(ViewInput::Messages)?;
    assert_eq!(wanted_view_state(&views)?, ViewState::Unchanged);
    Ok(())
}

#[test]
fn views_whose_app_only_takes_messages_are_redrawn_on_change() {
    let mut setup = runtime_setup(vec![window("window")]);
    let _sender_is_not_used_here = (setup.messages).add(|_: u32| {});
    let on_change = RedrawPolicy {
        display_timed: Redraw::OnChange,
        app_timed: Redraw::OnChange,
    };
    assert_eq!(choose_redraw(&setup, false), on_change);
}

#[test]
fn a_frame_observer_redraws_continuously_only_the_surfaces_whose_frames_the_display_times() {
    let mut setup = runtime_setup(vec![window("window")]);
    setup.observers.frame = Some(Box::new(|_| {}));
    let redraw = RedrawPolicy {
        display_timed: Redraw::Continuous,
        app_timed: Redraw::OnChange,
    };
    assert_eq!(choose_redraw(&setup, false), redraw);
}

#[test]
fn a_shown_scene_redraws_every_surface_continuously() {
    let setup = runtime_setup(vec![window("window")]);
    let redraw = RedrawPolicy {
        display_timed: Redraw::Continuous,
        app_timed: Redraw::Continuous,
    };
    assert_eq!(choose_redraw(&setup, true), redraw);
}

fn idle_demanded(views: &mut Views) -> Result<Vec<PlatformRequest>, TestError> {
    let demand = SchedulerOutput::FrameDemand {
        surface: window_surface()?,
        demand: FrameDemand::Idle,
    };
    views.actor.handle(ViewInput::Scheduler(demand))?;
    Ok(views.requests.take_arrived()?)
}

#[test]
fn the_runtime_requests_a_frame_demand_for_a_surface_from_the_platform() -> TestResult {
    let mut views = views_of(vec![window("window")], Capability::ALL)?;
    let _opening_requests = views.requests.take_arrived()?;
    let surface = window_surface()?;
    assert!(matches!(
        idle_demanded(&mut views)?.as_slice(),
        [PlatformRequest::FrameDemand(demanded, FrameDemand::Idle)] if *demanded == surface
    ));
    Ok(())
}

fn drive_scheduled_frame(views: &mut Views) -> Result<Vec<FrameKind>, TestError> {
    let surface = window_surface()?;
    let mut kinds = Vec::new();
    loop {
        let Arrival::Received(Received::Items(items)) =
            views.inputs.take_until(None).map_err(ViewError::from)?
        else {
            return Err(TestError::Missing("a scheduled frame for the window"));
        };
        let mut rendered = false;
        for item in items {
            match &item {
                ViewInput::Scheduler(SchedulerOutput::Frame {
                    surface: scheduled,
                    kind,
                    ..
                }) if *scheduled == surface => {
                    kinds.push(*kind);
                }
                ViewInput::Renderer(RendererOutput::Rendered(done)) if done.surface == surface => {
                    rendered = true;
                }
                _ => {}
            }
            views.actor.handle(item)?;
        }
        views.actor.turn()?;
        if rendered {
            return Ok(kinds);
        }
    }
}

fn slot_tooltip_style() -> InteractionStyle {
    let tooltip = TooltipStyle {
        text: TextStyle::new("sans-serif", 10.sp(), Color::WHITE),
        background: Color::TRANSPARENT,
        border: BorderStyle {
            brush: Color::WHITE.into(),
            width: NonNegativeDp::ZERO,
            radius: 4.dp(),
        },
        padding: Insets::all(4.dp()),
        gap: 6.dp(),
    };
    InteractionStyle {
        tooltip: Some(tooltip),
        ..InteractionStyle::default()
    }
}

#[test]
fn the_scheduler_drives_slot_frames_for_scroll_input_without_composing() -> TestResult {
    let scroll = ScrollState::new(Axis::Vertical);
    let list = scroll.clone();
    let view = View::new(lavashell_test_fixtures::facts(), move |ui| {
        ui.scroll(
            list.clone(),
            Modifier::new().size(100.dp(), 100.dp()),
            |ui| {
                ui.spacer(100.dp(), 200.dp(), Modifier::new());
            },
        );
    });
    let setup = runtime_setup(vec![SurfaceSetup::Window(
        Window::new("window", "test.app").size(100.dp(), 100.dp()),
        Box::new(view),
    )]);
    let clock = SteppedClock::starting_at(Duration::ZERO);
    let mut views = Views::start_on(setup, Capability::ALL, host([]), Arc::new(clock.clone()))?;
    let surface = window_surface()?;
    let renderer = views
        .actor
        .actors
        .renderer()
        .ok_or(TestError::Missing("the test renderer"))?;
    renderer.send(RendererInput::Surface(attachment(surface, NoControl)))?;
    views.play([configured(Size::new(100.dp(), 100.dp()))?])?;
    let initial_kinds = drive_scheduled_frame(&mut views)?;
    assert_eq!(initial_kinds, [FrameKind::Compose, FrameKind::Render]);
    assert_eq!(wanted_view_state(&views)?, ViewState::Unchanged);

    let before = views
        .actor
        .surfaces
        .records()
        .open_view(surface)
        .ok_or(TestError::Missing("the window view"))?
        .stats();
    clock.advance_to(Duration::from_millis(16));
    views
        .actor
        .schedule(SchedulerInput::Timing(TimingEvent::DisplayReady(surface)));
    views
        .actor
        .surfaces
        .records_mut()
        .open_view_mut(surface)
        .ok_or(TestError::Missing("the window view"))?
        .input(InputEvent::Scroll {
            at: Point::new(50.dp(), 50.dp()),
            delta: Point::new(0.dp(), 30.dp()),
        });
    assert_eq!(wanted_view_state(&views)?, ViewState::Slots);
    views.actor.turn()?;
    let slot_kinds = drive_scheduled_frame(&mut views)?;
    assert_eq!(slot_kinds, [FrameKind::Slots, FrameKind::Render]);
    assert_eq!(wanted_view_state(&views)?, ViewState::Unchanged);
    let after = views
        .actor
        .surfaces
        .records()
        .open_view(surface)
        .ok_or(TestError::Missing("the window view"))?
        .stats();
    assert_eq!(after.root_compositions, before.root_compositions);
    assert_eq!(after.layouts, before.layouts);
    assert_eq!(after.paints, before.paints);
    assert_eq!(after.accessibility_builds, before.accessibility_builds);
    assert_eq!(scroll.offset(), 30.dp());
    Ok(())
}

fn frame_at(sequence: u64, ms: u64) -> FrameTime {
    let at = Duration::from_millis(ms);
    FrameTime {
        sequence,
        now: at,
        presentation: at,
        ..FrameTime::default()
    }
}

fn window_view(views: &Views) -> Result<&View, TestError> {
    views
        .actor
        .surfaces
        .records()
        .open_view(window_surface()?)
        .ok_or(TestError::Missing("the window view"))
}

fn send_window_input(views: &mut Views, event: InputEvent) -> TestResult {
    views
        .actor
        .surfaces
        .records_mut()
        .open_view_mut(window_surface()?)
        .ok_or(TestError::Missing("the window view"))?
        .input(event);
    Ok(())
}

fn interactive_scroll_window(scroll: &ScrollState) -> SurfaceSetup {
    let list = scroll.clone();
    let view = View::new(lavashell_test_fixtures::facts(), move |ui| {
        ui.scroll(
            list.clone(),
            Modifier::new().size(100.dp(), 100.dp()),
            |ui| {
                ui.spacer(
                    100.dp(),
                    40.dp(),
                    Modifier::new()
                        .cursor(Cursor::Pointer)
                        .semantics_with(|semantics| {
                            semantics.role = Some(AccessibleRole::ListItem);
                            semantics.name = Some("first".to_owned());
                        }),
                );
                ui.spacer(100.dp(), 40.dp(), Modifier::new().cursor(Cursor::Text));
                ui.text_input(
                    "abc",
                    TextFieldOptions::default(),
                    Modifier::new().size(100.dp(), 40.dp()),
                    |_| {},
                );
                ui.spacer(100.dp(), 120.dp(), Modifier::new());
            },
        );
    });
    SurfaceSetup::Window(
        Window::new("window", "test.app").size(100.dp(), 100.dp()),
        Box::new(view),
    )
}

#[test]
fn a_slot_frame_updates_cursor_text_session_and_active_accessibility() -> TestResult {
    let scroll = ScrollState::new(Axis::Vertical);
    let mut views = composed(runtime_setup(vec![interactive_scroll_window(&scroll)]))?;
    let surface = window_surface()?;
    let _initial = views.step([
        PlatformEvent::Accessibility(AccessibilityEvent::Activate(surface)),
        pointer_enters(surface),
        primary_button(PressState::Pressed, Point::new(50.dp(), 85.dp())),
        primary_button(PressState::Released, Point::new(50.dp(), 85.dp())),
        PlatformEvent::Device(DeviceEvent::PointerMotion {
            pointer: PointerDevice(1),
            at: Point::new(50.dp(), 20.dp()),
        }),
    ])?;
    start_frame(&mut views, FrameKind::Compose, frame_at(2, 10))?;
    let _after_compose = views.requests.take_arrived()?;

    let before_stats = window_view(&views)?.stats();
    let before_caret = window_view(&views)?
        .text_session()
        .and_then(|session| session.caret_rect)
        .ok_or(TestError::Missing("the initial caret rect"))?;

    send_window_input(
        &mut views,
        InputEvent::Scroll {
            at: Point::new(50.dp(), 20.dp()),
            delta: Point::new(Dp::ZERO, 40.dp()),
        },
    )?;
    start_frame(&mut views, FrameKind::Slots, frame_at(3, 26))?;
    let requests = views.requests.take_arrived()?;

    assert!(requests.iter().any(|request| matches!(
        request,
        PlatformRequest::Input(InputRequest::SetCursor(PointerDevice(1), Cursor::Text))
    )));
    let published_caret = requests
        .iter()
        .find_map(|request| match request {
            PlatformRequest::TextInput(text) => text.session.as_ref()?.caret_rect,
            _ => None,
        })
        .ok_or(TestError::Missing("the updated caret rect"))?;
    assert_eq!(published_caret.y, before_caret.y - 40.dp());
    let first_bounds = requests
        .iter()
        .find_map(|request| match request {
            PlatformRequest::Accessibility(AccessibilityRequest::Publish { tree, .. }) => tree
                .nodes
                .iter()
                .find_map(|(_, node)| (node.label() == Some("first")).then_some(node.bounds())),
            _ => None,
        })
        .flatten()
        .ok_or(TestError::Missing("the published bounds of first"))?;
    assert!((first_bounds.y0 - (-40.0)).abs() < 1e-6);

    let after_stats = window_view(&views)?.stats();
    assert_eq!(
        after_stats.root_compositions,
        before_stats.root_compositions
    );
    assert_eq!(after_stats.layouts, before_stats.layouts);
    assert_eq!(after_stats.paints, before_stats.paints);
    Ok(())
}

#[test]
fn a_slot_frame_falls_back_to_compose_and_marks_stale_as_changed() -> TestResult {
    let scroll = ScrollState::new(Axis::Vertical);
    let list = scroll.clone();
    let view = View::new(lavashell_test_fixtures::facts(), move |ui| {
        let list = list.clone();
        ui.provide(&INTERACTION_STYLE, slot_tooltip_style(), move |ui| {
            ui.scroll(
                list.clone(),
                Modifier::new().size(100.dp(), 100.dp()),
                |ui| {
                    ui.spacer(100.dp(), 40.dp(), Modifier::new().tooltip("Tip"));
                    ui.spacer(100.dp(), 160.dp(), Modifier::new());
                },
            );
        });
    });
    let setup = runtime_setup(vec![SurfaceSetup::Window(
        Window::new("window", "test.app").size(100.dp(), 100.dp()),
        Box::new(view),
    )]);
    let mut views = composed(setup)?;
    send_window_input(&mut views, InputEvent::Move(Point::new(50.dp(), 20.dp())))?;
    start_frame(&mut views, FrameKind::Compose, frame_at(2, 10))?;
    let paints_before = window_view(&views)?.stats().paints;
    send_window_input(
        &mut views,
        InputEvent::Scroll {
            at: Point::new(50.dp(), 20.dp()),
            delta: Point::new(Dp::ZERO, 10.dp()),
        },
    )?;
    start_frame(&mut views, FrameKind::Slots, frame_at(3, 20))?;
    assert_eq!(window_view(&views)?.stats().paints, paints_before + 1);

    send_window_input(&mut views, InputEvent::Leave)?;
    start_frame(&mut views, FrameKind::Compose, frame_at(4, 30))?;
    send_window_input(
        &mut views,
        InputEvent::Scroll {
            at: Point::new(50.dp(), 50.dp()),
            delta: Point::new(Dp::ZERO, 20.dp()),
        },
    )?;
    let stale_time = frame_at(5, 40);
    start_frame(&mut views, FrameKind::Slots, stale_time)?;
    start_frame(&mut views, FrameKind::Render, stale_time)?;
    let report = rendered(
        &views,
        stale_time,
        Ok(Duration::ZERO),
        Drawn::unmeasured(FrameOutcome::Stale),
    )?;
    views.actor.handle(report)?;
    assert_eq!(wanted_view_state(&views)?, ViewState::Changed);
    Ok(())
}

#[test]
fn queued_surface_actions_run_on_a_slots_frame_without_delay() -> TestResult {
    let scroll = ScrollState::new(Axis::Vertical);
    let list = scroll.clone();
    let view = View::new(lavashell_test_fixtures::facts(), move |ui| {
        ui.scroll(
            list.clone(),
            Modifier::new().size(100.dp(), 100.dp()),
            |ui| {
                ui.spacer(100.dp(), 200.dp(), Modifier::new());
            },
        );
    });
    let setup = runtime_setup(vec![SurfaceSetup::Window(
        Window::new("window", "test.app").size(100.dp(), 100.dp()),
        Box::new(view),
    )]);
    let mut views = composed(setup)?;
    let surface = window_surface()?;
    let ran = Rc::new(Cell::new(false));
    let flag = Rc::clone(&ran);
    views
        .actor
        .action_queue
        .view_actions()
        .dispatch(surface, move |_| {
            flag.set(true);
        });
    start_frame(&mut views, FrameKind::Slots, frame_at(2, 16))?;
    assert!(ran.get());
    Ok(())
}

#[test]
fn the_runtime_does_not_request_a_frame_demand_for_a_surface_it_closes() -> TestResult {
    let mut views = views_of(vec![window("window")], Capability::ALL)?;
    let _opening_and_closing_requests = views.step([closed(window_surface()?)])?;
    assert!(idle_demanded(&mut views)?.is_empty());
    Ok(())
}

#[test]
fn a_running_animation_paints_once_per_frame_while_state_mutating_actions_reframe_immediately()
-> TestResult {
    let label = State::new(0_u32);
    let shown = label.clone();
    let observed = Rc::new(RefCell::new(Vec::new()));
    let seen = Rc::clone(&observed);
    let view = View::new(lavashell_test_fixtures::facts(), move |ui| {
        let value = shown.get();
        let current = match ui.animate_presence(
            "progress",
            1.0_f64,
            0.0,
            Tween::new(Duration::from_millis(500)),
        ) {
            Ok(animation) => animation.get(),
            Err(error) => {
                ui.fail(error);
                0.0
            }
        };
        seen.borrow_mut().push(value);
        ui.spacer(
            Dp::new(10.0 + current * 40.0),
            Dp::new(20.0),
            Modifier::new(),
        );
    });
    let setup = runtime_setup(vec![SurfaceSetup::Window(
        Window::new("window", "test.app").size(100.dp(), 100.dp()),
        Box::new(view),
    )]);
    let mut views = composed(setup)?;
    assert_eq!(wanted_view_state(&views)?, ViewState::Changed);

    let paints_before = window_view(&views)?.stats().paints;
    start_frame(&mut views, FrameKind::Compose, frame_at(2, 16))?;
    assert_eq!(window_view(&views)?.stats().paints, paints_before + 1);
    assert_eq!(wanted_view_state(&views)?, ViewState::Changed);

    let paints_mid = window_view(&views)?.stats().paints;
    start_frame(&mut views, FrameKind::Compose, frame_at(3, 32))?;
    assert_eq!(window_view(&views)?.stats().paints, paints_mid + 1);

    let surface = window_surface()?;
    let update = label.clone();
    views
        .actor
        .action_queue
        .view_actions()
        .dispatch(surface, move |_| {
            update.set(42);
        });
    let paints_before_action = window_view(&views)?.stats().paints;
    start_frame(&mut views, FrameKind::Compose, frame_at(4, 48))?;
    assert_eq!(
        window_view(&views)?.stats().paints,
        paints_before_action + 2
    );
    assert_eq!(observed.borrow().last().copied(), Some(42));
    Ok(())
}

#[test]
fn a_scrolling_action_triggers_an_immediate_reframe() -> TestResult {
    let scroll = ScrollState::new(Axis::Vertical);
    let list = scroll.clone();
    let view = View::new(lavashell_test_fixtures::facts(), move |ui| {
        ui.scroll(
            list.clone(),
            Modifier::new().size(100.dp(), 100.dp()),
            |ui| {
                ui.spacer(100.dp(), 400.dp(), Modifier::new());
                ui.spacer(100.dp(), 200.dp(), Modifier::new());
            },
        );
    });
    let setup = runtime_setup(vec![SurfaceSetup::Window(
        Window::new("window", "test.app").size(100.dp(), 100.dp()),
        Box::new(view),
    )]);
    let mut views = composed(setup)?;
    assert_eq!(wanted_view_state(&views)?, ViewState::Unchanged);

    let surface = window_surface()?;
    let target = scroll.clone();
    views
        .actor
        .action_queue
        .view_actions()
        .dispatch(surface, move |_| {
            target.jump_to(400.dp());
        });
    let paints_before = window_view(&views)?.stats().paints;
    start_frame(&mut views, FrameKind::Compose, frame_at(2, 16))?;
    assert_eq!(scroll.offset(), 400.dp());
    assert_eq!(window_view(&views)?.stats().paints, paints_before + 2);
    assert_eq!(wanted_view_state(&views)?, ViewState::Unchanged);
    Ok(())
}

fn start_built_window(number: &State<u32>) -> Result<(LoopViews, SurfaceId), TestError> {
    let mut views = LoopViews::start(runtime_setup(vec![window_showing(number)]))?;
    let surface = window_surface()?;
    let created = views.requests.take_arrived()?;
    assert!(created.iter().any(|request| matches!(
        request,
        PlatformRequest::Surface(SurfaceRequest::Create {
            surface: created_surface,
            ..
        }) if *created_surface == surface
    )));
    let renderer = views
        .actor
        .actors
        .renderer()
        .ok_or(TestError::Missing("the test renderer"))?;
    renderer.send(RendererInput::Surface(attachment(surface, NoControl)))?;
    views
        .actor
        .handle(ViewInput::Platform(configured(Size::new(
            100.dp(),
            100.dp(),
        ))?))?;
    views.actor.turn()?;
    views.event_loop.run_until_idle();
    let initial = views.inputs.take_arrived()?;
    views.actor.handle_batch(initial)?;

    views.frame(surface, FrameKind::Compose, 1)?;
    views.event_loop.run_until_idle();
    let built = views.inputs.take_arrived()?;
    views.actor.handle_batch(built)?;
    views.event_loop.run_until_idle();
    let settled = views.inputs.take_arrived()?;
    views.actor.handle_batch(settled)?;
    Ok((views, surface))
}

fn has_rendered(arrived: &[ViewInput], surface: SurfaceId, sequence: u64) -> bool {
    arrived.iter().any(|input| {
        matches!(
            input,
            ViewInput::Renderer(RendererOutput::Rendered(done))
                if done.surface == surface && done.time.sequence == sequence
        )
    })
}

fn has_built(arrived: &[ViewInput], surface: SurfaceId, sequence: u64) -> bool {
    arrived.iter().any(|input| {
        matches!(
            input,
            ViewInput::Builder(BuilderReport::Built {
                surface: built_surface,
                sequence: Some(built_sequence),
                ..
            }) if *built_surface == surface && *built_sequence == FrameSequence(sequence)
        )
    })
}

#[test]
fn a_render_and_pipelined_compose_in_the_same_batch_both_run() -> TestResult {
    let number = State::new(0_u32);
    let (mut views, surface) = start_built_window(&number)?;
    let compositions_before = views.root_compositions(surface)?;

    number.set(1);
    views.actor.handle_batch(vec![
        ViewInput::Scheduler(SchedulerOutput::Frame {
            surface,
            kind: FrameKind::Render,
            time: frame_at(1, 0),
        }),
        ViewInput::Scheduler(SchedulerOutput::Frame {
            surface,
            kind: FrameKind::Compose,
            time: frame_at(2, 16),
        }),
    ])?;
    views.actor.turn()?;
    views.event_loop.run_until_idle();
    let arrived = views.inputs.take_arrived()?;

    assert!(has_rendered(&arrived, surface, 1));
    assert!(has_built(&arrived, surface, 2));
    assert_eq!(views.root_compositions(surface)?, compositions_before + 1);
    Ok(())
}

#[test]
fn a_later_compose_in_the_same_batch_supersedes_an_earlier_compose_without_dropping_render()
-> TestResult {
    let number = State::new(0_u32);
    let (mut views, surface) = start_built_window(&number)?;
    let compositions_before = views.root_compositions(surface)?;

    number.set(1);
    views.actor.handle_batch(vec![
        ViewInput::Scheduler(SchedulerOutput::Frame {
            surface,
            kind: FrameKind::Compose,
            time: frame_at(2, 16),
        }),
        ViewInput::Scheduler(SchedulerOutput::Frame {
            surface,
            kind: FrameKind::Render,
            time: frame_at(1, 0),
        }),
        ViewInput::Scheduler(SchedulerOutput::Frame {
            surface,
            kind: FrameKind::Compose,
            time: frame_at(3, 32),
        }),
    ])?;
    views.actor.turn()?;
    views.event_loop.run_until_idle();
    let arrived = views.inputs.take_arrived()?;

    assert!(has_rendered(&arrived, surface, 1));
    assert!(!has_built(&arrived, surface, 2));
    assert!(has_built(&arrived, surface, 3));
    assert_eq!(views.root_compositions(surface)?, compositions_before + 1);
    Ok(())
}

#[test]
fn a_render_while_scene_intake_is_held_runs_without_clobbering_a_deferred_compose() -> TestResult {
    let counter = State::new(0);
    let setup = runtime_setup(vec![SurfaceSetup::Window(
        Window::new("window", "test.app"),
        Box::new(changing_view(&counter)),
    )]);
    let mut views = LoopViews::start(setup)?;
    let surface = window_surface()?;
    let renderer = views
        .actor
        .actors
        .renderer()
        .ok_or(TestError::Missing("the test renderer"))?;
    renderer.send(RendererInput::Surface(attachment(surface, NoControl)))?;
    hold_scene_intake(&mut views, surface, &counter)?;
    let before = views.root_compositions(surface)?;

    counter.update(|value| *value += 1);
    views.frame(surface, FrameKind::Compose, 100)?;
    assert_eq!(views.root_compositions(surface)?, before);

    views.frame(surface, FrameKind::Render, 1)?;
    assert_eq!(views.root_compositions(surface)?, before);

    views.event_loop.run_until_idle();
    let arrived = views.inputs.take_arrived()?;
    assert!(has_rendered(&arrived, surface, 1));
    assert!(
        arrived
            .iter()
            .any(|input| matches!(input, ViewInput::SceneIntakeOpened))
    );
    views.actor.handle_batch(arrived)?;
    assert!(!views.actor.actors.scene.intake_held());
    views.actor.turn()?;
    assert_eq!(views.root_compositions(surface)?, before + 1);

    views.event_loop.run_until_idle();
    let resumed = views.inputs.take_arrived()?;
    assert!(has_built(&resumed, surface, 100));
    Ok(())
}
