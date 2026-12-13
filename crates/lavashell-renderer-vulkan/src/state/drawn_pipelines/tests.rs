// SPDX-License-Identifier: GPL-3.0-only
use super::StoredDrawnPipelines;
use crate::state::RendererState;
use crate::state::error::StartError;
use crate::state::tests::{
    RecordedEvents, RecordingControl, attach_recording, frame, registered, scene, setup, surface,
};
use crate::test_cache_store::MemoryCacheStore;
use crate::test_error::TestError;
use crate::{HeadlessPresentation, NoStreams};
use lavashell_core::prelude::{
    DpExt, Image, ImageFit, PixelFormat, PixelSize, Rect, SceneSnapshot,
};
use lavashell_core::scene::tree::{Content, ImageLeaf};
use lavashell_core::surface::SurfaceState;
use lavashell_platform::{
    CacheEntry, CacheSlot, CacheStorage, FrameOutcome, RendererSetup, RendererStart,
    SurfaceRenderer,
};
use lavashell_test_fixtures::tree_of_leaves;
use lavashell_vulkan::OfferedDrawnPipelines;

fn drawn_pipelines_slot() -> CacheSlot {
    MemoryCacheStore::shared()
        .storage()
        .slot(CacheEntry::DrawnPipelines)
}

fn offered_from(slot: &CacheSlot) -> (StoredDrawnPipelines, OfferedDrawnPipelines) {
    let stored = StoredDrawnPipelines::read(slot.clone());
    let mut offered = OfferedDrawnPipelines::default();
    stored.offer(&mut offered);
    (stored, offered)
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

fn started_without_probes(
    cache: &CacheStorage,
) -> Result<RendererState<RecordingControl>, TestError> {
    let setup = RendererSetup {
        cache_store: Some(cache.clone()),
        ..setup()
    };
    let mut state = RendererState::with_streams(
        &HeadlessPresentation::with_surfaces(),
        &registered(),
        &setup,
        RendererStart::ReplacingALostDevice,
        None,
        |_| Ok(NoStreams::default()),
    )
    .map_err(StartError::into_state)?;
    attach_recording(&mut state, &RecordedEvents::default())?;
    Ok(state)
}

fn draw_snapshot(
    state: &mut RendererState<RecordingControl>,
    sequence: u64,
    snapshot: &SceneSnapshot,
) -> Result<(), TestError> {
    let drawn = state.draw(
        surface()?,
        frame(sequence, &SurfaceState::default()),
        snapshot,
    )?;
    assert_eq!(drawn.outcome, FrameOutcome::Shown);
    Ok(())
}

#[test]
fn a_stored_manifest_is_offered_to_the_draw_backend() -> Result<(), TestError> {
    let slot = drawn_pipelines_slot();
    slot.replace(b"an earlier manifest")?;
    let (stored, offered) = offered_from(&slot);
    assert_eq!(
        stored.bytes.as_deref(),
        Some(b"an earlier manifest".as_slice())
    );
    assert_eq!(offered.stored(), Some(b"an earlier manifest".as_slice()));
    Ok(())
}

#[test]
fn a_missing_manifest_entry_offers_no_manifest() {
    let (stored, offered) = offered_from(&drawn_pipelines_slot());
    assert_eq!(stored.bytes, None);
    assert_eq!(offered.stored(), None);
}

#[test]
fn a_manifest_recorded_before_a_frame_replaces_the_stored_one() -> Result<(), TestError> {
    let slot = drawn_pipelines_slot();
    slot.replace(b"an earlier manifest")?;
    let (stored, offered) = offered_from(&slot);
    let persisted = stored
        .open(&offered)
        .ok_or(TestError::Missing("a persisted drawn pipelines manifest"))?;
    offered.recorded().publish(b"a new manifest".to_vec());
    persisted.flush();
    assert_eq!(offered.recorded().take(), None);
    drop(persisted);
    assert_eq!(slot.read()?, Some(b"a new manifest".to_vec()));
    Ok(())
}

#[test]
fn a_manifest_recorded_after_the_last_frame_is_written_when_the_renderer_stops()
-> Result<(), TestError> {
    let slot = drawn_pipelines_slot();
    let (stored, offered) = offered_from(&slot);
    let persisted = stored
        .open(&offered)
        .ok_or(TestError::Missing("a persisted drawn pipelines manifest"))?;
    offered.recorded().publish(b"a new manifest".to_vec());
    drop(persisted);
    assert_eq!(slot.read()?, Some(b"a new manifest".to_vec()));
    Ok(())
}

#[test]
fn a_renderer_that_recorded_nothing_keeps_the_stored_manifest() -> Result<(), TestError> {
    let slot = drawn_pipelines_slot();
    slot.replace(b"an earlier manifest")?;
    let (stored, offered) = offered_from(&slot);
    drop(stored.open(&offered));
    assert_eq!(slot.read()?, Some(b"an earlier manifest".to_vec()));
    Ok(())
}

#[test]
fn renderer_without_cache_store_does_not_wire_drawn_pipelines_persistence() -> Result<(), TestError>
{
    let state: RendererState<RecordingControl> = RendererState::new(
        &HeadlessPresentation::with_surfaces(),
        &registered(),
        &setup(),
    )?;
    assert!(state.drawn_pipelines.is_none());
    Ok(())
}

#[test]
fn renderer_persists_drawn_pipelines_and_reuses_manifest_across_restart() -> Result<(), TestError> {
    let store = MemoryCacheStore::shared();
    let cache = store.storage();
    let slot = cache.slot(CacheEntry::DrawnPipelines);
    let first_scene = scene()?;
    let second_scene = image_scene()?;

    let mut first = started_without_probes(&cache)?;
    draw_snapshot(&mut first, 1, &first_scene)?;
    draw_snapshot(&mut first, 2, &second_scene)?;
    drop(first);

    let persisted_manifest = slot
        .read()?
        .ok_or(TestError::Missing("persisted drawn pipelines manifest"))?;
    assert_ne!(persisted_manifest, Vec::new());

    let mut second = started_without_probes(&cache)?;
    draw_snapshot(&mut second, 1, &first_scene)?;
    draw_snapshot(&mut second, 2, &second_scene)?;
    drop(second);

    assert_eq!(slot.read()?, Some(persisted_manifest));

    slot.replace(b"corrupt manifest")?;
    let mut third = started_without_probes(&cache)?;
    draw_snapshot(&mut third, 1, &first_scene)?;
    drop(third);

    let replaced = slot
        .read()?
        .ok_or(TestError::Missing("replaced drawn pipelines manifest"))?;
    assert_ne!(replaced, b"corrupt manifest");
    Ok(())
}
