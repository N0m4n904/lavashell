// SPDX-License-Identifier: GPL-3.0-only
use super::warn_of_failed_write;
use crate::HeadlessPresentation;
use crate::state::RendererState;
use crate::state::tests::{
    RecordedEvents, RecordingControl, attach_recording, frame, registered, scene, setup, surface,
};
use crate::test_cache_store::MemoryCacheStore;
use crate::test_error::TestError;
use lavashell_core::prelude::{
    DpExt, Image, ImageFit, PixelFormat, PixelSize, Rect, SceneSnapshot,
};
use lavashell_core::scene::tree::{Content, ImageLeaf};
use lavashell_core::surface::SurfaceState;
use lavashell_platform::{
    CacheEntry, CacheError, CacheSlot, CacheStorage, CacheWriter, RendererSetup, SurfaceRenderer,
};
use lavashell_test_fixtures::tree_of_leaves;
use std::sync::Arc;
use std::sync::mpsc::{self, Receiver};

fn started(setup: &RendererSetup) -> Result<RendererState<RecordingControl>, TestError> {
    let mut state =
        RendererState::new(&HeadlessPresentation::with_surfaces(), &registered(), setup)?;
    attach_recording(&mut state, &RecordedEvents::default())?;
    Ok(state)
}

fn draw_frame_of(
    state: &mut RendererState<RecordingControl>,
    snapshot: &SceneSnapshot,
) -> Result<(), TestError> {
    let _drawn = state.draw(surface()?, frame(1, &SurfaceState::default()), snapshot)?;
    Ok(())
}

fn draw_one_frame(state: &mut RendererState<RecordingControl>) -> Result<(), TestError> {
    draw_frame_of(state, &scene()?)
}

fn draw_until_specialized_adopted(
    state: &mut RendererState<RecordingControl>,
) -> Result<(), TestError> {
    let after_first = persisted_cache(state)?.cache.pipelines_built();
    while persisted_cache(state)?.cache.pipelines_built() == after_first {
        draw_one_frame(state)?;
    }
    Ok(())
}

fn image_scene() -> Result<SceneSnapshot, TestError> {
    let image = Image::from_pixels(
        [u8::MAX; 4],
        PixelSize::new(1, 1),
        PixelFormat::StraightSrgbRgba8,
    )?;
    let whole = Rect::new(0.dp(), 0.dp(), 10.dp(), 10.dp());
    let shown = ImageLeaf::fitted(image, whole, ImageFit::Stretch, whole.size());
    Ok(tree_of_leaves([Content::Image(shown)])?.snapshot())
}

fn written_cache(
    store: &MemoryCacheStore,
    slot: &CacheSlot,
) -> Result<(Vec<u8>, usize), TestError> {
    let bytes = slot
        .read()?
        .ok_or(TestError::Missing("a written pipeline cache"))?;
    Ok((bytes, store.write_count()?))
}

fn persisted_cache(
    state: &mut RendererState<RecordingControl>,
) -> Result<&mut super::PersistedPipelineCache, TestError> {
    (state.pipeline_cache.as_mut()).ok_or(TestError::Missing("a persisted pipeline cache"))
}

fn finish_handed_writes(
    state: &mut RendererState<RecordingControl>,
    slot: &CacheSlot,
) -> Result<(), TestError> {
    let persisted = persisted_cache(state)?;
    persisted.writer.stop()?;
    persisted.writer = CacheWriter::start(slot.clone(), slot.read()?, warn_of_failed_write)?;
    Ok(())
}

fn report_failed_writes(
    state: &mut RendererState<RecordingControl>,
    slot: &CacheSlot,
) -> Result<Receiver<CacheError>, TestError> {
    let (failed, failures) = mpsc::channel();
    persisted_cache(state)?.writer = CacheWriter::start(slot.clone(), None, move |failure| {
        if let Err(unsent) = failed.send(failure) {
            drop(unsent);
        }
    })?;
    Ok(failures)
}

fn pipelines_handed_to_writer(
    state: &mut RendererState<RecordingControl>,
) -> Result<u64, TestError> {
    Ok(persisted_cache(state)?.pipelines_at_last_attempt)
}

fn setup_with(cache: &CacheStorage) -> RendererSetup {
    RendererSetup {
        cache_store: Some(cache.clone()),
        ..setup()
    }
}

fn pipeline_cache_of(cache: &CacheStorage) -> CacheSlot {
    cache.slot(CacheEntry::PipelineCache)
}

#[test]
fn a_frame_that_builds_pipelines_writes_the_cache_entry_while_the_renderer_runs()
-> Result<(), TestError> {
    let store = MemoryCacheStore::shared();
    let cache = store.storage();
    let slot = pipeline_cache_of(&cache);
    let mut state = started(&setup_with(&cache))?;
    let cache_uuid = state.gpu.device().physical_device().pipeline_cache_uuid();
    draw_one_frame(&mut state)?;
    draw_until_specialized_adopted(&mut state)?;
    finish_handed_writes(&mut state, &slot)?;
    let (written, writes_after_first) = written_cache(&store, &slot)?;
    assert_eq!(written.get(16..32), Some(cache_uuid.as_slice()));
    draw_one_frame(&mut state)?;
    finish_handed_writes(&mut state, &slot)?;
    let (unchanged, writes_after_same_frame) = written_cache(&store, &slot)?;
    assert_eq!(writes_after_same_frame, writes_after_first);
    assert_eq!(unchanged, written);
    drop(state);
    Ok(())
}

