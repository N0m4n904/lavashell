// SPDX-License-Identifier: GPL-3.0-only
use lavashell_actor::{Closed, LockPoisoned, Outlet, lock_ignoring_poison, lock_unpoisoned};
use std::collections::VecDeque;
use std::mem;
use std::sync::Mutex;

enum RouteState<T> {
    Pending(VecDeque<T>),
    Connecting(VecDeque<T>),
    Live(Outlet<T>),
    Ended,
}

pub(super) struct StreamRoute<T>(Mutex<RouteState<T>>);

impl<T> Default for StreamRoute<T> {
    fn default() -> Self {
        Self(Mutex::new(RouteState::Pending(VecDeque::new())))
    }
}

impl<T> StreamRoute<T> {
    pub(super) fn connect(&self, outlet: &Outlet<T>) -> Result<(), LockPoisoned> {
        let mut next = {
            let mut state = lock_unpoisoned(&self.0)?;
            let RouteState::Pending(tasks) = &mut *state else {
                return Ok(());
            };
            let mut queued = mem::take(tasks);
            let first = queued.pop_front();
            *state = if first.is_some() {
                RouteState::Connecting(queued)
            } else {
                RouteState::Live(outlet.clone())
            };
            first
        };
        while let Some(task) = next {
            if outlet.push(task).is_err() {
                let abandoned = {
                    let mut state = lock_unpoisoned(&self.0)?;
                    if let RouteState::Connecting(tasks) = &mut *state {
                        let tasks = mem::take(tasks);
                        *state = RouteState::Ended;
                        tasks
                    } else {
                        VecDeque::new()
                    }
                };
                drop(abandoned);
                return Ok(());
            }
            next = {
                let mut state = lock_unpoisoned(&self.0)?;
                if let RouteState::Connecting(tasks) = &mut *state {
                    let task = tasks.pop_front();
                    if task.is_none() {
                        *state = RouteState::Live(outlet.clone());
                    }
                    task
                } else {
                    None
                }
            };
        }
        Ok(())
    }

    pub(super) fn end(&self) {
        let previous = {
            let mut state = lock_ignoring_poison(&self.0);
            mem::replace(&mut *state, RouteState::Ended)
        };
        drop(previous);
    }

    pub(super) fn send(&self, task: T) -> Result<(), Closed> {
        let outlet = {
            let mut state = lock_unpoisoned(&self.0).map_err(|_poisoned| Closed)?;
            match &mut *state {
                RouteState::Pending(tasks) | RouteState::Connecting(tasks) => {
                    tasks.push_back(task);
                    return Ok(());
                }
                RouteState::Live(outlet) => Some(outlet.clone()),
                RouteState::Ended => None,
            }
        };
        match outlet {
            Some(outlet) => outlet.push(task),
            None => Err(Closed),
        }
    }
}

#[cfg(test)]
mod tests;
