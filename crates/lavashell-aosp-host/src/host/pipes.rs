// SPDX-License-Identifier: GPL-3.0-only
#![forbid(unsafe_code)]
use super::arrivals::{
    Arrivals, Arrived, EndNotice, Senders, WorkerEnded, polled_mailbox, wait_for_ready,
};
use lavashell_actor::{Closed, Merge, MergeEffect, Sender};
use lavashell_platform::{PipeProgress, PipeReadBuffer, PipeWriteBuffer};
use rustix::event::{PollFd, PollFlags};
use rustix::io::Errno;
use rustix::pipe::PipeFlags;
use std::fs::File;
use std::iter::once;
use std::ops::ControlFlow;
use std::os::fd::OwnedFd;
use std::sync::Arc;
use std::thread::{self, JoinHandle};

mod error;

pub(crate) use error::DrainError;
pub use error::PipeError;

pub(crate) type DrainedBytes = Result<Vec<u8>, DrainError>;

type Drained<T> = Arc<dyn Fn(T, DrainedBytes) + Send + Sync>;

pub(crate) struct Pipe {
    pub(crate) read: OwnedFd,
    pub(crate) write: OwnedFd,
}

pub(crate) fn open_pipe() -> Result<Pipe, Errno> {
    let (read, write) = rustix::pipe::pipe_with(PipeFlags::CLOEXEC)?;
    Ok(Pipe { read, write })
}

pub(crate) struct AppPipe {
    pub(crate) app: OwnedFd,
    pub(crate) host: OwnedFd,
}

impl AppPipe {
    pub(crate) fn read_by_app() -> Result<Self, Errno> {
        let Pipe { read, write } = open_pipe()?;
        rustix::io::ioctl_fionbio(&read, true)?;
        Ok(Self {
            app: read,
            host: write,
        })
    }

    pub(crate) fn written_by_app() -> Result<Self, Errno> {
        let Pipe { read, write } = open_pipe()?;
        rustix::io::ioctl_fionbio(&write, true)?;
        Ok(Self {
            app: write,
            host: read,
        })
    }
}

pub(crate) struct HostPipes<T> {
    worker: Option<WorkerThread<T>>,
    drained: Drained<T>,
    worker_ended: WorkerEnded,
}

impl<T: PartialEq + Send + 'static> HostPipes<T> {
    pub(crate) fn new(
        drained: impl Fn(T, DrainedBytes) + Send + Sync + 'static,
        worker_ended: impl Fn() + Send + Sync + 'static,
    ) -> Self {
        Self {
            worker: None,
            drained: Arc::new(drained),
            worker_ended: Arc::new(worker_ended),
        }
    }

    pub(crate) fn feed(&mut self, pipe: OwnedFd, bytes: Arc<[u8]>) -> Result<(), PipeError> {
        self.hand(PipeJob::Feed(Feed {
            pipe: File::from(pipe),
            sent: PipeWriteBuffer::new(bytes),
        }))
    }

    pub(crate) fn drain(&mut self, token: T, pipe: OwnedFd) -> Result<(), PipeError> {
        self.hand(PipeJob::Drain(Drain {
            token,
            pipe: File::from(pipe),
            received: PipeReadBuffer::default(),
        }))
    }

    pub(crate) fn cancel_drain(&mut self, token: T) -> Result<(), PipeError> {
        self.order(PipeOrder::CancelDrain(token))
    }

    pub(crate) fn join_ended_worker(&mut self) -> Result<(), PipeError> {
        self.worker.take().map_or(Ok(()), WorkerThread::stop)
    }

    fn hand(&mut self, job: PipeJob<T>) -> Result<(), PipeError> {
        if self.worker.is_none() {
            let drained = Arc::clone(&self.drained);
            let ended = Arc::clone(&self.worker_ended);
            self.worker = Some(WorkerThread::start(drained, ended)?);
        }
        self.order(PipeOrder::Start(job))
    }

    fn order(&mut self, order: PipeOrder<T>) -> Result<(), PipeError> {
        match (self.worker.as_ref()).map(|worker| worker.orders.deliver(order)) {
            Some(Ok(())) | None => Ok(()),
            Some(Err(Closed)) => self.join_ended_worker(),
        }
    }
}

impl<T> Drop for HostPipes<T> {
    fn drop(&mut self) {
        if let Some(worker) = self.worker.take()
            && let Err(error) = worker.stop()
        {
            log::warn!(
                "{}",
                lavashell_error_chain::message_chain(EndedWorker(error))
            );
        }
    }
}

#[derive(Debug, thiserror::Error)]
#[error("the pipe transfers of the ended run stopped with a failure")]
struct EndedWorker(#[source] PipeError);

struct WorkerThread<T> {
    orders: Sender<PipeOrder<T>>,
    thread: JoinHandle<Result<(), PipeError>>,
}

impl<T: PartialEq + Send + 'static> WorkerThread<T> {
    fn start(drained: Drained<T>, ended: WorkerEnded) -> Result<Self, PipeError> {
        let (orders, arrivals) = polled_mailbox().map_err(PipeError::CreateArrivalEvent)?;
        let worker = PipeWorker {
            arrivals,
            jobs: Vec::new(),
            drained,
        };
        let thread = (thread::Builder::new().name("pipes".to_owned()))
            .spawn(move || {
                let end_notice = EndNotice(ended);
                let served = worker.serve();
                drop(end_notice);
                served
            })
            .map_err(PipeError::StartWorker)?;
        Ok(Self { orders, thread })
    }
}

