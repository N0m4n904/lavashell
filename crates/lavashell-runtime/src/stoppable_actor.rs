// SPDX-License-Identifier: GPL-3.0-only
use crate::failures::log_failure_to_stop;
use lavashell_actor::{JoinAttempt, JoinError};
use lavashell_platform::CacheWriter;
use std::convert::Infallible;
use std::error::Error;
use std::sync::Arc;

pub(crate) struct StartedCacheWriter(pub(crate) CacheWriter);

impl StoppableActor for StartedCacheWriter {
    type Error = JoinError<Infallible>;

    fn request_stop(&mut self) {
        self.0.request_stop();
    }

    fn try_join(&mut self) -> JoinAttempt<Result<(), Self::Error>> {
        self.0.try_join()
    }

    fn wake_when_joinable(&self, wake: impl Fn() + Clone + Send + 'static) {
        self.0.wake_when_joinable(wake);
    }

    #[cfg(unix)]
    fn wait_until_joinable(&self) {
        self.0.wait_until_joinable();
    }
}

pub(crate) trait StoppableActor {
    type Error: Error;

    fn request_stop(&mut self);

    fn try_join(&mut self) -> JoinAttempt<Result<(), Self::Error>>;

    fn wake_when_joinable(&self, wake: impl Fn() + Clone + Send + 'static);

    #[cfg(unix)]
    fn wait_until_joinable(&self);

    #[cfg(unix)]
    fn stop_and_wait(&mut self) -> JoinAttempt<Result<(), Self::Error>> {
        self.request_stop();
        loop {
            match self.try_join() {
                JoinAttempt::Running => self.wait_until_joinable(),
                ended => return ended,
            }
        }
    }

    fn stop_when_dropped(&mut self) {
        self.request_stop();
        match self.try_join() {
            JoinAttempt::Ended(stopped) => log_failure_to_stop(stopped),
            JoinAttempt::Running | JoinAttempt::AlreadyJoined => {}
        }
    }
}

pub(crate) fn log_ended_before_stop_request(actor: &str) {
    log::debug!("the {actor} ended before it received the stop request");
}

pub(crate) type EndWake = Arc<dyn Fn() + Send + Sync>;

trait StartedActor {
    fn request_stop(&mut self);

    fn take_end(&mut self) -> bool;

    fn wake_when_ended(&self, wake: EndWake);

    #[cfg(unix)]
    fn stop_and_wait(&mut self);
}

impl<A: StoppableActor> StartedActor for A {
    fn request_stop(&mut self) {
        StoppableActor::request_stop(self);
    }

    fn take_end(&mut self) -> bool {
        match self.try_join() {
            JoinAttempt::Running => false,
            JoinAttempt::Ended(stopped) => {
                log_failure_to_stop(stopped);
                true
            }
            JoinAttempt::AlreadyJoined => true,
        }
    }

    fn wake_when_ended(&self, wake: EndWake) {
        self.wake_when_joinable(move || wake());
    }

    #[cfg(unix)]
    fn stop_and_wait(&mut self) {
        match StoppableActor::stop_and_wait(self) {
            JoinAttempt::Ended(stopped) => log_failure_to_stop(stopped),
            JoinAttempt::Running | JoinAttempt::AlreadyJoined => {}
        }
    }
}

#[derive(Default)]
pub(crate) struct StartedActors(Vec<Box<dyn StartedActor>>);

impl StartedActors {
    #[must_use]
    pub(crate) fn with(mut self, actor: impl StoppableActor + 'static) -> Self {
        self.0.push(Box::new(actor));
        self
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    pub(crate) fn request_stops(&mut self) {
        for actor in &mut self.0 {
            actor.request_stop();
        }
    }

    pub(crate) fn take_ends(&mut self) -> bool {
        self.0.retain_mut(|actor| !actor.take_end());
        self.0.is_empty()
    }

    pub(crate) fn wake_when_ended(&self, wake: &EndWake) {
        for actor in &self.0 {
            actor.wake_when_ended(Arc::clone(wake));
        }
    }

    #[cfg(unix)]
    pub(crate) fn wait_for_ends(mut self) {
        for actor in &mut self.0 {
            actor.stop_and_wait();
        }
    }
}
