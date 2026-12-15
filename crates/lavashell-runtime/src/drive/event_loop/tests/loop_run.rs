// SPDX-License-Identifier: GPL-3.0-only
use super::loop_stand_in::{Command, LoopScenario, LoopStandIn};
use crate::app::App;
use crate::drive::event_loop::drive;
use crate::run::{RunError, RuntimeSetup, run_on_event_loop};
use crate::test_event_loop::{SteppedEventLoop, WakeOrder};
use crate::test_log::{TestLogError, install_recorder};
use crate::test_renderer::TestBackend;
use lavashell_actor::{
    Closed, DrainReceiver, Sender, SteppedClock, TimedEventLoop, drain_queue, mailbox,
};
use lavashell_core::frame::FrameTime;
use lavashell_platform::{Capability, HostFacts, PlatformRequest};
use lavashell_renderer::SystemFonts;
use lavashell_store::Store;
use std::cell::{Cell, RefCell};
use std::collections::BTreeSet;
use std::rc::Rc;
use std::thread::ThreadId;
use std::time::Duration;

pub(super) type Outcome = Result<(), RunError<LoopStandIn>>;

pub(super) struct LoopPlatform {
    pub(super) backend: TestBackend,
    pub(super) offered: BTreeSet<Capability>,
    pub(super) order: WakeOrder,
    pub(super) host: HostFacts,
}

impl Default for LoopPlatform {
    fn default() -> Self {
        Self {
            backend: TestBackend::default(),
            offered: Capability::ALL.into_iter().collect(),
            order: WakeOrder::FirstWokenFirst,
            host: HostFacts {
                outputs: Vec::new(),
                reports_presentation: false,
            },
        }
    }
}

pub(super) struct LoopRun {
    pub(super) event_loop: Rc<SteppedEventLoop>,
    commands: Sender<Command>,
    requests: DrainReceiver<PlatformRequest>,
    prepared: DrainReceiver<(ThreadId, FrameTime)>,
    recorded_prepared: RefCell<Vec<(ThreadId, FrameTime)>>,
    outcome: Rc<Cell<Option<Outcome>>>,
    turns_at_end: Rc<Cell<Option<usize>>>,
}

type Ended = Box<dyn FnOnce(Outcome)>;

impl LoopRun {
    pub(super) fn start(setup: RuntimeSetup, uptime: Duration) -> Self {
        Self::start_on(setup, uptime, LoopPlatform::default())
    }

    pub(super) fn start_on(setup: RuntimeSetup, uptime: Duration, platform: LoopPlatform) -> Self {
        Self::start_with(uptime, platform, |scenario, event_loop, ended| {
            drive::<LoopStandIn>(setup, SystemFonts::default(), scenario, event_loop, ended);
        })
    }

    pub(super) fn start_app(app: App, uptime: Duration) -> Result<Self, TestLogError> {
        install_recorder()?;
        Ok(Self::start_with(
            uptime,
            LoopPlatform::default(),
            |scenario, event_loop, ended| {
                let platform_setup = move |registered: Store| {
                    drop(registered);
                    scenario
                };
                run_on_event_loop::<LoopStandIn>(
                    app,
                    Store::default(),
                    platform_setup,
                    event_loop,
                    ended,
                );
            },
        ))
    }

    fn start_with(
        uptime: Duration,
        platform: LoopPlatform,
        start: impl FnOnce(LoopScenario, &Rc<dyn TimedEventLoop>, Ended),
    ) -> Self {
        let clock = SteppedClock::starting_at(uptime);
        let event_loop = Rc::new(SteppedEventLoop::new(clock.clone(), platform.order));
        let (commands, received) = mailbox();
        let (requests_sender, requests) = drain_queue();
        let (prepared_sender, prepared) = drain_queue();
        let scenario = LoopScenario {
            backend: platform.backend,
            offered: platform.offered,
            clock,
            host: platform.host,
            commands: received,
            requests: requests_sender,
            prepared: prepared_sender,
        };
        let outcome = Rc::new(Cell::new(None));
        let turns_at_end = Rc::new(Cell::new(None));
        let (ended, counted) = (Rc::clone(&outcome), Rc::clone(&turns_at_end));
        let counting = Rc::downgrade(&event_loop);
        let timed: Rc<dyn TimedEventLoop> = event_loop.clone();
        start(
            scenario,
            &timed,
            Box::new(move |outcome| {
                counted.set(counting.upgrade().map(|event_loop| event_loop.turns_left()));
                ended.set(Some(outcome));
            }),
        );
        Self {
            event_loop,
            commands,
            requests,
            prepared,
            recorded_prepared: RefCell::default(),
            outcome,
            turns_at_end,
        }
    }

    pub(super) fn turns_at_end(&self) -> Option<usize> {
        self.turns_at_end.get()
    }

    pub(super) fn play(&self, commands: impl IntoIterator<Item = Command>) -> Result<(), Closed> {
        for command in commands {
            self.commands.deliver(command)?;
        }
        self.event_loop.run_until_idle();
        Ok(())
    }

    pub(super) fn take_requests(&self) -> Vec<PlatformRequest> {
        let mut arrived = Vec::new();
        self.requests.drain(&mut arrived);
        arrived
    }

    pub(super) fn prepared(&self) -> Vec<(ThreadId, FrameTime)> {
        let mut recorded = self.recorded_prepared.borrow_mut();
        self.prepared.drain(&mut recorded);
        recorded.clone()
    }

    pub(super) fn take_outcome(&self) -> Option<Outcome> {
        self.outcome.take()
    }
}
