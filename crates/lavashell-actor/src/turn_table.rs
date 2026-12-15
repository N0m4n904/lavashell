// SPDX-License-Identifier: GPL-3.0-only
use crate::lock::wait_ignoring_poison;
use crate::{Flow, lock_ignoring_poison};
use std::cell::RefCell;
use std::collections::VecDeque;
use std::iter;
use std::sync::{Arc, Condvar, Mutex};

type TakeTurn = Box<dyn FnMut() -> Flow>;

#[derive(Default)]
pub(crate) struct TurnTable {
    slots: RefCell<Vec<Option<TakeTurn>>>,
    woken: Arc<WokenTurns>,
}

#[derive(Default)]
struct WokenTurns {
    positions: Mutex<VecDeque<usize>>,
    signal: Condvar,
}

impl TurnTable {
    pub(crate) fn add(&self, take_turn: TakeTurn) -> Arc<dyn Fn() + Send + Sync> {
        let mut slots = self.slots.borrow_mut();
        let position = slots.len();
        slots.push(Some(take_turn));
        let woken = Arc::clone(&self.woken);
        Arc::new(move || woken.wake(position))
    }

    pub(crate) fn take_woken_turn(&self) -> Option<Flow> {
        iter::from_fn(|| self.woken.pop()).find_map(|position| self.take_turn(position))
    }

    pub(crate) fn wait_for_turn(&self) {
        loop {
            self.woken.wait();
            if self.take_woken_turn().is_some() {
                return;
            }
        }
    }

    fn take_turn(&self, position: usize) -> Option<Flow> {
        let mut take_turn = (self.slots.borrow_mut().get_mut(position)).and_then(Option::take)?;
        let flow = take_turn();
        if flow == Flow::Continue
            && let Some(slot) = self.slots.borrow_mut().get_mut(position)
        {
            *slot = Some(take_turn);
        }
        Some(flow)
    }
}

impl WokenTurns {
    fn wake(&self, position: usize) {
        lock_ignoring_poison(&self.positions).push_back(position);
        self.signal.notify_one();
    }

    fn pop(&self) -> Option<usize> {
        lock_ignoring_poison(&self.positions).pop_front()
    }

    fn wait(&self) {
        let positions = lock_ignoring_poison(&self.positions);
        drop(wait_ignoring_poison(&self.signal, positions, |positions| {
            positions.is_empty()
        }));
    }
}
