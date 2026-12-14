// SPDX-License-Identifier: GPL-3.0-only
use super::*;
use crate::scheduler::{FrameKind, Redraw, ViewState};
use crate::test_error::{TestError, TestResult};
use crate::test_event_loop::{SteppedEventLoop, WakeOrder};
use lavashell_actor::{EventLoop, SteppedClock, SystemClock, mailbox};
use lavashell_core::frame::FrameTime;
use lavashell_ids::IdsExhausted;
use lavashell_platform::TimingEvent;
use lavashell_test_fixtures::issued_surface_id;
use std::rc::Rc;
use std::sync::mpsc;
use std::time::Duration;

fn window() -> Result<SurfaceId, IdsExhausted> {
    issued_surface_id(1)
}

const ON_CHANGE: RedrawPolicy = RedrawPolicy {
    display_timed: Redraw::OnChange,
    app_timed: Redraw::OnChange,
};

fn wants(view: ViewState, deadline: Option<Duration>) -> Result<SchedulerInput, IdsExhausted> {
    Ok(SchedulerInput::Wants {
        surface: window()?,
        view,
        deadline,
    })
}

fn display_ready() -> Result<SchedulerInput, IdsExhausted> {
    Ok(SchedulerInput::Timing(TimingEvent::DisplayReady(window()?)))
}

fn published(next_change: Option<Duration>) -> Result<SchedulerInput, IdsExhausted> {
    Ok(SchedulerInput::Published {
        surface: window()?,
        next_change,
    })
}

#[test]
fn pacing_inputs_merge_and_a_view_report_follows_the_inputs_sent_before_it() -> TestResult {
    let window = window()?;
    let (sender, inbox) = mailbox();
    let pushed = [
        published(Some(Duration::from_secs(1)))?,
        display_ready()?,
        published(None)?,
        wants(ViewState::Unchanged, None)?,
        display_ready()?,
        wants(ViewState::Changed, None)?,
    ];
    for input in pushed {
        sender.deliver(SchedulerItem::Input(input))?;
    }
    let taken = inbox.take()?;
    assert!(matches!(
        taken.as_slice(),
        [
            SchedulerItem::Input(SchedulerInput::Timing(TimingEvent::DisplayReady(first_ready))),
            SchedulerItem::Input(SchedulerInput::Published {
                next_change: None,
                ..
            }),
            SchedulerItem::Input(SchedulerInput::Wants {
                view: ViewState::Unchanged,
                ..
            }),
            SchedulerItem::Input(SchedulerInput::Timing(TimingEvent::DisplayReady(second_ready))),
            SchedulerItem::Input(SchedulerInput::Wants {
                view: ViewState::Changed,
                ..
            }),
        ] if *first_ready == window && *second_ready == window
    ));
    Ok(())
}

#[test]
fn the_observer_receives_the_started_frame_and_the_wake_time() -> Result<(), TestError> {
    let window = window()?;
    let (seen, outputs) = mpsc::channel();
    let observer: SchedulerObserver =
        Box::new(move |output| seen.send(output).map_err(|_unsent| Closed));
    let clock = Arc::new(SystemClock::start());
    let mut thread = SchedulerRun::start(&ActorHome::Threads, ON_CHANGE, clock, observer)?;
    thread.send(SchedulerInput::Opened(window))?;
    thread.send(wants(ViewState::Changed, Some(Duration::MAX))?)?;
    assert!(matches!(
        outputs.recv()?,
        SchedulerOutput::Frame {
            surface,
            kind: FrameKind::Compose,
            ..
        } if surface == window
    ));
    assert!(matches!(
        outputs.recv()?,
        SchedulerOutput::WakeAt(wake) if wake == Some(Duration::MAX)
    ));
    assert!(matches!(thread.stop_and_wait(), JoinAttempt::Ended(Ok(()))));
    Ok(())
}

#[test]
fn a_stop_follows_the_outputs_of_the_inputs_sent_before() -> Result<(), TestError> {
    let window = window()?;
    let (seen, outputs) = mpsc::channel();
    let observer: SchedulerObserver =
        Box::new(move |output| seen.send(output).map_err(|_unsent| Closed));
    let clock = Arc::new(SystemClock::start());
    let mut thread = SchedulerRun::start(&ActorHome::Threads, ON_CHANGE, clock, observer)?;
    thread.send(SchedulerInput::Opened(window))?;
    let discarded = TimingEvent::Discarded {
        surface: window,
        frame: FrameTime::default(),
    };
    thread.send(SchedulerInput::Timing(discarded))?;
    assert!(matches!(thread.stop_and_wait(), JoinAttempt::Ended(Ok(()))));
    assert!(matches!(outputs.recv()?, SchedulerOutput::Report(_)));
    Ok(())
}

#[test]
fn a_scheduler_dropped_on_the_event_loop_handles_the_inputs_sent_before_and_leaves_the_loop()
-> Result<(), TestError> {
    let window = window()?;
    let (seen, outputs) = mpsc::channel();
    let observer: SchedulerObserver =
        Box::new(move |output| seen.send(output).map_err(|_unsent| Closed));
    let clock = SteppedClock::starting_at(Duration::ZERO);
    let event_loop = Rc::new(SteppedEventLoop::new(
        clock.clone(),
        WakeOrder::FirstWokenFirst,
    ));
    let home = ActorHome::EventLoop(Rc::clone(&event_loop) as Rc<dyn EventLoop>);
    let scheduler = SchedulerRun::start(&home, ON_CHANGE, Arc::new(clock), observer)?;
    scheduler.send(SchedulerInput::Opened(window))?;
    let discarded = TimingEvent::Discarded {
        surface: window,
        frame: FrameTime::default(),
    };
    scheduler.send(SchedulerInput::Timing(discarded))?;
    drop(scheduler);
    assert_ne!(event_loop.turns_left(), 0);
    event_loop.run_until_idle();
    assert_eq!(event_loop.turns_left(), 0);
    assert!(matches!(
        outputs.try_iter().collect::<Vec<_>>().as_slice(),
        [SchedulerOutput::Report(_)]
    ));
    Ok(())
}
