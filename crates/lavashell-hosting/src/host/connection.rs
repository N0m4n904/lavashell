// SPDX-License-Identifier: GPL-3.0-only
mod handshake;
pub(super) mod list_intake;
mod session;
#[cfg(test)]
mod tests;

use super::arrival::Arrival;
use super::{ConnectError, GuestDetached};
use crate::socket_poll::{
    FenceReadiness, SocketReadiness, fence_readiness, poll_through_interrupts, socket_interest,
};
use crate::wake::Wake;
use handshake::{Handshake, HandshakeProgress};
use lavashell_actor::{Closed, Merge, MergeEffect, Receiver, Sender, mailbox};
use lavashell_hosting_protocol::{
    AttachedInput, AttachedOutput, FormatModifier, HostMessage, HostMessageKey, MOST_BUFFER_PLANES,
    MOST_HANDED_BUFFERS, NonEmptyList, PlaneLayout, SendProgress, SurfaceId,
};
use lavashell_platform::BufferIndex;
use rustix::event::{PollFd, PollFlags};
use std::os::fd::OwnedFd;
use std::os::unix::net::UnixStream;
use std::sync::Arc;
use std::thread::{self, JoinHandle};

pub(super) struct HandedBufferFd {
    pub(super) planes: NonEmptyList<PlaneLayout, MOST_BUFFER_PLANES>,
    pub(super) fd: OwnedFd,
}

pub(super) enum OutgoingHostMessage {
    Plain(HostMessage),
    HandedBuffers {
        surface: SurfaceId,
        modifier: FormatModifier,
        buffers: NonEmptyList<HandedBufferFd, MOST_HANDED_BUFFERS>,
    },
    Released {
        surface: SurfaceId,
        buffer: BufferIndex,
        after: Option<OwnedFd>,
    },
}

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub(super) enum OutgoingHostKey {
    Plain(HostMessageKey),
}

impl Merge for OutgoingHostMessage {
    type Key = OutgoingHostKey;

    fn effect(&self) -> MergeEffect<OutgoingHostKey> {
        match self {
            Self::Plain(message) => match message.effect() {
                MergeEffect::Appends => MergeEffect::Appends,
                MergeEffect::Overwrites(key) => {
                    MergeEffect::Overwrites(OutgoingHostKey::Plain(key))
                }
                MergeEffect::OverwritesAndFences { key, fenced } => {
                    MergeEffect::OverwritesAndFences {
                        key: OutgoingHostKey::Plain(key),
                        fenced: OutgoingHostKey::Plain(fenced),
                    }
                }
                MergeEffect::Fences(key) => MergeEffect::Fences(OutgoingHostKey::Plain(key)),
            },
            Self::HandedBuffers { .. } | Self::Released { .. } => MergeEffect::Appends,
        }
    }
}

pub(super) struct Connection {
    outgoing: Option<Sender<OutgoingHostMessage>>,
    thread: Option<JoinHandle<()>>,
}

impl Connection {
    pub(super) fn start(
        socket: UnixStream,
        arrivals: Sender<Arrival>,
    ) -> Result<Self, ConnectError> {
        socket
            .set_nonblocking(true)
            .map_err(ConnectError::NonBlocking)?;
        let input = AttachedInput::new(socket.try_clone().map_err(ConnectError::Duplicate)?);
        let output = AttachedOutput::new(socket.try_clone().map_err(ConnectError::Duplicate)?);
        let wake = Arc::new(Wake::new().map_err(ConnectError::Wake)?);
        let (outgoing, queued) = mailbox();
        let waking = Arc::clone(&wake);
        queued.on_arrival(move || waking.signal());
        let served = Served {
            socket,
            wake,
            queued,
            arrivals,
        };
        let thread = thread::Builder::new()
            .name("hosted guest".to_owned())
            .spawn(move || served.serve(Handshake::new(input, output)))
            .map_err(ConnectError::Spawn)?;
        Ok(Self {
            outgoing: Some(outgoing),
            thread: Some(thread),
        })
    }

    pub(super) fn send_outgoing(&self, message: OutgoingHostMessage) -> Result<(), Closed> {
        (self.outgoing.as_ref()).ok_or(Closed)?.deliver(message)
    }
}

impl Drop for Connection {
    fn drop(&mut self) {
        drop(self.outgoing.take());
        if let Some(thread) = self.thread.take()
            && thread.join().is_err()
        {
            log::error!("the thread that served the guest panicked");
        }
    }
}

