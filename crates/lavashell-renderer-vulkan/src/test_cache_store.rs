// SPDX-License-Identifier: GPL-3.0-only
use lavashell_actor::{
    Actor, Closed, Flow, JoinAttempt, JoinError, Merge, MergeEffect, Sender, SpawnError, Spawned,
    mailbox, spawn_background,
};
use lavashell_platform::{CacheEntry, CacheStorage, CacheStore};
use std::collections::HashMap;
use std::convert::Infallible;
use std::sync::{Arc, mpsc};

#[derive(Debug, thiserror::Error)]
pub(crate) enum MemoryStoreError {
    #[error("memory cache store unavailable")]
    Unavailable,
    #[error("memory cache store actor stopped")]
    Closed,
    #[error("memory cache store actor could not start")]
    Spawn(#[from] SpawnError<Infallible>),
}

#[derive(Default)]
struct MemoryStoreState {
    entries: HashMap<CacheEntry, Vec<u8>>,
    remaining_write_failures: HashMap<CacheEntry, usize>,
    writes: HashMap<CacheEntry, usize>,
    failed_writes: HashMap<CacheEntry, usize>,
}

enum CacheCommand {
    SetRaw {
        entry: CacheEntry,
        bytes: Vec<u8>,
        reply: mpsc::Sender<()>,
    },
    FailNextWrites {
        entry: CacheEntry,
        count: usize,
        reply: mpsc::Sender<()>,
    },
    WriteCount {
        entry: CacheEntry,
        reply: mpsc::Sender<usize>,
    },
    FailedWriteCount {
        entry: CacheEntry,
        reply: mpsc::Sender<usize>,
    },
    Read {
        entry: CacheEntry,
        reply: mpsc::Sender<Option<Vec<u8>>>,
    },
    Write {
        entry: CacheEntry,
        bytes: Vec<u8>,
        reply: mpsc::Sender<Result<(), MemoryStoreError>>,
    },
}

impl Merge for CacheCommand {
    type Key = ();

    fn effect(&self) -> MergeEffect<()> {
        MergeEffect::Appends
    }
}

impl Actor for MemoryStoreState {
    type Input = CacheCommand;
    type Error = Infallible;

    fn handle(&mut self, command: CacheCommand) -> Result<Flow, Infallible> {
        match command {
            CacheCommand::SetRaw {
                entry,
                bytes,
                reply,
            } => {
                drop(self.entries.insert(entry, bytes));
                match reply.send(()) {
                    Ok(()) | Err(mpsc::SendError(())) => {}
                }
            }
            CacheCommand::FailNextWrites {
                entry,
                count,
                reply,
            } => {
                *self.remaining_write_failures.entry(entry).or_insert(0) = count;
                match reply.send(()) {
                    Ok(()) | Err(mpsc::SendError(())) => {}
                }
            }
            CacheCommand::WriteCount { entry, reply } => {
                match reply.send(self.writes.get(&entry).copied().unwrap_or(0)) {
                    Ok(()) | Err(mpsc::SendError(..)) => {}
                }
            }
            CacheCommand::FailedWriteCount { entry, reply } => {
                match reply.send(self.failed_writes.get(&entry).copied().unwrap_or(0)) {
                    Ok(()) | Err(mpsc::SendError(..)) => {}
                }
            }
            CacheCommand::Read { entry, reply } => {
                drop(reply.send(self.entries.get(&entry).cloned()));
            }
            CacheCommand::Write {
                entry,
                bytes,
                reply,
            } => {
                let written = if let Some(remaining) = self.remaining_write_failures.get_mut(&entry)
                    && *remaining > 0
                {
                    *remaining -= 1;
                    *self.failed_writes.entry(entry).or_insert(0) += 1;
                    Err(MemoryStoreError::Unavailable)
                } else {
                    drop(self.entries.insert(entry, bytes));
                    *self.writes.entry(entry).or_insert(0) += 1;
                    Ok(())
                };
                drop(reply.send(written));
            }
        }
        Ok(Flow::Continue)
    }
}

pub(crate) struct MemoryCacheStore {
    commands: Option<Sender<CacheCommand>>,
    spawned: Spawned<MemoryStoreState>,
}

impl MemoryCacheStore {
    pub(crate) fn shared() -> Result<Arc<Self>, MemoryStoreError> {
        let (commands, inbox) = mailbox();
        let spawned = spawn_background("test-renderer-cache", inbox, || {
            Ok(MemoryStoreState::default())
        })?;
        Ok(Arc::new(Self {
            commands: Some(commands),
            spawned,
        }))
    }

