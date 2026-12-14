// SPDX-License-Identifier: GPL-3.0-only
#[cfg(unix)]
mod blocking;

use crate::lock::{LockPoisoned, lock_unpoisoned};
use crate::pending::{Fence, Pending};
use crate::{Activity, Merge, Outlet};
use lavashell_ids::UniqueId;
use std::mem;
use std::sync::{Arc, Condvar, Mutex, MutexGuard};

#[must_use]
pub fn mailbox<T: Merge>() -> (Sender<T>, Receiver<T>) {
    mailbox_followed_by(None)
}

pub(crate) fn mailbox_followed_by<T: Merge>(
    activity: Option<Box<dyn Activity>>,
) -> (Sender<T>, Receiver<T>) {
    let shared = Arc::new(Shared {
        state: Mutex::new(State {
            waiting: Pending::new(Fence::EveryKey),
            held: Pending::new(Fence::EveryKey),
            holding: Vec::new(),
            reopen_wakes: Vec::new(),
            senders: 1,
            receiving: true,
            closed_intake: false,
            wake: None,
            activity,
        }),
        arrived: Condvar::new(),
    });
    let sender = Sender {
        shared: Arc::clone(&shared),
        id: UniqueId::new(),
    };
    (sender, Receiver { shared })
}

pub struct Sender<T: Merge> {
    shared: Arc<Shared<T>>,
    id: UniqueId,
}

pub struct Receiver<T: Merge> {
    shared: Arc<Shared<T>>,
}

pub struct Waker<T: Merge> {
    shared: Arc<Shared<T>>,
}

pub struct Intake<T: Merge> {
    shared: Arc<Shared<T>>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Offered {
    Arrived,
    Held,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
#[error("the other end of the link is gone")]
pub struct Closed;

impl From<LockPoisoned> for Closed {
    fn from(LockPoisoned { .. }: LockPoisoned) -> Self {
        Self
    }
}

struct Shared<T: Merge> {
    state: Mutex<State<T>>,
    arrived: Condvar,
}

type ReopenWake = Box<dyn FnOnce() + Send>;

struct State<T: Merge> {
    waiting: Pending<T>,
    held: Pending<T>,
    holding: Vec<UniqueId>,
    reopen_wakes: Vec<ReopenWake>,
    senders: usize,
    receiving: bool,
    closed_intake: bool,
    wake: Option<Arc<dyn Fn() + Send + Sync>>,
    activity: Option<Box<dyn Activity>>,
}

impl<T: Merge> State<T> {
    fn senders_gone(&self) -> bool {
        self.senders == 0 && self.held.is_empty()
    }

    fn holds(&self, sender: &UniqueId) -> bool {
        self.holding.contains(sender)
    }

    fn hold(&mut self, sender: &UniqueId, item: T) {
        self.held.push(item);
        if !self.holds(sender) {
            self.holding.push(sender.clone());
        }
    }

    fn release_held(&mut self) {
        self.holding.clear();
        for item in self.held.take() {
            self.waiting.push(item);
        }
    }

    fn rest_if_empty(&mut self) {
        if self.waiting.is_empty()
            && let Some(activity) = &mut self.activity
        {
            activity.rest();
        }
    }

    fn work(&mut self) -> Option<Arc<dyn Fn() + Send + Sync>> {
        if let Some(activity) = &mut self.activity {
            activity.work();
        }
        self.wake.clone()
    }
}

impl<T: Merge> Sender<T> {
    pub fn offer(&self, item: T) -> Result<Offered, Closed> {
        let mut state = self.shared.lock()?;
        if !state.receiving {
            return Err(Closed);
        }
        if state.holds(&self.id) || (state.closed_intake && !item.passes_closed_intake()) {
            state.hold(&self.id, item);
            return Ok(Offered::Held);
        }
        let was_empty = state.waiting.is_empty();
        state.waiting.push(item);
        self.shared.announce_arrival(state, was_empty);
        Ok(Offered::Arrived)
    }

    pub fn deliver(&self, item: T) -> Result<(), Closed> {
        match self.offer(item)? {
            Offered::Arrived | Offered::Held => Ok(()),
        }
    }

    pub fn wake_when_intake_opens(&self, wake: impl FnOnce() + Send + 'static) {
        let Ok(mut state) = self.shared.lock() else {
            wake();
            return;
        };
        if !state.receiving || (!state.closed_intake && !state.holds(&self.id)) {
            drop(state);
            wake();
            return;
        }
        state.reopen_wakes.push(Box::new(wake));
    }
}

impl<T> Sender<T>
where
    T: Merge + Send + 'static,
    T::Key: Send,
{
    #[must_use]
    pub fn outlet<U: 'static>(
        &self,
        convert: impl Fn(U) -> T + Send + Sync + 'static,
    ) -> Outlet<U> {
        let sender = self.clone();
        let shared = Arc::clone(&self.shared);
        Outlet::with_open(
            move |item| sender.deliver(convert(item)),
            move || shared.lock().is_ok_and(|state| state.receiving),
        )
    }
}

impl<T: Merge> Clone for Sender<T> {
    fn clone(&self) -> Self {
        let _poisoned_mailbox_is_closed_for_every_sender =
            self.shared.update(|state| state.senders += 1);
        Self {
            shared: Arc::clone(&self.shared),
            id: UniqueId::new(),
        }
    }
}

impl<T: Merge> Drop for Sender<T> {
    fn drop(&mut self) {
        let Ok(mut state) = self.shared.lock() else {
            return;
        };
        state.senders -= 1;
        let wake = state.senders_gone().then(|| state.work()).flatten();
        drop(state);
        self.shared.arrived.notify_one();
        if let Some(wake) = wake {
            wake();
        }
    }
}

impl<T: Merge> Receiver<T> {
    pub fn take_arrived(&self) -> Result<Vec<T>, Closed> {
        take_waiting(self.shared.lock()?)
    }

