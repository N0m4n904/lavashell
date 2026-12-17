// SPDX-License-Identifier: GPL-3.0-only
use crate::view_definition::ViewDefinition;
use crate::window::Window;
use lavashell_core::surface::SurfaceId;
use std::collections::{BTreeMap, BTreeSet};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct OpeningTicket {
    set: usize,
    number: u64,
}

pub(crate) struct WindowOpening {
    pub ticket: OpeningTicket,
    pub window: Window,
    pub view: ViewDefinition,
}

#[derive(Default)]
pub(crate) struct KeyedWindowChanges {
    pub closed: Vec<SurfaceId>,
    pub opening: Vec<WindowOpening>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum KeyedWindow {
    Opening(u64),
    Shown(SurfaceId),
    Lost,
}

trait WindowSet {
    fn collect(&mut self, set: usize, changes: &mut KeyedWindowChanges);
    fn settle(&mut self, number: u64, settled: KeyedWindow);
    fn forget_surface(&mut self, surface: SurfaceId);
}

type WindowFactory<K> = Box<dyn FnMut(&K) -> (Window, ViewDefinition)>;

struct WindowsForKeys<K> {
    keys: Box<dyn Fn() -> BTreeSet<K>>,
    window: WindowFactory<K>,
    windows: BTreeMap<K, KeyedWindow>,
    next_opening: u64,
}

impl<K: Ord + Clone> WindowSet for WindowsForKeys<K> {
    fn collect(&mut self, set: usize, changes: &mut KeyedWindowChanges) {
        let keys = (self.keys)();
        self.windows.retain(|key, window| {
            let kept = keys.contains(key);
            if !kept && let KeyedWindow::Shown(surface) = *window {
                changes.closed.push(surface);
            }
            kept
        });
        let Self {
            window,
            windows,
            next_opening,
            ..
        } = self;
        let added: Vec<(K, KeyedWindow)> = (keys.into_iter())
            .filter(|key| !windows.contains_key(key))
            .map(|key| {
                let number = *next_opening;
                *next_opening += 1;
                let (opened, view) = window(&key);
                changes.opening.push(WindowOpening {
                    ticket: OpeningTicket { set, number },
                    window: opened,
                    view,
                });
                (key, KeyedWindow::Opening(number))
            })
            .collect();
        windows.extend(added);
    }

    fn settle(&mut self, number: u64, settled: KeyedWindow) {
        if let Some(window) =
            (self.windows.values_mut()).find(|window| **window == KeyedWindow::Opening(number))
        {
            *window = settled;
        }
    }

    fn forget_surface(&mut self, surface: SurfaceId) {
        for window in self.windows.values_mut() {
            if *window == KeyedWindow::Shown(surface) {
                *window = KeyedWindow::Lost;
            }
        }
    }
}

#[derive(Default)]
pub(crate) struct KeyedWindows {
    sets: Vec<Box<dyn WindowSet>>,
}

impl KeyedWindows {
    pub(crate) fn add<K: Ord + Clone + 'static>(
        &mut self,
        keys: impl Fn() -> BTreeSet<K> + 'static,
        window: impl FnMut(&K) -> (Window, ViewDefinition) + 'static,
    ) {
        self.sets.push(Box::new(WindowsForKeys {
            keys: Box::new(keys),
            window: Box::new(window),
            windows: BTreeMap::new(),
            next_opening: 0,
        }));
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.sets.is_empty()
    }

    pub(crate) fn changes(&mut self) -> KeyedWindowChanges {
        let mut changes = KeyedWindowChanges::default();
        for (set, windows) in self.sets.iter_mut().enumerate() {
            windows.collect(set, &mut changes);
        }
        changes
    }

    pub(crate) fn opened(&mut self, ticket: OpeningTicket, surface: SurfaceId) {
        self.settle(ticket, KeyedWindow::Shown(surface));
    }

    pub(crate) fn refused(&mut self, ticket: OpeningTicket) {
        self.settle(ticket, KeyedWindow::Lost);
    }

    pub(crate) fn forget_surface(&mut self, surface: SurfaceId) {
        for windows in &mut self.sets {
            windows.forget_surface(surface);
        }
    }

    fn settle(&mut self, ticket: OpeningTicket, settled: KeyedWindow) {
        if let Some(windows) = self.sets.get_mut(ticket.set) {
            windows.settle(ticket.number, settled);
        }
    }
}

#[cfg(test)]
mod tests;
