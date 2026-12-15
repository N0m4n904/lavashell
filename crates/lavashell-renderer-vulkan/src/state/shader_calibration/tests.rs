// SPDX-License-Identifier: GPL-3.0-only
use super::StoredShaderCalibration;
use crate::state::tests::{setup, stop_cache_writer};
use crate::test_cache_store::MemoryCacheStore;
use crate::test_error::TestError;
use lavashell_actor::{ActorHome, JoinAttempt};
use lavashell_platform::{CacheEntry, CacheSlot, CacheStorage, CacheWriter, RendererSetup};
use lavashell_vulkan::OfferedShaderCalibration;

fn calibration_store() -> Result<CacheStorage, TestError> {
    Ok(MemoryCacheStore::shared()?.storage())
}

fn offered_from(
    cache: &CacheStorage,
) -> Result<(StoredShaderCalibration, OfferedShaderCalibration), TestError> {
    let loaded = StoredShaderCalibration::load(&RendererSetup {
        cache_store: Some(cache.clone()),
        ..setup()
    })
    .ok_or(TestError::Missing("a loaded shader calibration"))?;
    let mut offered = OfferedShaderCalibration::default();
    loaded.stored.offer(&mut offered);
    Ok((loaded.stored, offered))
}

fn start_writer(slot: &CacheSlot) -> Result<CacheWriter, TestError> {
    let stored = slot.read().ok().flatten();
    Ok(CacheWriter::start_on(
        &ActorHome::Threads,
        slot.clone(),
        stored,
        |failure| {
            drop(failure);
        },
    )?)
}

#[test]
fn a_stored_calibration_is_offered_to_the_draw_backend() -> Result<(), TestError> {
    let cache = calibration_store()?;
    let slot = cache.slot(CacheEntry::ShaderCalibration);
    slot.replace(b"an earlier calibration")?;
    let (stored, offered) = offered_from(&cache)?;
    drop(stored);
    assert_eq!(offered.stored(), Some(b"an earlier calibration".as_slice()));
    Ok(())
}

#[test]
fn a_missing_calibration_entry_offers_no_calibration() -> Result<(), TestError> {
    let cache = calibration_store()?;
    let (stored, offered) = offered_from(&cache)?;
    drop(stored);
    assert_eq!(offered.stored(), None);
    Ok(())
}

#[test]
fn a_calibration_measured_before_a_frame_replaces_the_stored_one() -> Result<(), TestError> {
    let cache = calibration_store()?;
    let slot = cache.slot(CacheEntry::ShaderCalibration);
    slot.replace(b"an earlier calibration")?;
    let mut writer = start_writer(&slot)?;
    let (stored, offered) = offered_from(&cache)?;
    let persisted = stored
        .open(&offered, writer.outlet().map(|outlet| outlet.writer()))
        .ok_or(TestError::Missing("a persisted shader calibration"))?;
    offered.measured().publish(b"a new calibration".to_vec());
    persisted.flush();
    assert_eq!(offered.measured().take(), None);
    drop(persisted);
    assert!(matches!(
        stop_cache_writer(&mut writer),
        JoinAttempt::Ended(Ok(()))
    ));
    assert_eq!(slot.read()?, Some(b"a new calibration".to_vec()));
    Ok(())
}

#[test]
fn a_calibration_measured_after_the_last_frame_is_written_when_the_renderer_stops()
-> Result<(), TestError> {
    let cache = calibration_store()?;
    let slot = cache.slot(CacheEntry::ShaderCalibration);
    let mut writer = start_writer(&slot)?;
    let (stored, offered) = offered_from(&cache)?;
    let persisted = stored
        .open(&offered, writer.outlet().map(|outlet| outlet.writer()))
        .ok_or(TestError::Missing("a persisted shader calibration"))?;
    offered.measured().publish(b"a new calibration".to_vec());
    drop(persisted);
    assert!(matches!(
        stop_cache_writer(&mut writer),
        JoinAttempt::Ended(Ok(()))
    ));
    assert_eq!(slot.read()?, Some(b"a new calibration".to_vec()));
    Ok(())
}

#[test]
fn a_renderer_that_measured_nothing_keeps_the_stored_calibration() -> Result<(), TestError> {
    let cache = calibration_store()?;
    let slot = cache.slot(CacheEntry::ShaderCalibration);
    slot.replace(b"an earlier calibration")?;
    let mut writer = start_writer(&slot)?;
    let (stored, offered) = offered_from(&cache)?;
    drop(stored.open(&offered, writer.outlet().map(|outlet| outlet.writer())));
    assert!(matches!(
        stop_cache_writer(&mut writer),
        JoinAttempt::Ended(Ok(()))
    ));
    assert_eq!(slot.read()?, Some(b"an earlier calibration".to_vec()));
    Ok(())
}