impl<T> WorkerThread<T> {
    fn stop(self) -> Result<(), PipeError> {
        let Self { orders, thread } = self;
        drop(orders);
        thread
            .join()
            .map_err(|_panic_payload| PipeError::WorkerPanicked)?
    }
}

enum PipeOrder<T> {
    Start(PipeJob<T>),
    CancelDrain(T),
}

impl<T> Merge for PipeOrder<T> {
    type Key = ();

    fn effect(&self) -> MergeEffect<()> {
        MergeEffect::Appends
    }
}

enum PipeJob<T> {
    Feed(Feed),
    Drain(Drain<T>),
}

struct Feed {
    pipe: File,
    sent: PipeWriteBuffer,
}

impl Feed {
    fn advance(&mut self) -> PipeProgress {
        self.sent.write_to(&mut self.pipe).unwrap_or_else(|error| {
            log::debug!("the reader of a pipe left before it received every byte: {error}");
            PipeProgress::Complete
        })
    }
}

struct Drain<T> {
    token: T,
    pipe: File,
    received: PipeReadBuffer,
}

impl<T> Drain<T> {
    fn advance(&mut self) -> Result<PipeProgress, DrainError> {
        self.received
            .read_from(&mut self.pipe)
            .map_err(DrainError::Read)
    }

    fn finish(self, drained: &Drained<T>, result: Result<(), DrainError>) {
        let Self {
            token, received, ..
        } = self;
        drained(token, result.map(|()| received.into_bytes()));
    }
}

#[derive(PartialEq)]
enum PollSource {
    Job(usize),
    Arrival,
}

struct PipeWorker<T> {
    arrivals: Arrivals<PipeOrder<T>>,
    jobs: Vec<PipeJob<T>>,
    drained: Drained<T>,
}

impl<T: PartialEq> PipeWorker<T> {
    fn serve(mut self) -> Result<(), PipeError> {
        loop {
            let ready = self.wait_for_ready()?;
            self.advance(&ready);
            if ready.contains(&PollSource::Arrival) && self.take_arrived()?.is_break() {
                return Ok(());
            }
        }
    }

    fn wait_for_ready(&self) -> Result<Vec<PollSource>, PipeError> {
        let jobs = (self.jobs.iter().enumerate())
            .map(|(index, job)| (PollSource::Job(index), job.poll_fd()));
        let arrival = (PollSource::Arrival, self.arrivals.poll_fd());
        wait_for_ready(jobs.chain(once(arrival))).map_err(PipeError::Poll)
    }

    fn advance(&mut self, ready: &[PollSource]) {
        let jobs = std::mem::take(&mut self.jobs);
        self.jobs = (jobs.into_iter().enumerate())
            .filter_map(|(index, job)| {
                if ready.contains(&PollSource::Job(index)) {
                    job.advance(&self.drained)
                } else {
                    Some(job)
                }
            })
            .collect();
    }

    fn take_arrived(&mut self) -> Result<ControlFlow<()>, PipeError> {
        let Arrived { items, senders } =
            (self.arrivals.take()).map_err(PipeError::ReadArrivalEvent)?;
        for order in items {
            self.execute(order);
        }
        Ok(match senders {
            Senders::Remain => ControlFlow::Continue(()),
            Senders::Gone => ControlFlow::Break(()),
        })
    }

    fn execute(&mut self, order: PipeOrder<T>) {
        match order {
            PipeOrder::Start(job) => {
                if let Some(started) = job.start(&self.drained) {
                    self.jobs.push(started);
                }
            }
            PipeOrder::CancelDrain(token) => self.jobs.retain(|job| !job.drains(&token)),
        }
    }
}

impl<T: PartialEq> PipeJob<T> {
    fn pipe(&self) -> &File {
        match self {
            Self::Feed(Feed { pipe, .. }) | Self::Drain(Drain { pipe, .. }) => pipe,
        }
    }

    fn poll_fd(&self) -> PollFd<'_> {
        let events = match self {
            Self::Feed(_) => PollFlags::OUT,
            Self::Drain(_) => PollFlags::IN,
        };
        PollFd::new(self.pipe(), events)
    }

    fn drains(&self, cancelled: &T) -> bool {
        matches!(self, Self::Drain(Drain { token, .. }) if token == cancelled)
    }

    fn start(self, drained: &Drained<T>) -> Option<Self> {
        match rustix::io::ioctl_fionbio(self.pipe(), true) {
            Ok(()) => self.advance(drained),
            Err(error) => {
                match self {
                    Self::Feed(_) => log::warn!(
                        "cannot write into a pipe without blocking the pipe transfers: {error}"
                    ),
                    Self::Drain(drain) => drain.finish(drained, Err(DrainError::Unblock(error))),
                }
                None
            }
        }
    }

    fn advance(self, drained: &Drained<T>) -> Option<Self> {
        match self {
            Self::Feed(mut feed) => match feed.advance() {
                PipeProgress::Pending => Some(Self::Feed(feed)),
                PipeProgress::Complete => None,
            },
            Self::Drain(mut drain) => match drain.advance() {
                Ok(PipeProgress::Pending) => Some(Self::Drain(drain)),
                Ok(PipeProgress::Complete) => {
                    drain.finish(drained, Ok(()));
                    None
                }
                Err(error) => {
                    drain.finish(drained, Err(error));
                    None
                }
            },
        }
    }
}
