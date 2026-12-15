// SPDX-License-Identifier: GPL-3.0-only
use crate::actor_end::{ActorEnd, JoinAttempt};
#[cfg(unix)]
use crate::spawn::{ThreadPriority, spawn_reporting};
use crate::{Actor, EventLoop, JoinError, Merge, Receiver, SpawnError, spawn_on};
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
        match self {
            #[cfg(unix)]
            Self::Threads => {
                Spawned::spawn_with_priority(name, inbox, ThreadPriority::Inherited, start)
            }
            Self::EventLoop(event_loop) => {
                let end = Arc::new(ActorEnd::new());
                let reported = Arc::clone(&end);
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
}

impl<A: Actor> Spawned<A> {
    #[cfg(unix)]
    pub(crate) fn spawn_with_priority<T, F>(
        name: &'static str,
        inbox: Receiver<A::Input>,
        priority: ThreadPriority,
        start: F,
    ) -> Result<(Self, T), SpawnError<A::Error>>
    where
        A: 'static,
        T: Send + 'static,
        <A::Input as Merge>::Key: Send,
        F: FnOnce() -> Result<(A, T), A::Error> + Send + 'static,
    {
        let end = Arc::new(ActorEnd::new());
        let reported = Arc::clone(&end);
        let (thread, output) = spawn_reporting(name, inbox, priority, start, move |ended| {
            reported.record(ended);
        })?;
        Ok((
            Self {
                name,
                end,
                thread: Some(thread),
            },
            output,
        ))
    }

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
        let attempt = self.end.take();
        #[cfg(unix)]
        if !matches!(attempt, JoinAttempt::Running)
            && let Some(thread) = self.thread.take()
            && thread.join().is_err()
        {
            return JoinAttempt::Ended(Err(JoinError::Panicked));
        }
        attempt
    }

    #[cfg(unix)]
    pub fn wait_until_joinable(&self) {
        self.end.wait_until_ended();
    }
}

#[cfg(test)]
mod tests;
