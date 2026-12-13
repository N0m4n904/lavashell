// SPDX-License-Identifier: GPL-3.0-only
use super::*;

#[test]
fn touch_resident_returns_slot_and_protects_from_eviction() -> Result<(), AtlasTestFailure> {
    let face = face()?;
    let mut host = device(16, 1);
    let mut atlas = GlyphAtlas::new(&host);
    let (first, second, third) = (
        key(face, 1, GlyphMaskKind::Grayscale)?,
        key(face, 2, GlyphMaskKind::Grayscale)?,
        key(face, 3, GlyphMaskKind::Grayscale)?,
    );
    let half = gray(16, 8)?;
    let first_slot =
        uploaded(atlas.place(first, &half)?).ok_or(AtlasTestFailure::Missing("first slot"))?;
    let second_slot =
        uploaded(atlas.place(second, &half)?).ok_or(AtlasTestFailure::Missing("second slot"))?;
    let (first_handle, handled_slot) = atlas
        .resident_mask_handle(&AtlasMaskKey::Glyph(first))
        .ok_or(AtlasTestFailure::Missing("first handle"))?;
    assert_eq!(handled_slot, first_slot);
    atlas.commit_frame();

    host.spare_memory_bytes = Some(0);
    host.drawing(1, 0)?;
    atlas.start_frame(&host);
    assert_eq!(atlas.touch_resident(first_handle), Some(first_slot));
    atlas.commit_frame();

    host.drawing(2, 2)?;
    atlas.start_frame(&host);
    let third_slot =
        uploaded(atlas.place(third, &half)?).ok_or(AtlasTestFailure::Missing("third slot"))?;
    assert_eq!(
        (third_slot.page, third_slot.left, third_slot.top),
        (second_slot.page, second_slot.left, second_slot.top)
    );
    assert_eq!(atlas.touch_resident(first_handle), Some(first_slot));
    assert!(!atlas.contains_mask(&AtlasMaskKey::Glyph(second)));
    atlas.commit_frame();
    Ok(())
}

#[test]
fn stale_handle_misses_after_eviction_and_slab_index_reuse() -> Result<(), AtlasTestFailure> {
    let face = face()?;
    let mut host = device(16, 1);
    let mut atlas = GlyphAtlas::new(&host);
    let (first, second, third) = (
        key(face, 1, GlyphMaskKind::Grayscale)?,
        key(face, 2, GlyphMaskKind::Grayscale)?,
        key(face, 3, GlyphMaskKind::Grayscale)?,
    );
    let full = gray(16, 16)?;
    let first_slot =
        uploaded(atlas.place(first, &full)?).ok_or(AtlasTestFailure::Missing("first slot"))?;
    let (first_handle, handled_slot) = atlas
        .resident_mask_handle(&AtlasMaskKey::Glyph(first))
        .ok_or(AtlasTestFailure::Missing("first handle"))?;
    assert_eq!(handled_slot, first_slot);
    atlas.commit_frame();

    host.spare_memory_bytes = Some(0);
    host.drawing(1, 1)?;
    atlas.start_frame(&host);
    assert!(uploaded(atlas.place(second, &full)?).is_some());
    assert_eq!(atlas.touch_resident(first_handle), None);
    atlas.commit_frame();

    host.drawing(2, 2)?;
    atlas.start_frame(&host);
    assert!(uploaded(atlas.place(third, &full)?).is_some());
    assert_eq!(atlas.touch_resident(first_handle), None);
    let (third_handle, third_slot) = atlas
        .resident_mask_handle(&AtlasMaskKey::Glyph(third))
        .ok_or(AtlasTestFailure::Missing("third handle"))?;
    assert_ne!(third_handle, first_handle);
    assert_eq!(atlas.touch_resident(third_handle), Some(third_slot));
    atlas.commit_frame();
    Ok(())
}

#[test]
fn rolled_back_placement_invalidates_handle_even_after_slab_reuse() -> Result<(), AtlasTestFailure>
{
    let face = face()?;
    let host = device(16, 1);
    let mut atlas = GlyphAtlas::new(&host);
    let (rolled_back, replacement) = (
        key(face, 1, GlyphMaskKind::Grayscale)?,
        key(face, 2, GlyphMaskKind::Grayscale)?,
    );
    let full = gray(16, 16)?;
    let rolled_back_slot = uploaded(atlas.place(rolled_back, &full)?)
        .ok_or(AtlasTestFailure::Missing("rolled back slot"))?;
    let (stale_handle, stale_slot) = atlas
        .resident_mask_handle(&AtlasMaskKey::Glyph(rolled_back))
        .ok_or(AtlasTestFailure::Missing("stale handle"))?;
    assert_eq!(stale_slot, rolled_back_slot);

    atlas.start_frame(&host);
    assert_eq!(atlas.touch_resident(stale_handle), None);

    let replacement_slot = uploaded(atlas.place(replacement, &full)?)
        .ok_or(AtlasTestFailure::Missing("replacement slot"))?;
    assert_eq!(atlas.touch_resident(stale_handle), None);
    let (replacement_handle, handled_slot) = atlas
        .resident_mask_handle(&AtlasMaskKey::Glyph(replacement))
        .ok_or(AtlasTestFailure::Missing("replacement handle"))?;
    assert_eq!(handled_slot, replacement_slot);
    assert_ne!(replacement_handle, stale_handle);
    assert_eq!(
        atlas.touch_resident(replacement_handle),
        Some(replacement_slot)
    );
    Ok(())
}