    pub(crate) fn storage(self: &Arc<Self>) -> CacheStorage {
        CacheStorage::new(Arc::clone(self))
    }

    fn send(&self, command: CacheCommand) -> Result<(), MemoryStoreError> {
        self.commands
            .as_ref()
            .ok_or(MemoryStoreError::Closed)?
            .deliver(command)
            .map_err(|Closed| MemoryStoreError::Closed)
    }

    pub(crate) fn set_raw(
        &self,
        entry: CacheEntry,
        bytes: Vec<u8>,
    ) -> Result<(), MemoryStoreError> {
        let (reply, received) = mpsc::channel();
        self.send(CacheCommand::SetRaw {
            entry,
            bytes,
            reply,
        })?;
        received
            .recv()
            .map_err(|mpsc::RecvError| MemoryStoreError::Closed)
    }

    pub(crate) fn fail_next_writes(
        &self,
        entry: CacheEntry,
        count: usize,
    ) -> Result<(), MemoryStoreError> {
        let (reply, received) = mpsc::channel();
        self.send(CacheCommand::FailNextWrites {
            entry,
            count,
            reply,
        })?;
        received
            .recv()
            .map_err(|mpsc::RecvError| MemoryStoreError::Closed)
    }

    pub(crate) fn write_count_of(&self, entry: CacheEntry) -> Result<usize, MemoryStoreError> {
        let (reply, received) = mpsc::channel();
        self.send(CacheCommand::WriteCount { entry, reply })?;
        received
            .recv()
            .map_err(|mpsc::RecvError| MemoryStoreError::Closed)
    }

    pub(crate) fn failed_write_count_of(
        &self,
        entry: CacheEntry,
    ) -> Result<usize, MemoryStoreError> {
        let (reply, received) = mpsc::channel();
        self.send(CacheCommand::FailedWriteCount { entry, reply })?;
        received
            .recv()
            .map_err(|mpsc::RecvError| MemoryStoreError::Closed)
    }
}

impl Drop for MemoryCacheStore {
    fn drop(&mut self) {
        drop(self.commands.take());
        self.spawned.wait_until_joinable();
        match self.spawned.try_join() {
            JoinAttempt::Ended(Ok(()) | Err(JoinError::Panicked))
            | JoinAttempt::Running
            | JoinAttempt::AlreadyJoined => {}
            JoinAttempt::Ended(Err(JoinError::Failed(never))) => match never {},
        }
    }
}

impl CacheStore for MemoryCacheStore {
    type Error = MemoryStoreError;

    fn read(&self, entry: CacheEntry) -> Result<Option<Vec<u8>>, Self::Error> {
        let (reply, received) = mpsc::channel();
        self.send(CacheCommand::Read { entry, reply })?;
        received
            .recv()
            .map_err(|mpsc::RecvError| MemoryStoreError::Closed)
    }

    fn write(&self, entry: CacheEntry, bytes: &[u8]) -> Result<(), Self::Error> {
        let (reply, received) = mpsc::channel();
        self.send(CacheCommand::Write {
            entry,
            bytes: bytes.to_vec(),
            reply,
        })?;
        received
            .recv()
            .map_err(|mpsc::RecvError| MemoryStoreError::Closed)?
    }
}
