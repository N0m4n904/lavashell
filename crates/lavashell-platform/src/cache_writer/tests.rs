// SPDX-License-Identifier: GPL-3.0-only
use super::{CacheOutlet, CacheWriter};
use crate::test_cache_store::{MemoryCacheStore, MemoryStoreError};
use crate::{CacheEntry, CacheError, CacheSlot};
use lavashell_actor::{ActorHome, Closed, JoinAttempt, JoinError, SpawnError};
use std::convert::Infallible;
use std::sync::mpsc::{self, Receiver};

#[derive(Debug, thiserror::Error)]
enum TestError {
    #[error(transparent)]
    Cache(#[from] CacheError),
    #[error(transparent)]
    Store(#[from] MemoryStoreError),
    #[error(transparent)]
    Start(#[from] SpawnError<Infallible>),
    #[error("the thread that writes the cache entry has stopped")]
    Stopped(#[from] Closed),
    #[error("the writer stopped before it reported a failed write")]
    NoFailureReported(#[from] mpsc::RecvError),
    #[error("the started cache writer exposed no outlet")]
    MissingOutlet,
}

fn writer_reporting_failures(
    slot: &CacheSlot,
    stored: Option<Vec<u8>>,
) -> Result<(CacheWriter, CacheOutlet, Receiver<CacheError>), TestError> {
    let (failed, failures) = mpsc::channel();
    let writer =
        CacheWriter::start_on(&ActorHome::Threads, slot.clone(), stored, move |failure| {
            if let Err(mpsc::SendError(unsent)) = failed.send(failure) {
                drop(unsent);
            }
        })?;
    let outlet = writer.outlet().ok_or(TestError::MissingOutlet)?;
    Ok((writer, outlet, failures))
}

fn stop_and_wait(writer: &mut CacheWriter) -> JoinAttempt<Result<(), JoinError<Infallible>>> {
    writer.request_stop();
    loop {
        match writer.try_join() {
            JoinAttempt::Running => writer.wait_until_joinable(),
            ended => return ended,
        }
    }
}

#[test]
fn a_stopped_writer_leaves_the_latest_of_several_replacements_stored() -> Result<(), TestError> {
    let store = MemoryCacheStore::shared();
    let slot = store.storage().slot(CacheEntry::PipelineCache);
    let (mut writer, outlet, failures) = writer_reporting_failures(&slot, None)?;
    for bytes in [vec![1], vec![2, 2], vec![3, 3, 3]] {
        outlet.writer().push(bytes)?;
    }
    assert_eq!(outlet.latest_bytes(), Some(vec![3, 3, 3]));
    assert!(matches!(
        stop_and_wait(&mut writer),
        JoinAttempt::Ended(Ok(()))
    ));
    assert_eq!(slot.read()?, Some(vec![3, 3, 3]));
    assert_eq!(failures.iter().count(), 0);
    Ok(())
}

#[test]
fn a_writer_leaves_the_store_alone_when_it_already_holds_the_bytes() -> Result<(), TestError> {
    let store = MemoryCacheStore::shared();
    let slot = store.storage().slot(CacheEntry::PipelineCache);
    slot.replace(&[1, 2])?;
    let writes_before = store.write_count()?;
    let (mut unchanged_writer, unchanged_outlet, unchanged_failures) =
        writer_reporting_failures(&slot, Some(vec![1, 2]))?;
    assert_eq!(unchanged_outlet.latest_bytes(), Some(vec![1, 2]));
    unchanged_outlet.writer().push(vec![1, 2])?;
    assert!(matches!(
        stop_and_wait(&mut unchanged_writer),
        JoinAttempt::Ended(Ok(()))
    ));
    assert_eq!(store.write_count()?, writes_before);
    let (mut changing_writer, changing_outlet, changing_failures) =
        writer_reporting_failures(&slot, Some(vec![1, 2]))?;
    changing_outlet.writer().push(vec![3])?;
    assert_eq!(changing_outlet.latest_bytes(), Some(vec![3]));
    assert!(matches!(
        stop_and_wait(&mut changing_writer),
        JoinAttempt::Ended(Ok(()))
    ));
    assert_eq!(store.write_count()?, writes_before + 1);
    assert_eq!(slot.read()?, Some(vec![3]));
    assert_eq!(
        unchanged_failures.iter().count() + changing_failures.iter().count(),
        0
    );
    Ok(())
}

#[test]
fn a_writer_reports_a_failed_write_and_writes_the_bytes_again_when_it_stops()
-> Result<(), TestError> {
    let store = MemoryCacheStore::shared();
    store.set_fail_writes(true)?;
    let slot = store.storage().slot(CacheEntry::PipelineCache);
    let (mut writer, outlet, failures) = writer_reporting_failures(&slot, None)?;
    outlet.writer().push(vec![4, 5])?;
    let first_failure = failures.recv()?;
    assert_eq!(outlet.latest_bytes(), Some(vec![4, 5]));
    store.set_fail_writes(false)?;
    assert!(matches!(
        stop_and_wait(&mut writer),
        JoinAttempt::Ended(Ok(()))
    ));
    assert_eq!(slot.read()?, Some(vec![4, 5]));
    assert!(matches!(first_failure, CacheError::Write { .. }));
    assert_eq!(failures.iter().count(), 0);
    Ok(())
}

#[test]
fn a_replacement_before_stop_supersedes_an_earlier_failed_write() -> Result<(), TestError> {
    let store = MemoryCacheStore::shared();
    store.set_fail_writes(true)?;
    let slot = store.storage().slot(CacheEntry::PipelineCache);
    let (mut writer, outlet, failures) = writer_reporting_failures(&slot, None)?;
    outlet.writer().push(vec![4, 5])?;
    let first_failure = failures.recv()?;
    store.set_fail_writes(false)?;
    outlet.writer().push(vec![6, 7])?;
    assert_eq!(outlet.latest_bytes(), Some(vec![6, 7]));
    assert!(matches!(
        stop_and_wait(&mut writer),
        JoinAttempt::Ended(Ok(()))
    ));
    assert_eq!(slot.read()?, Some(vec![6, 7]));
    assert!(matches!(first_failure, CacheError::Write { .. }));
    assert_eq!(failures.iter().count(), 0);
    Ok(())
}

#[test]
fn requesting_stop_drains_the_replacement_without_joining_in_drop() -> Result<(), TestError> {
    let store = MemoryCacheStore::shared();
    let slot = store.storage().slot(CacheEntry::PipelineCache);
    let (mut writer, outlet, failures) = writer_reporting_failures(&slot, None)?;
    outlet.writer().push(vec![6])?;
    writer.request_stop();
    writer.wait_until_joinable();
    assert!(matches!(writer.try_join(), JoinAttempt::Ended(Ok(()))));
    drop(writer);
    assert!(failures.recv().is_err());
    assert_eq!(slot.read()?, Some(vec![6]));
    Ok(())
}

#[test]
fn writers_of_two_entries_in_one_store_each_leave_their_own_bytes() -> Result<(), TestError> {
    let store = MemoryCacheStore::shared();
    let storage = store.storage();
    let pipelines = storage.slot(CacheEntry::PipelineCache);
    let calibration = storage.slot(CacheEntry::ShaderCalibration);
    let (mut pipeline_writer, pipeline_outlet, pipeline_failures) =
        writer_reporting_failures(&pipelines, None)?;
    let (mut calibration_writer, calibration_outlet, calibration_failures) =
        writer_reporting_failures(&calibration, None)?;
    pipeline_outlet.writer().push(vec![7; 9])?;
    calibration_outlet.writer().push(vec![4, 2])?;
    assert!(matches!(
        stop_and_wait(&mut pipeline_writer),
        JoinAttempt::Ended(Ok(()))
    ));
    assert!(matches!(
        stop_and_wait(&mut calibration_writer),
        JoinAttempt::Ended(Ok(()))
    ));
    assert_eq!(pipelines.read()?, Some(vec![7; 9]));
    assert_eq!(calibration.read()?, Some(vec![4, 2]));
    assert_eq!(
        pipeline_failures.iter().count() + calibration_failures.iter().count(),
        0
    );
    Ok(())
}
