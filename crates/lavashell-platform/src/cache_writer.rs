// SPDX-License-Identifier: GPL-3.0-only
use crate::{CacheEntry, CacheError, CacheSlot};
use lavashell_actor::{
    Actor, ActorHome, Closed, Flow, JoinAttempt, JoinError, Latest, Merge, MergeEffect, Outlet,
    Sender, SpawnError, Spawned, mailbox,
};
use std::convert::Infallible;
use std::sync::Arc;

type FailedWriteReport = Box<dyn FnMut(CacheError) + Send>;

#[derive(Clone)]
pub struct CacheOutlet {
    writer: Outlet<Vec<u8>>,
    latest: Arc<Latest<Vec<u8>>>,
}

impl CacheOutlet {
    #[must_use]
    pub fn writer(&self) -> Outlet<Vec<u8>> {
        self.writer.clone()
    }

    #[must_use]
    pub fn latest_bytes(&self) -> Option<Vec<u8>> {
        self.latest.read().map(|bytes| (*bytes).clone())
    }
}

#[derive(Clone, Default)]
pub struct CacheOutlets {
    pub pipeline_cache: Option<CacheOutlet>,
    pub shader_calibration: Option<CacheOutlet>,
    pub drawn_pipelines: Option<CacheOutlet>,
}

impl CacheOutlets {
    #[must_use]
    pub const fn get(&self, entry: CacheEntry) -> Option<&CacheOutlet> {
        match entry {
            CacheEntry::PipelineCache => self.pipeline_cache.as_ref(),
            CacheEntry::ShaderCalibration => self.shader_calibration.as_ref(),
            CacheEntry::DrawnPipelines => self.drawn_pipelines.as_ref(),
        }
    }

    pub fn set(&mut self, entry: CacheEntry, outlet: CacheOutlet) {
        match entry {
            CacheEntry::PipelineCache => self.pipeline_cache = Some(outlet),
            CacheEntry::ShaderCalibration => self.shader_calibration = Some(outlet),
            CacheEntry::DrawnPipelines => self.drawn_pipelines = Some(outlet),
        }
    }
}

pub struct CacheWriter {
    writes: Option<Sender<CacheWrite>>,
    latest: Arc<Latest<Vec<u8>>>,
    actor: Spawned<CachePersister>,
}

enum CacheWrite {
    Replace(Vec<u8>),
    Stop,
}

#[derive(PartialEq, Eq, Hash)]
struct LatestCacheBody;

impl Merge for CacheWrite {
    type Key = LatestCacheBody;

    fn effect(&self) -> MergeEffect<LatestCacheBody> {
        match self {
            Self::Replace(_) => MergeEffect::Overwrites(LatestCacheBody),
            Self::Stop => MergeEffect::Appends,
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
            CacheWrite::Replace(bytes) => {
                self.persist(bytes);
            }
            CacheWrite::Stop => {
                if let Some(bytes) = self.unwritten.take() {
                    self.persist(bytes);
                }
                return Ok(Flow::Stop);
            }
        }
        Ok(Flow::Continue)
    }
}

impl CacheWriter {
    pub fn start_on(
        home: &ActorHome,
        slot: CacheSlot,
        stored: Option<Vec<u8>>,
        report_failed_write: impl FnMut(CacheError) + Send + 'static,
    ) -> Result<Self, SpawnError<Infallible>> {
        let (writes, inbox) = mailbox();
        let latest = Arc::new(Latest::new());
        if let Some(bytes) = &stored {
            latest.publish(bytes.clone());
        }
        let report_failed_write: FailedWriteReport = Box::new(report_failed_write);
        let actor = home.spawn("cache writer", inbox, move || {
            Ok(CachePersister {
                slot,
                stored,
                unwritten: None,
                report_failed_write,
            })
        })?;
        Ok(Self {
            writes: Some(writes),
            latest,
            actor,
        })
    }

    #[must_use]
    pub fn outlet(&self) -> Option<CacheOutlet> {
        let inbox = self.writes.as_ref()?;
        let latest = Arc::clone(&self.latest);
        let sender = inbox.outlet(CacheWrite::Replace);
        let writer = Outlet::new(move |bytes: Vec<u8>| {
            latest.publish(bytes.clone());
            sender.push(bytes)
        });
        Some(CacheOutlet {
            writer,
            latest: Arc::clone(&self.latest),
        })
    }

    pub fn request_stop(&mut self) {
        let Some(writes) = self.writes.take() else {
            return;
        };
        match writes.deliver(CacheWrite::Stop) {
            Ok(()) | Err(Closed) => {}
        }
    }

    pub fn try_join(&mut self) -> JoinAttempt<Result<(), JoinError<Infallible>>> {
        self.actor.try_join()
    }

    pub fn wake_when_joinable(&self, wake: impl FnOnce() + Send + 'static) {
        self.actor.wake_when_joinable(wake);
    }

    #[cfg(unix)]
    pub fn wait_until_joinable(&self) {
        self.actor.wait_until_joinable();
    }
}

impl Drop for CacheWriter {
    fn drop(&mut self) {
        self.request_stop();
    }
}

#[cfg(all(test, unix))]
mod tests;
