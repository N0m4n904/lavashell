// SPDX-License-Identifier: GPL-3.0-only
use super::AospReports;
use super::arrivals::{
    Arrivals, Arrived, EndNotice, Senders, WorkerEnded, polled_mailbox, wait_for_ready,
};
use crate::native_api::NativeApi;
use lavashell_actor::{Closed, Sender};
use lavashell_platform::{Readiness, WatchEvent, WatchId, WatchRequest};
use rustix::event::{PollFd, PollFlags};
use std::collections::BTreeMap;
use std::iter::once;
use std::ops::ControlFlow;
use std::os::fd::OwnedFd;
use std::sync::Arc;
use std::thread::{self, JoinHandle};

mod error;

pub use error::WatchError;

pub(crate) struct HostWatches {
    poller: Option<PollerThread>,
    poller_ended: WorkerEnded,
}

impl HostWatches {
    pub(crate) fn new(poller_ended: impl Fn() + Send + Sync + 'static) -> Self {
        Self {
            poller: None,
            poller_ended: Arc::new(poller_ended),
        }
    }

    pub(crate) fn execute<P: NativeApi>(
        &mut self,
        request: WatchRequest,
        reports: &AospReports<P>,
    ) -> Result<(), WatchError> {
        let poller = match &mut self.poller {
            Some(poller) => poller,
            idle => idle.insert(PollerThread::start(
                reports.clone(),
                Arc::clone(&self.poller_ended),
            )?),
        };
        match poller.requests.deliver(request) {
            Ok(()) => Ok(()),
            Err(Closed) => self.join_ended_poller(),
        }
    }

    pub(crate) fn join_ended_poller(&mut self) -> Result<(), WatchError> {
        self.poller.take().map_or(Ok(()), PollerThread::stop)
    }
}

impl Drop for HostWatches {
    fn drop(&mut self) {
        let _ended_run_has_no_view_to_tell = self.join_ended_poller();
    }
}

struct PollerThread {
    requests: Sender<WatchRequest>,
    thread: JoinHandle<Result<(), WatchError>>,
}

impl PollerThread {
    fn start<P: NativeApi>(
        reports: AospReports<P>,
        ended: WorkerEnded,
    ) -> Result<Self, WatchError> {
        let (requests, arrivals) = polled_mailbox().map_err(WatchError::CreateArrivalEvent)?;
        let poller = Poller {
            arrivals,
            reports,
            watches: BTreeMap::new(),
        };
        let thread = (thread::Builder::new().name("watches".to_owned()))
            .spawn(move || {
                let _host_hears_of_every_end = EndNotice(ended);
                poller.serve()
            })
            .map_err(WatchError::StartPoller)?;
        Ok(Self { requests, thread })
    }

    fn stop(self) -> Result<(), WatchError> {
        let Self { requests, thread } = self;
        drop(requests);
        thread
            .join()
            .map_err(|_panic_payload| WatchError::PollerPanicked)?
    }
}

enum WatchPhase {
    Waiting,
    Reported,
}

struct WatchedDescriptor {
    descriptor: OwnedFd,
    readiness: Readiness,
    phase: WatchPhase,
}

impl WatchedDescriptor {
    fn waiting_poll_fd(&self) -> Option<PollFd<'_>> {
        let events = match self.readiness {
            Readiness::Readable => PollFlags::IN,
            Readiness::Writable => PollFlags::OUT,
        };
        match self.phase {
            WatchPhase::Waiting => Some(PollFd::new(&self.descriptor, events)),
            WatchPhase::Reported => None,
        }
    }
}

enum PollSource {
    Watch(WatchId),
    Arrival,
}

struct Poller<P: NativeApi> {
    arrivals: Arrivals<WatchRequest>,
    reports: AospReports<P>,
    watches: BTreeMap<WatchId, WatchedDescriptor>,
}

impl<P: NativeApi> Poller<P> {
    fn serve(mut self) -> Result<(), WatchError> {
        loop {
            for ready in self.wait_for_ready()? {
                match ready {
                    PollSource::Watch(id) => self.report(id),
                    PollSource::Arrival => {
                        if self.execute_arrived()?.is_break() {
                            return Ok(());
                        }
                    }
                }
            }
        }
    }

    fn wait_for_ready(&self) -> Result<Vec<PollSource>, WatchError> {
        let waiting = (self.watches.iter()).filter_map(|(&id, watched)| {
            (watched.waiting_poll_fd()).map(|descriptor| (PollSource::Watch(id), descriptor))
        });
        let arrival = (PollSource::Arrival, self.arrivals.poll_fd());
        wait_for_ready(waiting.chain(once(arrival))).map_err(WatchError::Poll)
    }

    fn execute_arrived(&mut self) -> Result<ControlFlow<()>, WatchError> {
        let Arrived { items, senders } =
            (self.arrivals.take()).map_err(WatchError::ReadArrivalEvent)?;
        for request in items {
            self.execute(request);
        }
        Ok(match senders {
            Senders::Remain => ControlFlow::Continue(()),
            Senders::Gone => ControlFlow::Break(()),
        })
    }

    fn execute(&mut self, request: WatchRequest) {
        match request {
            WatchRequest::Watch(id, descriptor, readiness) => {
                let watched = WatchedDescriptor {
                    descriptor,
                    readiness,
                    phase: WatchPhase::Waiting,
                };
                drop(self.watches.insert(id, watched));
            }
            WatchRequest::Resume(id) => self.enter(id, WatchPhase::Waiting),
            WatchRequest::Unwatch(id) => drop(self.watches.remove(&id)),
        }
    }

    fn report(&mut self, id: WatchId) {
        self.enter(id, WatchPhase::Reported);
        self.reports.report(WatchEvent::Ready(id));
    }

    fn enter(&mut self, id: WatchId, phase: WatchPhase) {
        if let Some(watched) = self.watches.get_mut(&id) {
            watched.phase = phase;
        }
    }
}
