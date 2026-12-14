// SPDX-License-Identifier: GPL-3.0-only
use crate::lock::lock_ignoring_poison;
use std::cell::Cell;
use std::collections::VecDeque;
use std::marker::PhantomData;
use std::sync::{Arc, Mutex};

struct QueueState<T, C> {
    closed: Option<C>,
    items: VecDeque<T>,
}

pub struct DrainSender<T, C = ()> {
    state: Arc<Mutex<QueueState<T, C>>>,
}

impl<T, C> Clone for DrainSender<T, C> {
    fn clone(&self) -> Self {
        Self {
            state: Arc::clone(&self.state),
        }
    }
}

pub struct DrainReceiver<T, C = ()> {
    state: Arc<Mutex<QueueState<T, C>>>,
    unshared: PhantomData<Cell<()>>,
}

#[must_use]
pub fn drain_queue<T, C>() -> (DrainSender<T, C>, DrainReceiver<T, C>) {
    let state = Arc::new(Mutex::new(QueueState {
        closed: None,
        items: VecDeque::new(),
    }));
    (
        DrainSender {
            state: Arc::clone(&state),
        },
        DrainReceiver {
            state,
            unshared: PhantomData,
        },
    )
}

impl<T, C: Copy> DrainSender<T, C> {
    pub fn send(&self, item: T) -> Result<(), (T, C)> {
        let mut state = lock_ignoring_poison(&self.state);
        if let Some(closed) = state.closed {
            Err((item, closed))
        } else {
            state.items.push_back(item);
            Ok(())
        }
    }
}

impl<T, C: Copy> DrainReceiver<T, C> {
    pub fn drain(&self, into: &mut Vec<T>) {
        let mut state = lock_ignoring_poison(&self.state);
        into.extend(state.items.drain(..));
    }

    pub fn close(&self, closed: C, remaining: &mut Vec<T>) {
        let mut state = lock_ignoring_poison(&self.state);
        state.closed = Some(closed);
        remaining.extend(state.items.drain(..));
    }
}

#[cfg(test)]
mod tests {
    use super::{DrainReceiver, DrainSender, drain_queue};

    fn require_send_sync<T: Send + Sync>() {}
    fn require_send<T: Send>() {}

    #[test]
    fn sender_is_sync_and_receiver_is_send() {
        require_send_sync::<DrainSender<u32, bool>>();
        require_send::<DrainReceiver<u32, bool>>();
    }

    #[test]
    fn items_drain_in_order_and_sends_after_close_return_the_closed_state() {
        let (sender, receiver) = drain_queue::<u32, bool>();
        let cloned = sender.clone();
        assert_eq!(sender.send(1), Ok(()));
        assert_eq!(cloned.send(2), Ok(()));

        let mut drained = Vec::new();
        receiver.drain(&mut drained);
        assert_eq!(drained, vec![1, 2]);

        assert_eq!(sender.send(3), Ok(()));
        let mut remaining = Vec::new();
        receiver.close(true, &mut remaining);
        assert_eq!(remaining, vec![3]);
        assert_eq!(cloned.send(4), Err((4, true)));
    }
}