struct Served {
    socket: UnixStream,
    wake: Arc<Wake>,
    queued: Receiver<OutgoingHostMessage>,
    arrivals: Sender<Arrival>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Flow {
    Serving,
    Stopped,
}

struct Readiness {
    socket: SocketReadiness,
    woken: bool,
    ready_fences: Vec<SurfaceId>,
}

impl Served {
    fn serve(self, handshake: Handshake) {
        let panic_notice = PanicNotice(self.arrivals.clone());
        let served = self.serve_until_failure(handshake);
        drop(panic_notice);
        if let Err(detached) = served
            && self.arrive(Arrival::Detached(detached)) == Flow::Stopped
        {
            log::debug!("the connection to the guest failed after the host ended");
        }
    }

    fn serve_until_failure(&self, mut handshake: Handshake) -> Result<(), GuestDetached> {
        let mut session = loop {
            let ready = self.wait(SendProgress::AllSent, &[])?;
            let queued = |message| {
                handshake.queue(message);
                Ok(())
            };
            if ready.woken && self.take_queued(queued)? == Flow::Stopped {
                return Ok(());
            }
            if ready.socket.readable() {
                handshake = match handshake.read()? {
                    HandshakeProgress::Waiting(waiting) => *waiting,
                    HandshakeProgress::Done(session) => break session,
                };
            }
        };
        if session.read(|arrival| self.arrive(arrival))? == Flow::Stopped {
            return Ok(());
        }
        loop {
            let fences = session.pending_fences();
            let ready = self.wait(session.sending(), &fences)?;
            if session.finish_ready_fences(&ready.ready_fences, |arrival| self.arrive(arrival))
                == Flow::Stopped
            {
                return Ok(());
            }
            if ready.woken && self.take_queued(|message| session.write(message))? == Flow::Stopped {
                return Ok(());
            }
            if ready.socket.writable() {
                session.send()?;
            }
            if ready.socket.readable()
                && session.read(|arrival| self.arrive(arrival))? == Flow::Stopped
            {
                return Ok(());
            }
        }
    }

    fn wait(
        &self,
        sending: SendProgress,
        fences: &[(SurfaceId, &OwnedFd)],
    ) -> Result<Readiness, GuestDetached> {
        let mut watched = Vec::with_capacity(2 + fences.len());
        watched.push(PollFd::new(&self.socket, socket_interest(sending)));
        watched.push(PollFd::new(&*self.wake, PollFlags::IN));
        for &(_, fence) in fences {
            watched.push(PollFd::new(fence, PollFlags::IN));
        }
        poll_through_interrupts(&mut watched, None).map_err(GuestDetached::Wait)?;
        let socket = SocketReadiness::of(&watched[0]);
        let woken = watched[1].revents().contains(PollFlags::IN);
        if woken {
            self.wake.clear().map_err(GuestDetached::Wait)?;
        }
        let ready_fences = fences
            .iter()
            .zip(watched.iter().skip(2))
            .filter_map(|(&(surface, _), polled)| {
                (fence_readiness(polled.revents()) == FenceReadiness::Ready).then_some(surface)
            })
            .collect();
        Ok(Readiness {
            socket,
            woken,
            ready_fences,
        })
    }

    fn take_queued(
        &self,
        mut write: impl FnMut(OutgoingHostMessage) -> Result<(), GuestDetached>,
    ) -> Result<Flow, GuestDetached> {
        loop {
            let Ok(queued) = self.queued.take_arrived() else {
                return Ok(Flow::Stopped);
            };
            if queued.is_empty() {
                return Ok(Flow::Serving);
            }
            queued.into_iter().try_for_each(&mut write)?;
        }
    }

    fn arrive(&self, arrival: Arrival) -> Flow {
        match self.arrivals.deliver(arrival) {
            Ok(()) => Flow::Serving,
            Err(Closed) => Flow::Stopped,
        }
    }
}

struct PanicNotice(Sender<Arrival>);

impl Drop for PanicNotice {
    fn drop(&mut self) {
        if thread::panicking()
            && self
                .0
                .deliver(Arrival::Detached(GuestDetached::Panicked))
                .is_err()
        {
            log::debug!("the thread serving the guest panicked after the host ended");
        }
    }
}
