// SPDX-License-Identifier: GPL-3.0-only
use lavashell_actor::{LockPoisoned, lock_unpoisoned};
use lavashell_platform::{CacheEntry, CacheStorage, CacheStore};
use std::collections::HashMap;
use std::sync::{Arc, Mutex};

#[derive(Debug, thiserror::Error)]
pub(crate) enum MemoryStoreError {
    #[error("memory cache store unavailable")]
    Unavailable,
    #[error(transparent)]
    LockPoisoned(#[from] LockPoisoned),
}

#[derive(Default)]
struct MemoryStoreState {
    entries: HashMap<CacheEntry, Vec<u8>>,
    remaining_write_failures: HashMap<CacheEntry, usize>,
    writes: HashMap<CacheEntry, usize>,
    failed_writes: HashMap<CacheEntry, usize>,
}

#[derive(Default)]
pub(crate) struct MemoryCacheStore {
    state: Mutex<MemoryStoreState>,
}

impl MemoryCacheStore {
    pub(crate) fn shared() -> Arc<Self> {
        Arc::new(Self::default())
    }

    pub(crate) fn storage(self: &Arc<Self>) -> CacheStorage {
        CacheStorage::new(Arc::clone(self))
    }

    pub(crate) fn set_raw(
        &self,
        entry: CacheEntry,
        bytes: Vec<u8>,
    ) -> Result<(), MemoryStoreError> {
        drop(lock_unpoisoned(&self.state)?.entries.insert(entry, bytes));
        Ok(())
    }

    pub(crate) fn fail_next_writes(
        &self,
        entry: CacheEntry,
        count: usize,
    ) -> Result<(), MemoryStoreError> {
        *lock_unpoisoned(&self.state)?
            .remaining_write_failures
            .entry(entry)
            .or_insert(0) = count;
        Ok(())
    }

    pub(crate) fn write_count_of(&self, entry: CacheEntry) -> Result<usize, MemoryStoreError> {
        Ok(lock_unpoisoned(&self.state)?
            .writes
            .get(&entry)
            .copied()
            .unwrap_or(0))
    }

    pub(crate) fn failed_write_count_of(
        &self,
        entry: CacheEntry,
    ) -> Result<usize, MemoryStoreError> {
        Ok(lock_unpoisoned(&self.state)?
            .failed_writes
            .get(&entry)
            .copied()
            .unwrap_or(0))
    }
}

impl CacheStore for MemoryCacheStore {
    type Error = MemoryStoreError;

    fn read(&self, entry: CacheEntry) -> Result<Option<Vec<u8>>, Self::Error> {
        let state = lock_unpoisoned(&self.state)?;
        Ok(state.entries.get(&entry).cloned())
    }

    fn write(&self, entry: CacheEntry, bytes: &[u8]) -> Result<(), Self::Error> {
        let mut state = lock_unpoisoned(&self.state)?;
        if let Some(remaining) = state.remaining_write_failures.get_mut(&entry)
            && *remaining > 0
        {
            *remaining -= 1;
            *state.failed_writes.entry(entry).or_insert(0) += 1;
            return Err(MemoryStoreError::Unavailable);
        }
        drop(state.entries.insert(entry, bytes.to_vec()));
        *state.writes.entry(entry).or_insert(0) += 1;
        Ok(())
    }
}
