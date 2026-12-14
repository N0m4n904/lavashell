// SPDX-License-Identifier: GPL-3.0-only
use super::{Closed, Receiver, State, take_waiting};
use crate::Merge;
use crate::lock::wait_unpoisoned;

impl<T: Merge> State<T> {
    fn awaits_items(&self) -> bool {
        self.waiting.is_empty() && !self.senders_gone()
    }
}

impl<T: Merge> Receiver<T> {
    pub fn take(&self) -> Result<Vec<T>, Closed> {
        let mut state = self.shared.lock()?;
        state.rest_if_empty();
        let awaits_items = |state: &mut State<T>| state.awaits_items();
        let state = wait_unpoisoned(&self.shared.arrived, state, awaits_items)?;
        take_waiting(state)
    }
}
