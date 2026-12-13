// SPDX-License-Identifier: GPL-3.0-only
use crate::actor_end::{ActorEnd, JoinAttempt};
#[cfg(unix)]
use crate::spawn::{ThreadPriority, spawn_reporting};
use crate::{Actor, Closed, EventLoop, JoinError, Merge, Receiver, Sender, SpawnError, spawn_on};
#[cfg(unix)]
use std::panic;
use std::rc::Rc;
use std::sync::Arc;
#[cfg(unix)]
use std::thread::JoinHandle;

#[derive(Clone)]
pub enum ActorHome {
    #[cfg(unix)]
    Threads,
    EventLoop(Rc<dyn EventLoop>),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Delivery {
    #[cfg(unix)]
    WaitForOpenIntake,
    OfferWithoutWaiting,
}

pub struct DeliveringSender<T: Merge> {
    sender: Sender<T>,
    delivery: Delivery,
}

pub struct Spawned<A: Actor> {
    name: &'static str,
    end: Arc<ActorEnd<A::Error>>,
    #[cfg(unix)]
    thread: Option<JoinHandle<()>>,
}

impl ActorHome {
    pub fn spawn<A, F>(
        &self,
        name: &'static str,
        inbox: Receiver<A::Input>,
        start: F,
    ) -> Result<Spawned<A>, SpawnError<A::Error>>
    where
        A: Actor + 'static,
        <A::Input as Merge>::Key: Send,
        F: FnOnce() -> Result<A, A::Error> + Send + 'static,
    {
        self.spawn_with(name, inbox, move || start().map(|actor| (actor, ())))
            .map(|(spawned, ())| spawned)
    }

    pub fn spawn_with<A, T, F>(
        &self,
        name: &'static str,
        inbox: Receiver<A::Input>,
        start: F,
    ) -> Result<(Spawned<A>, T), SpawnError<A::Error>>
    where
        A: Actor + 'static,
        T: Send + 'static,
        <A::Input as Merge>::Key: Send,
        F: FnOnce() -> Result<(A, T), A::Error> + Send + 'static,
    {
        let end = Arc::new(ActorEnd::new());
        let reported = Arc::clone(&end);
        match self {
            #[cfg(unix)]
            Self::Threads => {
                let (thread, output) = spawn_reporting(
                    name,
                    inbox,
                    ThreadPriority::Inherited,
                    start,
                    move |ended| {
                        reported.record(ended);
                    },
                )?;
                Ok((
                    Spawned {
                        name,
                        end,
                        thread: Some(thread),
                    },
                    output,
                ))
            }
            Self::EventLoop(event_loop) => {
                let (actor, output) = start().map_err(SpawnError::Start)?;
                spawn_on(event_loop.as_ref(), inbox, actor, move |ended| {
                    reported.record(ended.map_err(JoinError::Failed));
                });
                Ok((
                    Spawned {
                        name,
                        end,
                        #[cfg(unix)]
                        thread: None,
                    },
                    output,
                ))
            }
        }
    }

    #[must_use]
    pub fn delivering<T: Merge>(&self, sender: Sender<T>) -> DeliveringSender<T> {
        DeliveringSender {
            sender,
            delivery: self.delivery(),
        }
    }

    pub(crate) fn delivery(&self) -> Delivery {
        match self {
            #[cfg(unix)]
            Self::Threads => Delivery::WaitForOpenIntake,
            Self::EventLoop(_) => Delivery::OfferWithoutWaiting,
        }
    }
}

impl<T: Merge> DeliveringSender<T> {
    pub fn send(&self, item: T) -> Result<(), Closed> {
        match self.delivery {
            #[cfg(unix)]
            Delivery::WaitForOpenIntake => self.sender.push(item),
            Delivery::OfferWithoutWaiting => self.sender.deliver(item),
        }
    }
}

impl<T: Merge> Clone for DeliveringSender<T> {
    fn clone(&self) -> Self {
        Self {
            sender: self.sender.clone(),
            delivery: self.delivery,
        }
    }
}

impl<A: Actor> Spawned<A> {
    #[must_use]
    pub fn name(&self) -> &'static str {
        self.name
    }

    #[must_use]
    pub fn is_joined(&self) -> bool {
        self.end.is_joined()
    }

    pub fn wake_when_joinable(&self, wake: impl FnOnce() + Send + 'static) {
        self.end.wake_when_ended(Box::new(wake));
    }

    pub fn try_join(&mut self) -> JoinAttempt<Result<(), JoinError<A::Error>>> {
        self.end.take()
    }

    #[cfg(unix)]
    pub fn wait_until_joinable(&self) {
        self.end.wait_until_ended();
    }
}

#[cfg(unix)]
impl<A: Actor> Drop for Spawned<A> {
    fn drop(&mut self) {
        if !self.end.has_ended() {
            return;
        }
        if let Some(Err(panicked)) = self.thread.take().map(JoinHandle::join) {
            panic::resume_unwind(panicked);
        }
    }
}

#[cfg(test)]
mod tests;
