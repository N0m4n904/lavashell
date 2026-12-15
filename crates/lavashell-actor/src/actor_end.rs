// SPDX-License-Identifier: GPL-3.0-only
#[cfg(unix)]
use crate::lock::wait_ignoring_poison;
use crate::{JoinError, lock_ignoring_poison};
use std::mem;
#[cfg(unix)]
use std::sync::Condvar;
use std::sync::Mutex;

#[derive(Debug, PartialEq, Eq)]
pub enum JoinAttempt<T> {
    Running,
    Ended(T),
    AlreadyJoined,
}

impl<T> JoinAttempt<T> {
    pub fn map<U>(self, convert: impl FnOnce(T) -> U) -> JoinAttempt<U> {
        match self {
            Self::Running => JoinAttempt::Running,
            Self::Ended(end) => JoinAttempt::Ended(convert(end)),
            Self::AlreadyJoined => JoinAttempt::AlreadyJoined,
        }
    }
}

type EndWaiter = Box<dyn FnOnce() + Send>;

pub(crate) struct ActorEnd<E> {
    state: Mutex<EndState<E>>,
    #[cfg(unix)]
    reached: Condvar,
}

enum EndState<E> {
    Running(Vec<EndWaiter>),
    Ended(Result<(), JoinError<E>>),
    Joined,
}

impl<E> ActorEnd<E> {
    pub(crate) fn new() -> Self {
        Self {
            state: Mutex::new(EndState::Running(Vec::new())),
            #[cfg(unix)]
            reached: Condvar::new(),
        }
    }

    pub(crate) fn record(&self, end: Result<(), JoinError<E>>) {
        let earlier = mem::replace(
            &mut *lock_ignoring_poison(&self.state),
            EndState::Ended(end),
        );
        #[cfg(unix)]
        self.reached.notify_all();
        if let EndState::Running(waiters) = earlier {
            for wake in waiters {
                wake();
            }
        }
    }

    pub(crate) fn wake_when_ended(&self, wake: EndWaiter) {
        let mut state = lock_ignoring_poison(&self.state);
        match &mut *state {
            EndState::Running(waiters) => waiters.push(wake),
            EndState::Ended(_) | EndState::Joined => {
                drop(state);
                wake();
            }
        }
    }

    pub(crate) fn is_joined(&self) -> bool {
        matches!(*lock_ignoring_poison(&self.state), EndState::Joined)
    }

    pub(crate) fn take(&self) -> JoinAttempt<Result<(), JoinError<E>>> {
        let mut state = lock_ignoring_poison(&self.state);
        match mem::replace(&mut *state, EndState::Joined) {
            EndState::Running(waiters) => {
                *state = EndState::Running(waiters);
                JoinAttempt::Running
            }
            EndState::Ended(end) => JoinAttempt::Ended(end),
            EndState::Joined => JoinAttempt::AlreadyJoined,
        }
    }

    #[cfg(unix)]
    pub(crate) fn wait_until_ended(&self) {
        let state = lock_ignoring_poison(&self.state);
        drop(wait_ignoring_poison(&self.reached, state, |state| {
            matches!(state, EndState::Running(_))
        }));
    }
}
