// SPDX-License-Identifier: GPL-3.0-only
use super::{CacheDefect, CacheEntry, CacheError, CacheSlot};
use crate::test_cache_store::{MemoryCacheStore, MemoryStoreError};
use lavashell_error_chain::message_chain;
use lavashell_error_chain::next_step::{NamesNextStep, NextStep};

#[derive(Debug, thiserror::Error)]
enum TestError {
    #[error(transparent)]
    Cache(#[from] CacheError),
    #[error(transparent)]
    Store(#[from] MemoryStoreError),
    #[error("the sealed entry was missing from the store")]
    MissingSealedBytes,
}

fn defect_of(slot: &CacheSlot) -> Option<CacheDefect> {
    match slot.read() {
        Err(CacheError::Corrupted { defect, .. }) => Some(defect),
        _ => None,
    }
}

fn slot_holding(stored: &[u8]) -> Result<CacheSlot, TestError> {
    let store = MemoryCacheStore::shared();
    store.set_raw(CacheEntry::PipelineCache, stored.to_vec())?;
    Ok(store.storage().slot(CacheEntry::PipelineCache))
}

fn sealed(body: &[u8]) -> Result<Vec<u8>, TestError> {
    let store = MemoryCacheStore::shared();
    let slot = store.storage().slot(CacheEntry::PipelineCache);
    slot.replace(body)?;
    store
        .raw(CacheEntry::PipelineCache)?
        .ok_or(TestError::MissingSealedBytes)
}

#[test]
fn bytes_replaced_into_a_cache_slot_read_back_unchanged() -> Result<(), TestError> {
    let store = MemoryCacheStore::shared();
    let slot = store.storage().slot(CacheEntry::PipelineCache);
    assert_eq!(slot.read()?, None);
    slot.replace(&[1, 2, 3])?;
    slot.replace(&[4, 5])?;
    assert_eq!(slot.read()?, Some(vec![4, 5]));
    slot.replace(&[])?;
    assert_eq!(slot.read()?, Some(vec![]));
    Ok(())
}

#[test]
fn a_cache_entry_with_any_single_bit_flipped_is_read_as_corrupted() -> Result<(), TestError> {
    let stored = sealed(&[0x5A; 12])?;
    for byte in 0..stored.len() {
        for bit in 0..8 {
            let mut flipped = stored.clone();
            if let Some(changed) = flipped.get_mut(byte) {
                *changed ^= 1 << bit;
            }
            let slot = slot_holding(&flipped)?;
            assert!(
                defect_of(&slot).is_some(),
                "bit {bit} of byte {byte} flipped"
            );
        }
    }
    Ok(())
}

#[test]
fn a_cache_entry_with_a_flipped_body_bit_fails_its_checksum() -> Result<(), TestError> {
    let mut stored = sealed(&[1, 2, 3, 4])?;
    if let Some(last) = stored.last_mut() {
        *last ^= 1;
    }
    let slot = slot_holding(&stored)?;
    assert!(matches!(
        defect_of(&slot),
        Some(CacheDefect::ChecksumMismatch { .. })
    ));
    Ok(())
}

#[test]
fn every_cut_short_cache_entry_is_read_as_corrupted() -> Result<(), TestError> {
    let stored = sealed(&[7; 9])?;
    for kept in 0..stored.len() {
        let slot = slot_holding(stored.get(..kept).unwrap_or_default())?;
        assert!(defect_of(&slot).is_some(), "{kept} bytes kept");
    }
    Ok(())
}

#[test]
fn a_cache_entry_cut_inside_its_header_or_body_names_where_it_ends() -> Result<(), TestError> {
    let stored = sealed(&[7; 9])?;
    let empty = slot_holding(&[])?;
    assert_eq!(defect_of(&empty), Some(CacheDefect::TruncatedHeader));
    let without_last_byte = stored.split_last().map_or(&[][..], |(_, kept)| kept);
    let body_cut = slot_holding(without_last_byte)?;
    assert_eq!(
        defect_of(&body_cut),
        Some(CacheDefect::BodyLengthMismatch {
            declared: 9,
            found: 8
        })
    );
    Ok(())
}

#[test]
fn a_cache_entry_of_bytes_written_without_a_header_is_read_as_corrupted() -> Result<(), TestError> {
    let slot = slot_holding(b"a pipeline cache written without a header")?;
    assert_eq!(defect_of(&slot), Some(CacheDefect::UnknownSignature));
    Ok(())
}

#[test]
fn a_cache_entry_with_an_unsupported_version_is_read_as_corrupted() -> Result<(), TestError> {
    let mut stored = sealed(&[1, 2])?;
    if let Some(version) = stored.get_mut(8..12) {
        version.copy_from_slice(&2_u32.to_le_bytes());
    }
    let slot = slot_holding(&stored)?;
    assert_eq!(
        defect_of(&slot),
        Some(CacheDefect::UnsupportedVersion { found: 2 })
    );
    Ok(())
}

#[test]
fn a_corrupted_cache_entry_asks_for_nothing_because_the_app_rebuilds_it() -> Result<(), TestError> {
    let slot = slot_holding(b"a pipeline cache written without a header")?;
    let next_step = slot.read().err().map(|failure| failure.next_step());
    assert_eq!(next_step, Some(NextStep::LetTheAppRebuildTheCache));
    Ok(())
}

#[test]
fn store_read_and_write_failures_preserve_the_cause_chain_and_next_step() -> Result<(), TestError> {
    let store = MemoryCacheStore::shared();
    let slot = store.storage().slot(CacheEntry::PipelineCache);

    store.set_fail_reads(true)?;
    let read_failure = slot.read();
    assert!(matches!(
        &read_failure,
        Err(CacheError::Read {
            entry: CacheEntry::PipelineCache,
            ..
        })
    ));
    if let Err(failure) = read_failure {
        assert_eq!(failure.next_step(), NextStep::CheckCacheStorage);
        assert_eq!(
            message_chain(&failure),
            "cannot read the pipeline-cache cache entry: memory cache store failed: storage \
             unavailable"
        );
    }

    store.set_fail_writes(true)?;
    let write_failure = slot.replace(&[1]);
    assert!(matches!(
        &write_failure,
        Err(CacheError::Write {
            entry: CacheEntry::PipelineCache,
            ..
        })
    ));
    if let Err(failure) = write_failure {
        assert_eq!(failure.next_step(), NextStep::CheckCacheStorage);
        assert_eq!(
            message_chain(&failure),
            "cannot write the pipeline-cache cache entry: memory cache store failed: storage \
             unavailable"
        );
    }
    Ok(())
}

#[test]
fn each_cache_entry_has_a_distinct_stable_name() {
    assert_eq!(CacheEntry::PipelineCache.name(), "pipeline-cache");
    assert_eq!(CacheEntry::ShaderCalibration.name(), "shader-calibration");
    assert_eq!(CacheEntry::DrawnPipelines.name(), "drawn-pipelines");
    assert_ne!(
        CacheEntry::PipelineCache.name(),
        CacheEntry::ShaderCalibration.name()
    );
    assert_ne!(
        CacheEntry::PipelineCache.name(),
        CacheEntry::DrawnPipelines.name()
    );
    assert_ne!(
        CacheEntry::ShaderCalibration.name(),
        CacheEntry::DrawnPipelines.name()
    );
}
