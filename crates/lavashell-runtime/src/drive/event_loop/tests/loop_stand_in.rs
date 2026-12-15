// SPDX-License-Identifier: GPL-3.0-only
use crate::test_host::attachment;
use crate::test_renderer::TestBackend;
use lavashell_actor::{
    Closed, DrainSender, EventLoop, Flow, Merge, MergeEffect, Receiver, SteppedClock,
    TimedEventLoop,
};
use lavashell_core::frame::FrameTime;
use lavashell_core::surface::SurfaceId;
use lavashell_error_chain::next_step::{NamesNextStep, NextStep};
use lavashell_platform::{
    Capability, Connection, EventLoopPlatform, HostFacts, Platform, PlatformEvent, PlatformLinks,
    PlatformRequest, PresentFrame, ServedOnEventLoop, SurfaceControl, TimingEvent,
};
use std::collections::BTreeSet;
use std::convert::Infallible;
use std::mem;
use std::rc::Rc;
use std::sync::Arc;
use std::thread::{self, ThreadId};

pub(super) enum Command {
    Event(PlatformEvent),
    Timing(TimingEvent),
    Attach(SurfaceId),
    Close,
}

impl Merge for Command {
    type Key = ();

    fn effect(&self) -> MergeEffect<()> {
        MergeEffect::Appends
    }
}

#[derive(Debug, thiserror::Error)]
pub(super) enum LoopStandInError {
    #[error("the stand-in platform runs only in turns of an event loop")]
    RunsOnlyOnAnEventLoop,
    #[error("the runtime does not receive from the platform anymore")]
    LinkClosed(#[from] Closed),
}

impl NamesNextStep for LoopStandInError {
    fn next_step(&self) -> NextStep {
        NextStep::ReportTheFailure
    }
}

pub(super) type PreparedSender = DrainSender<(ThreadId, FrameTime)>;

pub(super) struct PreparingFrames(PreparedSender);

impl SurfaceControl for PreparingFrames {
    type Error = Infallible;
    type Message = ();

    fn receive(&mut self, (): ()) {}

    fn prepare(&mut self, frame: &PresentFrame) -> Result<(), Infallible> {
        assert!(self.0.send((thread::current().id(), frame.time)).is_ok());
        Ok(())
    }
}

pub(super) struct LoopScenario {
    pub(super) backend: TestBackend,
    pub(super) offered: BTreeSet<Capability>,
    pub(super) clock: SteppedClock,
    pub(super) host: HostFacts,
    pub(super) commands: Receiver<Command>,
    pub(super) requests: DrainSender<PlatformRequest>,
    pub(super) prepared: PreparedSender,
}

pub(super) struct LoopStandIn {
    offered: BTreeSet<Capability>,
    commands: Receiver<Command>,
    requests: DrainSender<PlatformRequest>,
    prepared: PreparedSender,
}

impl Platform for LoopStandIn {
    type Setup = LoopScenario;
    type Error = LoopStandInError;
    type Backend = TestBackend;
    type Control = PreparingFrames;

    fn connect(scenario: LoopScenario) -> Result<Connection<Self>, LoopStandInError> {
        Ok(Connection {
            platform: Self {
                offered: scenario.offered,
                commands: scenario.commands,
                requests: scenario.requests,
                prepared: scenario.prepared,
            },
            backend: Some(scenario.backend),
            host: scenario.host,
            clock: Arc::new(scenario.clock),
        })
    }

    fn capabilities(&self) -> BTreeSet<Capability> {
        self.offered.clone()
    }

    fn frame_work_hints(&self) -> Option<Arc<dyn lavashell_platform::FrameWorkHints>> {
        None
    }

    fn serve(
        self,
        links: PlatformLinks<PreparingFrames, TestBackend>,
    ) -> Result<(), LoopStandInError> {
        drop(links);
        Err(LoopStandInError::RunsOnlyOnAnEventLoop)
    }
}

impl EventLoopPlatform for LoopStandIn {
    fn serve_on(
        self,
        event_loop: Rc<dyn TimedEventLoop>,
        links: PlatformLinks<PreparingFrames, TestBackend>,
        served: ServedOnEventLoop<LoopStandInError>,
    ) {
        let commands = Rc::new(self.commands);
        let PlatformLinks { reports, requests } = links;
        let requests = Rc::new(requests);
        let mut turns = PlatformTurns::Serving(Box::new(Serving {
            commands: Rc::clone(&commands),
            reports,
            requests: Rc::clone(&requests),
            log: self.requests,
            prepared: self.prepared,
            served,
        }));
        let event_loop: &dyn EventLoop = event_loop.as_ref();
        let wake = event_loop.add_turns(Box::new(move || turns.take_turn()));
        let woken_by_request = Arc::clone(&wake);
        commands.on_arrival(move || wake());
        requests.on_arrival(move || woken_by_request());
    }
}

enum PlatformTurns {
    Serving(Box<Serving>),
    Ended,
}

struct Serving {
    commands: Rc<Receiver<Command>>,
    reports: lavashell_platform::Reports<PreparingFrames, TestBackend>,
    requests: Rc<Receiver<PlatformRequest>>,
    log: DrainSender<PlatformRequest>,
    prepared: PreparedSender,
    served: ServedOnEventLoop<LoopStandInError>,
}

impl PlatformTurns {
    fn take_turn(&mut self) -> Flow {
        let Self::Serving(serving) = self else {
            return Flow::Stop;
        };
        let Some(end) = serving.serve_arrived() else {
            return Flow::Continue;
        };
        if let Self::Serving(serving) = mem::replace(self, Self::Ended) {
            (serving.served)(end);
        }
        Flow::Stop
    }
}

impl Serving {
    fn serve_arrived(&self) -> Option<Result<(), LoopStandInError>> {
        let commands = self
            .commands
            .take_arrived()
            .unwrap_or_else(|Closed| vec![Command::Close]);
        for command in commands {
            let carried = match command {
                Command::Event(event) => self.reports.view.push(event),
                Command::Timing(event) => self.reports.scheduler.push(event),
                Command::Attach(surface) => (self.reports.renderer)
                    .push(attachment(surface, PreparingFrames(self.prepared.clone()))),
                Command::Close => return Some(Ok(())),
            };
            if let Err(closed) = carried {
                return Some(Err(closed.into()));
            }
        }
        match self.requests.take_arrived() {
            Ok(requests) => {
                for request in requests {
                    drop(self.log.send(request));
                }
                None
            }
            Err(Closed) => Some(Ok(())),
        }
    }
}