#[test]
fn rolled_back_eviction_and_touch_preserve_handle_version_and_order() -> Result<(), AtlasTestFailure>
{
    let face = face()?;
    let mut host = device(16, 1);
    let mut atlas = GlyphAtlas::new(&host);
    let (first, second, third, fourth) = (
        key(face, 1, GlyphMaskKind::Grayscale)?,
        key(face, 2, GlyphMaskKind::Grayscale)?,
        key(face, 3, GlyphMaskKind::Grayscale)?,
        key(face, 4, GlyphMaskKind::Grayscale)?,
    );
    let half = gray(16, 8)?;
    let first_slot =
        uploaded(atlas.place(first, &half)?).ok_or(AtlasTestFailure::Missing("first slot"))?;
    let second_slot =
        uploaded(atlas.place(second, &half)?).ok_or(AtlasTestFailure::Missing("second slot"))?;
    let (first_handle, first_handled_slot) = atlas
        .resident_mask_handle(&AtlasMaskKey::Glyph(first))
        .ok_or(AtlasTestFailure::Missing("first handle"))?;
    assert_eq!(first_handled_slot, first_slot);
    let (second_handle, second_handled_slot) = atlas
        .resident_mask_handle(&AtlasMaskKey::Glyph(second))
        .ok_or(AtlasTestFailure::Missing("second handle"))?;
    assert_eq!(second_handled_slot, second_slot);
    atlas.commit_frame();

    host.spare_memory_bytes = Some(0);
    host.drawing(1, 0)?;
    atlas.start_frame(&host);
    assert_eq!(atlas.touch_resident(second_handle), Some(second_slot));
    atlas.commit_frame();

    host.drawing(2, 2)?;
    atlas.start_frame(&host);
    assert_eq!(atlas.touch_resident(first_handle), Some(first_slot));
    assert!(uploaded(atlas.place(third, &half)?).is_some());
    assert_eq!(atlas.touch_resident(second_handle), None);

    atlas.start_frame(&host);
    assert_eq!(atlas.touch_resident(second_handle), Some(second_slot));
    let fourth_slot =
        uploaded(atlas.place(fourth, &half)?).ok_or(AtlasTestFailure::Missing("fourth slot"))?;
    assert_eq!(
        (fourth_slot.page, fourth_slot.left, fourth_slot.top),
        (first_slot.page, first_slot.left, first_slot.top)
    );
    assert_eq!(atlas.touch_resident(first_handle), None);
    assert_eq!(atlas.touch_resident(second_handle), Some(second_slot));
    atlas.commit_frame();
    Ok(())
}

#[test]
fn dropped_pages_outside_working_set_invalidate_handles_safely() -> Result<(), AtlasTestFailure> {
    let face = face()?;
    let mut host = device(16, 4);
    let mut atlas = GlyphAtlas::new(&host);
    let (kept, dropped) = (
        key(face, 1, GlyphMaskKind::Grayscale)?,
        key(face, 2, GlyphMaskKind::Grayscale)?,
    );
    let full = gray(16, 16)?;
    let kept_slot =
        uploaded(atlas.place(kept, &full)?).ok_or(AtlasTestFailure::Missing("kept slot"))?;
    let dropped_slot =
        uploaded(atlas.place(dropped, &full)?).ok_or(AtlasTestFailure::Missing("dropped slot"))?;
    let (kept_handle, kept_handled_slot) = atlas
        .resident_mask_handle(&AtlasMaskKey::Glyph(kept))
        .ok_or(AtlasTestFailure::Missing("kept handle"))?;
    assert_eq!(kept_handled_slot, kept_slot);
    let (dropped_handle, dropped_handled_slot) = atlas
        .resident_mask_handle(&AtlasMaskKey::Glyph(dropped))
        .ok_or(AtlasTestFailure::Missing("dropped handle"))?;
    assert_eq!(dropped_handled_slot, dropped_slot);
    atlas.commit_frame();

    host.drawing(1, 1)?;
    atlas.start_frame(&host);
    assert_eq!(atlas.touch_resident(kept_handle), Some(kept_slot));
    atlas.commit_frame();

    assert_eq!(atlas.residents.len(), 1);
    assert_eq!(atlas.touch_resident(dropped_handle), None);
    assert_eq!(atlas.touch_resident(kept_handle), Some(kept_slot));
    Ok(())
}
