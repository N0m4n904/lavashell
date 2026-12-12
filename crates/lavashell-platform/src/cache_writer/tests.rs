// SPDX-License-Identifier: GPL-3.0-only
use super::{CacheWriter, CacheWriterStopped};
use crate::test_cache_store::{MemoryCacheStore, MemoryStoreError};
use crate::{CacheEntry, CacheError, CacheSlot};
use lavashell_actor::{JoinError, SpawnError};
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
    #[error(transparent)]
    Stopped(#[from] CacheWriterStopped),
    #[error(transparent)]
    Stop(#[from] JoinError<Infallible>),
    #[error("the writer stopped before it reported a failed write")]
    NoFailureReported(#[from] mpsc::RecvError),
}

fn writer_reporting_failures(
    slot: &CacheSlot,
    stored: Option<Vec<u8>>,
) -> Result<(CacheWriter, Receiver<CacheError>), TestError> {
    let (failed, failures) = mpsc::channel();
    let writer = CacheWriter::start(slot.clone(), stored, move |failure| {
        let _test_gone_needs_no_failure = failed.send(failure);
    })?;
    Ok((writer, failures))
}

#[test]
fn a_stopped_writer_leaves_the_latest_of_several_replacements_stored() -> Result<(), TestError> {
    let store = MemoryCacheStore::shared();
    let slot = store.storage().slot(CacheEntry::PipelineCache);
    let (mut writer, failures) = writer_reporting_failures(&slot, None)?;
    for bytes in [vec![1], vec![2, 2], vec![3, 3, 3]] {
        writer.replace(bytes)?;
    }
    writer.stop()?;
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
    let (mut unchanged_writer, unchanged_failures) =
        writer_reporting_failures(&slot, Some(vec![1, 2]))?;
    unchanged_writer.replace(vec![1, 2])?;
    unchanged_writer.stop()?;
    assert_eq!(store.write_count()?, writes_before);
    let (mut changing_writer, changing_failures) =
        writer_reporting_failures(&slot, Some(vec![1, 2]))?;
    changing_writer.replace(vec![3])?;
    changing_writer.stop()?;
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
    let (mut writer, failures) = writer_reporting_failures(&slot, None)?;
    writer.replace(vec![4, 5])?;
    let first_failure = failures.recv()?;
    store.set_fail_writes(false)?;
    writer.stop()?;
    assert_eq!(slot.read()?, Some(vec![4, 5]));
    assert!(matches!(first_failure, CacheError::Write { .. }));
    assert_eq!(failures.iter().count(), 0);
    Ok(())
}

#[test]
fn a_last_write_that_fails_at_stop_is_tried_and_reported_once() -> Result<(), TestError> {
    let store = MemoryCacheStore::shared();
    store.set_fail_writes(true)?;
    let slot = store.storage().slot(CacheEntry::PipelineCache);
    let (mut writer, failures) = writer_reporting_failures(&slot, None)?;
    writer.replace_and_stop(vec![6, 7])?;
    let reported: Vec<_> = failures.iter().collect();
    assert!(matches!(reported.as_slice(), [CacheError::Write { .. }]));
    Ok(())
}

#[test]
fn a_last_write_given_at_stop_supersedes_an_earlier_failed_write() -> Result<(), TestError> {
    let store = MemoryCacheStore::shared();
    store.set_fail_writes(true)?;
    let slot = store.storage().slot(CacheEntry::PipelineCache);
    let (mut writer, failures) = writer_reporting_failures(&slot, None)?;
    writer.replace(vec![4, 5])?;
    let first_failure = failures.recv()?;
    store.set_fail_writes(false)?;
    writer.replace_and_stop(vec![6, 7])?;
    assert_eq!(slot.read()?, Some(vec![6, 7]));
    assert!(matches!(first_failure, CacheError::Write { .. }));
    assert_eq!(failures.iter().count(), 0);
    Ok(())
}

#[test]
fn a_dropped_writer_finishes_its_replacement_before_the_drop_returns() -> Result<(), TestError> {
    let store = MemoryCacheStore::shared();
    let slot = store.storage().slot(CacheEntry::PipelineCache);
    let (writer, _failures) = writer_reporting_failures(&slot, None)?;
    writer.replace(vec![6])?;
    drop(writer);
    assert_eq!(slot.read()?, Some(vec![6]));
    Ok(())
}

#[test]
fn writers_of_two_entries_in_one_store_each_leave_their_own_bytes() -> Result<(), TestError> {
    let store = MemoryCacheStore::shared();
    let storage = store.storage();
    let pipelines = storage.slot(CacheEntry::PipelineCache);
    let calibration = storage.slot(CacheEntry::ShaderCalibration);
    let (mut pipeline_writer, pipeline_failures) = writer_reporting_failures(&pipelines, None)?;
    let (mut calibration_writer, calibration_failures) =
        writer_reporting_failures(&calibration, None)?;
    pipeline_writer.replace(vec![7; 9])?;
    calibration_writer.replace(vec![4, 2])?;
    pipeline_writer.stop()?;
    calibration_writer.stop()?;
    assert_eq!(pipelines.read()?, Some(vec![7; 9]));
    assert_eq!(calibration.read()?, Some(vec![4, 2]));
    assert_eq!(
        pipeline_failures.iter().count() + calibration_failures.iter().count(),
        0
    );
    Ok(())
}

#[test]
fn deferred_replacement_runs_on_the_writer_thread_and_falls_back_to_unwritten_on_none()
-> Result<(), TestError> {
    let store = MemoryCacheStore::shared();
    let slot = store.storage().slot(CacheEntry::PipelineCache);
    let caller_thread = std::thread::current().id();
    let (mut writer, failures) = writer_reporting_failures(&slot, None)?;
    writer.replace_from(move || {
        assert_ne!(std::thread::current().id(), caller_thread);
        Some(vec![9, 8, 7])
    })?;
    writer.stop()?;
    assert_eq!(slot.read()?, Some(vec![9, 8, 7]));
    assert_eq!(failures.iter().count(), 0);

    store.set_fail_writes(true)?;
    let (mut retrying, retrying_failures) = writer_reporting_failures(&slot, None)?;
    retrying.replace_from(|| Some(vec![5, 4]))?;
    assert!(matches!(
        retrying_failures.recv()?,
        CacheError::Write { .. }
    ));
    store.set_fail_writes(false)?;
    retrying.replace_from_and_stop(|| None)?;
    assert_eq!(slot.read()?, Some(vec![5, 4]));
    assert_eq!(retrying_failures.iter().count(), 0);

    let (mut final_writer, final_failures) = writer_reporting_failures(&slot, None)?;
    final_writer.replace_from_and_stop(|| Some(vec![1, 2, 3]))?;
    assert_eq!(slot.read()?, Some(vec![1, 2, 3]));
    assert_eq!(final_failures.iter().count(), 0);
    Ok(())
}
