// SPDX-License-Identifier: GPL-3.0-only
use crate::app::App;
use crate::run::run;
use crate::test_error::{TestError, TestResult};
use crate::test_host::{Scenario, StandIn, closed, host};
use crate::test_renderer::TestBackend;
use crate::window::Window;
use lavashell_actor::{
    Actor, Closed, Flow, JoinAttempt, JoinError, Merge, MergeEffect, Sender, SpawnError, Spawned,
    mailbox, spawn_background,
};
use lavashell_platform::{CacheEntry, CacheStorage, CacheStore};
use lavashell_store::Store;
use lavashell_test_fixtures::issued_surface_id;
use std::collections::{BTreeSet, HashMap};
use std::convert::Infallible;
use std::sync::{Arc, mpsc};

#[derive(Debug, thiserror::Error)]
enum MemoryStoreError {
    #[error("the memory cache store actor stopped")]
    Closed,
}

enum CacheCommand {
    Read {
        entry: CacheEntry,
        reply: mpsc::Sender<Option<Vec<u8>>>,
    },
    Write {
        entry: CacheEntry,
        bytes: Vec<u8>,
        reply: mpsc::Sender<()>,
    },
}

impl Merge for CacheCommand {
    type Key = ();

    fn effect(&self) -> MergeEffect<()> {
        MergeEffect::Appends
    }
}

#[derive(Default)]
struct CacheActor {
    entries: HashMap<CacheEntry, Vec<u8>>,
}

impl Actor for CacheActor {
    type Input = CacheCommand;
    type Error = Infallible;

    fn handle(&mut self, command: CacheCommand) -> Result<Flow, Infallible> {
        match command {
            CacheCommand::Read { entry, reply } => {
                drop(reply.send(self.entries.get(&entry).cloned()));
            }
            CacheCommand::Write {
                entry,
                bytes,
                reply,
            } => {
                drop(self.entries.insert(entry, bytes));
                match reply.send(()) {
                    Ok(()) | Err(mpsc::SendError(())) => {}
                }
            }
        }
        Ok(Flow::Continue)
    }
}

struct MemoryCacheStore {
    commands: Option<Sender<CacheCommand>>,
    spawned: Spawned<CacheActor>,
}

impl MemoryCacheStore {
    fn start() -> Result<Self, SpawnError<Infallible>> {
        let (commands, inbox) = mailbox();
        let spawned = spawn_background("test-memory-cache", inbox, || Ok(CacheActor::default()))?;
        Ok(Self {
            commands: Some(commands),
            spawned,
        })
    }

    fn send(&self, command: CacheCommand) -> Result<(), MemoryStoreError> {
        self.commands
            .as_ref()
            .ok_or(MemoryStoreError::Closed)?
            .deliver(command)
            .map_err(|Closed| MemoryStoreError::Closed)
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
            .map_err(|mpsc::RecvError| MemoryStoreError::Closed)
    }
}

fn run_noticing_cache_store(app: App) -> TestResult<Option<CacheStorage>> {
    let window_surface = issued_surface_id(0)?;
    let (sent, received) = mpsc::channel();
    let (log, logged_requests) = mpsc::channel();
    let scenario = Scenario::Scripted {
        backend: Some(TestBackend::noticing_cache_store(sent)),
        host: host([]),
        offered: BTreeSet::new(),
        script: Box::new(move |wire| {
            wire.event(closed(window_surface))?;
            wire.finish()
        }),
        log,
    };
    let mut scenario = Some(scenario);
    run::<StandIn>(app, Store::default(), |registered| {
        drop(registered);
        scenario.take().unwrap_or(Scenario::Unreachable)
    })?;
    drop(logged_requests);
    Ok(received.recv()?)
}

#[test]
fn an_app_cache_store_reaches_the_renderer_setup_and_reads_and_writes_entries() -> TestResult {
    let store = Arc::new(MemoryCacheStore::start()?);
    let initial = CacheStorage::new(Arc::clone(&store));
    initial
        .slot(CacheEntry::PipelineCache)
        .replace(b"prior-pipelines")?;

    let mut app = App::new()
        .facts(lavashell_test_fixtures::facts())
        .cache_store(Arc::clone(&store));
    app.window(Window::new("window", "test.app"), |_ui| {})?;

    let storage = run_noticing_cache_store(app)?
        .ok_or(TestError::Missing("cache storage on renderer setup"))?;
    assert_eq!(
        storage.slot(CacheEntry::PipelineCache).read()?,
        Some(b"prior-pipelines".to_vec())
    );
    storage
        .slot(CacheEntry::PipelineCache)
        .replace(b"updated-pipelines")?;
    storage
        .slot(CacheEntry::ShaderCalibration)
        .replace(b"measured-calibration")?;

    let persisted = CacheStorage::new(store);
    assert_eq!(
        persisted.slot(CacheEntry::PipelineCache).read()?,
        Some(b"updated-pipelines".to_vec())
    );
    assert_eq!(
        persisted.slot(CacheEntry::ShaderCalibration).read()?,
        Some(b"measured-calibration".to_vec())
    );
    Ok(())
}

#[test]
fn an_app_without_a_cache_store_gives_the_renderer_setup_none() -> TestResult {
    let mut app = App::new().facts(lavashell_test_fixtures::facts());
    app.window(Window::new("window", "test.app"), |_ui| {})?;
    assert!(run_noticing_cache_store(app)?.is_none());
    Ok(())
}
