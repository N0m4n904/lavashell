// SPDX-License-Identifier: GPL-3.0-only
use crate::{CacheError, CacheSlot};
use lavashell_actor::{
    Actor, Closed, Flow, Handle, JoinError, Merge, MergeEffect, Sender, SpawnError, mailbox, spawn,
};
use std::convert::Infallible;

type FailedWriteReport = Box<dyn FnMut(CacheError) + Send>;
type DeferredCacheBody = Box<dyn FnOnce() -> Option<Vec<u8>> + Send>;

#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
#[error("the thread that writes the cache entry has stopped")]
pub struct CacheWriterStopped;

impl From<Closed> for CacheWriterStopped {
    fn from(Closed: Closed) -> Self {
        Self
    }
}

pub struct CacheWriter {
    writes: Sender<CacheWrite>,
    actor: Option<Handle<CachePersister>>,
}

enum CacheBody {
    Bytes(Vec<u8>),
    Deferred(DeferredCacheBody),
}

enum CacheWrite {
    Replace(CacheBody),
    Stop { last: Option<CacheBody> },
}

impl CacheBody {
    fn resolve(self) -> Option<Vec<u8>> {
        match self {
            Self::Bytes(bytes) => Some(bytes),
            Self::Deferred(produce) => produce(),
        }
    }
}

#[derive(PartialEq, Eq, Hash)]
struct LatestCacheBody;

impl Merge for CacheWrite {
    type Key = LatestCacheBody;

    fn effect(&self) -> MergeEffect<LatestCacheBody> {
        match self {
            Self::Replace(_) => MergeEffect::Overwrites(LatestCacheBody),
            Self::Stop { .. } => MergeEffect::Appends,
        }
    }
}

struct CachePersister {
    slot: CacheSlot,
    stored: Option<Vec<u8>>,
    unwritten: Option<Vec<u8>>,
    report_failed_write: FailedWriteReport,
}

impl CachePersister {
    fn persist(&mut self, bytes: Vec<u8>) {
        if self.stored.as_ref() == Some(&bytes) {
            self.unwritten = None;
            return;
        }
        match self.slot.replace(&bytes) {
            Ok(()) => {
                self.stored = Some(bytes);
                self.unwritten = None;
            }
            Err(failure) => {
                self.unwritten = Some(bytes);
                (self.report_failed_write)(failure);
            }
        }
    }
}

impl Actor for CachePersister {
    type Input = CacheWrite;
    type Error = Infallible;

    fn handle(&mut self, write: CacheWrite) -> Result<Flow, Infallible> {
        match write {
            CacheWrite::Replace(body) => {
                if let Some(bytes) = body.resolve() {
                    self.persist(bytes);
                }
            }
            CacheWrite::Stop { last } => {
                let bytes = last
                    .and_then(CacheBody::resolve)
                    .or_else(|| self.unwritten.take());
                if let Some(bytes) = bytes {
                    self.persist(bytes);
                }
                return Ok(Flow::Stop);
            }
        }
        Ok(Flow::Continue)
    }
}

impl CacheWriter {
    pub fn start(
        slot: CacheSlot,
        stored: Option<Vec<u8>>,
        report_failed_write: impl FnMut(CacheError) + Send + 'static,
    ) -> Result<Self, SpawnError<Infallible>> {
        let (writes, inbox) = mailbox();
        let report_failed_write: FailedWriteReport = Box::new(report_failed_write);
        let actor = spawn("cache writer", inbox, move || {
            Ok(CachePersister {
                slot,
                stored,
                unwritten: None,
                report_failed_write,
            })
        })?;
        Ok(Self {
            writes,
            actor: Some(actor),
        })
    }

    pub fn replace(&self, bytes: Vec<u8>) -> Result<(), CacheWriterStopped> {
        Ok(self
            .writes
            .deliver(CacheWrite::Replace(CacheBody::Bytes(bytes)))?)
    }

    pub fn replace_from(
        &self,
        produce: impl FnOnce() -> Option<Vec<u8>> + Send + 'static,
    ) -> Result<(), CacheWriterStopped> {
        let body = CacheBody::Deferred(Box::new(produce));
        Ok(self.writes.deliver(CacheWrite::Replace(body))?)
    }

    pub fn stop(&mut self) -> Result<(), JoinError<Infallible>> {
        self.stop_after(None)
    }

    pub fn replace_and_stop(&mut self, bytes: Vec<u8>) -> Result<(), JoinError<Infallible>> {
        self.stop_after(Some(CacheBody::Bytes(bytes)))
    }

    pub fn replace_from_and_stop(
        &mut self,
        produce: impl FnOnce() -> Option<Vec<u8>> + Send + 'static,
    ) -> Result<(), JoinError<Infallible>> {
        self.stop_after(Some(CacheBody::Deferred(Box::new(produce))))
    }

    fn stop_after(&mut self, last: Option<CacheBody>) -> Result<(), JoinError<Infallible>> {
        let Some(actor) = self.actor.take() else {
            return Ok(());
        };
        match self.writes.deliver(CacheWrite::Stop { last }) {
            Ok(()) | Err(Closed) => {}
        }
        actor.join()
    }
}

impl Drop for CacheWriter {
    fn drop(&mut self) {
        let _panicked_writer_left_the_entry_as_it_was = self.stop();
    }
}

#[cfg(test)]
mod tests;