    pub fn on_arrival(&self, wake: impl Fn() + Send + Sync + 'static) {
        let wake: Arc<dyn Fn() + Send + Sync> = Arc::new(wake);
        let _poisoned_mailbox_is_closed_for_the_consumer = self
            .shared
            .update(|state| state.wake = Some(Arc::clone(&wake)));
        wake();
    }

    pub fn rest_if_empty(&self) {
        let _poisoned_mailbox_is_closed_for_the_consumer = self.shared.update(State::rest_if_empty);
    }

    #[must_use]
    pub fn intake(&self) -> Intake<T> {
        Intake {
            shared: Arc::clone(&self.shared),
        }
    }

    #[must_use]
    pub fn waker(&self) -> Waker<T> {
        Waker {
            shared: Arc::clone(&self.shared),
        }
    }
}

impl<T: Merge> Drop for Receiver<T> {
    fn drop(&mut self) {
        let abandoned = self.shared.update(|state| {
            state.receiving = false;
            state.holding.clear();
            let items = (state.waiting.take(), state.held.take());
            let reopen_wakes = mem::take(&mut state.reopen_wakes);
            (
                items,
                state.activity.take(),
                state.wake.take(),
                reopen_wakes,
            )
        });
        if let Ok((items, activity, wake, reopen_wakes)) = abandoned {
            drop((items, activity, wake));
            for wake in reopen_wakes {
                wake();
            }
        }
    }
}

impl<T: Merge> Waker<T> {
    pub fn wake(&self) {
        let Ok(mut state) = self.shared.lock() else {
            return;
        };
        let wake = state.work();
        drop(state);
        if let Some(wake) = wake {
            wake();
        }
    }
}

impl<T: Merge> Intake<T> {
    pub fn close(&self) {
        let _poisoned_mailbox_is_closed_for_every_sender =
            self.shared.update(|state| state.closed_intake = true);
    }

    pub fn open(&self) {
        let Ok(mut state) = self.shared.lock() else {
            return;
        };
        if !mem::replace(&mut state.closed_intake, false) {
            return;
        }
        let reopen_wakes = mem::take(&mut state.reopen_wakes);
        if state.held.is_empty() {
            drop(state);
        } else {
            let was_empty = state.waiting.is_empty();
            state.release_held();
            self.shared.announce_arrival(state, was_empty);
        }
        for wake in reopen_wakes {
            wake();
        }
    }
}

fn take_waiting<T: Merge>(mut state: MutexGuard<'_, State<T>>) -> Result<Vec<T>, Closed> {
    if state.waiting.is_empty() && state.senders_gone() {
        return Err(Closed);
    }
    Ok(state.waiting.take())
}

impl<T: Merge> Shared<T> {
    fn lock(&self) -> Result<MutexGuard<'_, State<T>>, Closed> {
        Ok(lock_unpoisoned(&self.state)?)
    }

    fn update<R>(&self, change: impl FnOnce(&mut State<T>) -> R) -> Result<R, Closed> {
        let mut state = self.lock()?;
        Ok(change(&mut state))
    }

    fn announce_arrival(&self, mut state: MutexGuard<'_, State<T>>, was_empty: bool) {
        let wake = state.work().filter(|_| was_empty);
        drop(state);
        if was_empty {
            self.arrived.notify_one();
        }
        if let Some(wake) = wake {
            wake();
        }
    }
}

#[cfg(test)]
mod tests;