#[test]
fn a_renderer_that_builds_no_pipeline_writes_no_cache_entry() -> Result<(), TestError> {
    let store = MemoryCacheStore::shared();
    let cache = store.storage();
    let slot = pipeline_cache_of(&cache);
    drop(started(&setup_with(&cache))?);
    assert_eq!(slot.read()?, None);
    Ok(())
}

#[test]
fn a_renderer_started_over_the_cache_entry_of_an_earlier_renderer_keeps_a_cache_of_its_device()
-> Result<(), TestError> {
    let store = MemoryCacheStore::shared();
    let cache = store.storage();
    let slot = pipeline_cache_of(&cache);
    let mut first = started(&setup_with(&cache))?;
    let cache_uuid = first.gpu.device().physical_device().pipeline_cache_uuid();
    draw_one_frame(&mut first)?;
    drop(first);
    let mut second = started(&setup_with(&cache))?;
    draw_one_frame(&mut second)?;
    drop(second);
    let (written, _writes) = written_cache(&store, &slot)?;
    assert_eq!(written.get(16..32), Some(cache_uuid.as_slice()));
    Ok(())
}

fn assert_started_over(
    store: &Arc<MemoryCacheStore>,
    cache: &CacheStorage,
) -> Result<(), TestError> {
    let slot = pipeline_cache_of(cache);
    let mut state = started(&setup_with(cache))?;
    let cache_uuid = state.gpu.device().physical_device().pipeline_cache_uuid();
    draw_one_frame(&mut state)?;
    drop(state);
    let (written, _writes) = written_cache(store, &slot)?;
    assert_eq!(written.get(16..32), Some(cache_uuid.as_slice()));
    Ok(())
}

#[test]
fn a_renderer_starts_over_a_pipeline_cache_entry_that_holds_no_cache() -> Result<(), TestError> {
    let store = MemoryCacheStore::shared();
    let cache = store.storage();
    let slot = pipeline_cache_of(&cache);
    slot.replace(b"no pipeline cache")?;
    assert_started_over(&store, &cache)
}

#[test]
fn a_renderer_starts_over_a_corrupted_pipeline_cache_entry() -> Result<(), TestError> {
    let store = MemoryCacheStore::shared();
    let cache = store.storage();
    let slot = pipeline_cache_of(&cache);
    store.set_raw(CacheEntry::PipelineCache, b"no pipeline cache".to_vec())?;
    assert!(matches!(slot.read(), Err(CacheError::Corrupted { .. })));
    assert_started_over(&store, &cache)
}

#[test]
fn after_a_failed_cache_write_only_a_frame_that_builds_a_pipeline_writes_the_cache_entry()
-> Result<(), TestError> {
    let store = MemoryCacheStore::shared();
    store.set_blocked(true)?;
    let cache = store.storage();
    let slot = pipeline_cache_of(&cache);
    let mut state = started(&setup_with(&cache))?;
    let failures = report_failed_writes(&mut state, &slot)?;
    let cache_uuid = state.gpu.device().physical_device().pipeline_cache_uuid();
    draw_one_frame(&mut state)?;
    assert!(matches!(failures.recv()?, CacheError::Write { .. }));
    draw_until_specialized_adopted(&mut state)?;
    assert!(matches!(failures.recv()?, CacheError::Write { .. }));
    assert!(slot.read().is_err());
    store.set_blocked(false)?;
    let handed_before_the_same_frame = pipelines_handed_to_writer(&mut state)?;
    draw_one_frame(&mut state)?;
    assert_eq!(
        pipelines_handed_to_writer(&mut state)?,
        handed_before_the_same_frame
    );
    assert_eq!(slot.read()?, None);
    draw_frame_of(&mut state, &image_scene()?)?;
    assert!(pipelines_handed_to_writer(&mut state)? > handed_before_the_same_frame);
    finish_handed_writes(&mut state, &slot)?;
    let (written, _writes) = written_cache(&store, &slot)?;
    assert_eq!(written.get(16..32), Some(cache_uuid.as_slice()));
    drop(state);
    assert_eq!(failures.iter().count(), 0);
    Ok(())
}

#[test]
fn a_renderer_that_failed_to_write_the_cache_writes_it_when_it_stops() -> Result<(), TestError> {
    let store = MemoryCacheStore::shared();
    store.set_blocked(true)?;
    let cache = store.storage();
    let slot = pipeline_cache_of(&cache);
    let mut state = started(&setup_with(&cache))?;
    let failures = report_failed_writes(&mut state, &slot)?;
    let cache_uuid = state.gpu.device().physical_device().pipeline_cache_uuid();
    draw_one_frame(&mut state)?;
    assert!(matches!(failures.recv()?, CacheError::Write { .. }));
    assert!(slot.read().is_err());
    store.set_blocked(false)?;
    drop(state);
    assert_eq!(failures.iter().count(), 0);
    let (written, _writes) = written_cache(&store, &slot)?;
    assert_eq!(written.get(16..32), Some(cache_uuid.as_slice()));
    Ok(())
}
