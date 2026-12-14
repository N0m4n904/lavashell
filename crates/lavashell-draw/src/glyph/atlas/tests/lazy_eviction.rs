// SPDX-License-Identifier: GPL-3.0-only
use super::*;

#[test]
fn lazy_reconciliation_evicts_the_true_least_recently_used_idle_cell()
-> Result<(), AtlasTestFailure> {
    let face = face()?;
    let mut host = device(16, 1);
    let mut atlas = GlyphAtlas::new(&host);
    let (first, second, third, fourth) = (
        key(face, 1, GlyphMaskKind::Grayscale)?,
        key(face, 2, GlyphMaskKind::Grayscale)?,
        key(face, 3, GlyphMaskKind::Grayscale)?,
        key(face, 4, GlyphMaskKind::Grayscale)?,
    );
    let first_slot = uploaded(atlas.place(first, &gray(16, 8)?))
        .ok_or(AtlasTestFailure::Missing("first slot"))?;
    let second_slot = uploaded(atlas.place(second, &gray(16, 8)?))
        .ok_or(AtlasTestFailure::Missing("second slot"))?;
    atlas.commit_frame();

    host.spare_memory_bytes = Some(0);
    host.drawing(1, 0)?;
    atlas.start_frame(&host);
    assert_eq!(atlas.resident(&first), Some(first_slot));
    atlas.commit_frame();

    host.drawing(2, 2)?;
    atlas.start_frame(&host);
    let third_slot = uploaded(atlas.place(third, &gray(16, 8)?))
        .ok_or(AtlasTestFailure::Missing("third slot"))?;
    assert_eq!(
        (third_slot.page, third_slot.left, third_slot.top),
        (second_slot.page, second_slot.left, second_slot.top)
    );
    assert!(!atlas.contains_mask(&AtlasMaskKey::Glyph(second)));
    assert!(atlas.contains_mask(&AtlasMaskKey::Glyph(first)));
    atlas.commit_frame();

    host.drawing(3, 2)?;
    atlas.start_frame(&host);
    let fourth_slot = uploaded(atlas.place(fourth, &gray(16, 8)?))
        .ok_or(AtlasTestFailure::Missing("fourth slot"))?;
    assert_eq!(
        (fourth_slot.page, fourth_slot.left, fourth_slot.top),
        (first_slot.page, first_slot.left, first_slot.top)
    );
    assert!(!atlas.contains_mask(&AtlasMaskKey::Glyph(first)));
    assert_eq!(atlas.resident(&third), Some(third_slot));
    Ok(())
}

#[test]
fn non_fitting_idle_cells_are_skipped_without_looping() -> Result<(), AtlasTestFailure> {
    let face = face()?;
    let mut host = device(16, 1);
    let mut atlas = GlyphAtlas::new(&host);
    let (small, tall, replacement, overflow) = (
        key(face, 1, GlyphMaskKind::Grayscale)?,
        key(face, 2, GlyphMaskKind::Grayscale)?,
        key(face, 3, GlyphMaskKind::Grayscale)?,
        key(face, 4, GlyphMaskKind::Grayscale)?,
    );
    let small_slot = uploaded(atlas.place(small, &gray(16, 4)?))
        .ok_or(AtlasTestFailure::Missing("small slot"))?;
    let tall_slot = uploaded(atlas.place(tall, &gray(16, 12)?))
        .ok_or(AtlasTestFailure::Missing("tall slot"))?;
    atlas.commit_frame();

    host.spare_memory_bytes = Some(0);
    host.drawing(1, 1)?;
    atlas.start_frame(&host);
    let reused = uploaded(atlas.place(replacement, &gray(16, 12)?))
        .ok_or(AtlasTestFailure::Missing("replacement slot"))?;
    assert_eq!(
        (reused.page, reused.left, reused.top),
        (tall_slot.page, tall_slot.left, tall_slot.top)
    );
    let overflow_slot = uploaded(atlas.place(overflow, &gray(16, 12)?))
        .ok_or(AtlasTestFailure::Missing("overflow slot"))?;
    assert_eq!(overflow_slot.page, 1);
    assert_eq!(overflow_slot.page_side, 16);
    assert_eq!(atlas.resident(&small), Some(small_slot));

    atlas.start_frame(&host);
    assert_eq!(atlas.resident(&tall), Some(tall_slot));
    let retry_overflow = uploaded(atlas.place(overflow, &gray(16, 12)?))
        .ok_or(AtlasTestFailure::Missing("retry overflow slot"))?;
    assert_eq!(retry_overflow.page, 1);
    assert_eq!(retry_overflow.page_side, 16);
    assert_eq!(atlas.resident(&small), Some(small_slot));
    assert_eq!(atlas.resident(&tall), Some(tall_slot));
    Ok(())
}

#[test]
fn rollback_after_touch_and_lazy_refresh_restores_use_order() -> Result<(), AtlasTestFailure> {
    let face = face()?;
    let mut host = device(16, 1);
    let mut atlas = GlyphAtlas::new(&host);
    let (older, newer, evicted_in_failed, retry_mask) = (
        key(face, 1, GlyphMaskKind::Grayscale)?,
        key(face, 2, GlyphMaskKind::Grayscale)?,
        key(face, 3, GlyphMaskKind::Grayscale)?,
        key(face, 4, GlyphMaskKind::Grayscale)?,
    );
    let older_slot = uploaded(atlas.place(older, &gray(16, 8)?))
        .ok_or(AtlasTestFailure::Missing("older slot"))?;
    let newer_slot = uploaded(atlas.place(newer, &gray(16, 8)?))
        .ok_or(AtlasTestFailure::Missing("newer slot"))?;
    atlas.commit_frame();

    host.spare_memory_bytes = Some(0);
    host.drawing(1, 0)?;
    atlas.start_frame(&host);
    assert_eq!(atlas.resident(&newer), Some(newer_slot));
    atlas.commit_frame();

    host.drawing(2, 2)?;
    atlas.start_frame(&host);
    assert_eq!(atlas.resident(&older), Some(older_slot));
    let placed_in_failed = uploaded(atlas.place(evicted_in_failed, &gray(16, 8)?))
        .ok_or(AtlasTestFailure::Missing("failed frame placement"))?;
    assert_eq!(
        (
            placed_in_failed.page,
            placed_in_failed.left,
            placed_in_failed.top
        ),
        (newer_slot.page, newer_slot.left, newer_slot.top)
    );

    atlas.start_frame(&host);
    assert_eq!(atlas.resident(&evicted_in_failed), None);
    let retry_slot = uploaded(atlas.place(retry_mask, &gray(16, 8)?))
        .ok_or(AtlasTestFailure::Missing("retry placement"))?;
    assert_eq!(
        (retry_slot.page, retry_slot.left, retry_slot.top),
        (older_slot.page, older_slot.left, older_slot.top)
    );
    assert_eq!(atlas.resident(&older), None);
    assert_eq!(atlas.resident(&newer), Some(newer_slot));
    Ok(())
}

#[test]
fn rollback_after_multi_frame_touch_and_lazy_refresh_keeps_committed_protection()
-> Result<(), AtlasTestFailure> {
    let face = face()?;
    let mut host = device(16, 1);
    let mut atlas = GlyphAtlas::new(&host);
    let (touched_earlier, untouched, replacement, overflow) = (
        key(face, 1, GlyphMaskKind::Grayscale)?,
        key(face, 2, GlyphMaskKind::Grayscale)?,
        key(face, 3, GlyphMaskKind::Grayscale)?,
        key(face, 4, GlyphMaskKind::Grayscale)?,
    );
    let touched_slot = uploaded(atlas.place(touched_earlier, &gray(16, 8)?))
        .ok_or(AtlasTestFailure::Missing("touched slot"))?;
    let untouched_slot = uploaded(atlas.place(untouched, &gray(16, 8)?))
        .ok_or(AtlasTestFailure::Missing("untouched slot"))?;
    atlas.commit_frame();

    host.spare_memory_bytes = Some(0);
    host.drawing(1, 0)?;
    atlas.start_frame(&host);
    assert_eq!(atlas.resident(&touched_earlier), Some(touched_slot));
    atlas.commit_frame();

    host.drawing(2, 1)?;
    atlas.start_frame(&host);
    assert_eq!(atlas.resident(&touched_earlier), Some(touched_slot));
    assert!(uploaded(atlas.place(replacement, &gray(16, 8)?)).is_some());

    atlas.start_frame(&host);
    let reused = uploaded(atlas.place(replacement, &gray(16, 8)?))
        .ok_or(AtlasTestFailure::Missing("replacement slot"))?;
    assert_eq!(
        (reused.page, reused.left, reused.top),
        (untouched_slot.page, untouched_slot.left, untouched_slot.top)
    );
    assert_eq!(
        atlas.try_place_optional(AtlasMaskKey::Glyph(overflow), &gray(16, 8)?),
        None
    );
    assert!(atlas.contains_mask(&AtlasMaskKey::Glyph(touched_earlier)));
    atlas.commit_frame();

    host.drawing(3, 2)?;
    atlas.start_frame(&host);
    let fourth = uploaded(atlas.place(overflow, &gray(16, 8)?))
        .ok_or(AtlasTestFailure::Missing("fourth slot"))?;
    assert_eq!(
        (fourth.page, fourth.left, fourth.top),
        (touched_slot.page, touched_slot.left, touched_slot.top)
    );
    assert!(atlas.contains_mask(&AtlasMaskKey::Glyph(replacement)));
    Ok(())
}

#[test]
fn failed_try_place_all_optional_restores_touched_order_after_lazy_refresh()
-> Result<(), AtlasTestFailure> {
    let face = face()?;
    let mut host = device(16, 1);
    let mut atlas = GlyphAtlas::new(&host);
    let (older, newer, first_opt, second_opt, after) = (
        key(face, 1, GlyphMaskKind::Grayscale)?,
        key(face, 2, GlyphMaskKind::Grayscale)?,
        key(face, 3, GlyphMaskKind::Grayscale)?,
        key(face, 4, GlyphMaskKind::Grayscale)?,
        key(face, 5, GlyphMaskKind::Grayscale)?,
    );
    let older_slot = uploaded(atlas.place(older, &gray(16, 8)?))
        .ok_or(AtlasTestFailure::Missing("older slot"))?;
    let newer_slot = uploaded(atlas.place(newer, &gray(16, 8)?))
        .ok_or(AtlasTestFailure::Missing("newer slot"))?;
    atlas.commit_frame();

    host.spare_memory_bytes = Some(0);
    host.drawing(1, 0)?;
    atlas.start_frame(&host);
    assert_eq!(atlas.resident(&newer), Some(newer_slot));
    atlas.commit_frame();

    host.drawing(2, 2)?;
    atlas.start_frame(&host);
    let older_key = AtlasMaskKey::Glyph(older);
    let first_opt_key = AtlasMaskKey::Glyph(first_opt);
    let second_opt_key = AtlasMaskKey::Glyph(second_opt);
    let half_mask = gray(16, 8)?;
    assert_eq!(
        atlas.try_place_all_optional(
            [&older_key],
            [
                (first_opt_key.clone(), &half_mask),
                (second_opt_key.clone(), &half_mask),
            ],
        ),
        None
    );
    assert!(!atlas.contains_mask(&first_opt_key));
    assert!(!atlas.contains_mask(&second_opt_key));
    assert!(atlas.contains_mask(&older_key));
    assert!(atlas.contains_mask(&AtlasMaskKey::Glyph(newer)));

    let after_slot =
        uploaded(atlas.place(after, &half_mask)).ok_or(AtlasTestFailure::Missing("after slot"))?;
    assert_eq!(
        (after_slot.page, after_slot.left, after_slot.top),
        (older_slot.page, older_slot.left, older_slot.top)
    );
    assert_eq!(atlas.resident(&older), None);
    assert_eq!(atlas.resident(&newer), Some(newer_slot));
    Ok(())
}

#[test]
fn whole_frame_rollback_restores_touches_merged_from_succeeded_try_place_all_optional()
-> Result<(), AtlasTestFailure> {
    let face = face()?;
    let mut host = device(16, 1);
    let mut atlas = GlyphAtlas::new(&host);
    let (older, newer, optional_mask, retry_mask) = (
        key(face, 1, GlyphMaskKind::Grayscale)?,
        key(face, 2, GlyphMaskKind::Grayscale)?,
        key(face, 3, GlyphMaskKind::Grayscale)?,
        key(face, 4, GlyphMaskKind::Grayscale)?,
    );
    let older_slot = uploaded(atlas.place(older, &gray(16, 8)?))
        .ok_or(AtlasTestFailure::Missing("older slot"))?;
    let newer_slot = uploaded(atlas.place(newer, &gray(16, 8)?))
        .ok_or(AtlasTestFailure::Missing("newer slot"))?;
    atlas.commit_frame();

    host.spare_memory_bytes = Some(0);
    host.drawing(1, 0)?;
    atlas.start_frame(&host);
    assert_eq!(atlas.resident(&newer), Some(newer_slot));
    atlas.commit_frame();

    host.drawing(2, 2)?;
    atlas.start_frame(&host);
    let older_key = AtlasMaskKey::Glyph(older);
    let optional_key = AtlasMaskKey::Glyph(optional_mask);
    let half_mask = gray(16, 8)?;
    let placed = atlas
        .try_place_all_optional([&older_key], [(optional_key.clone(), &half_mask)])
        .ok_or(AtlasTestFailure::Missing("optional placement"))?;
    assert_eq!(placed.len(), 1);
    let optional_slot =
        uploaded(placed[0].1).ok_or(AtlasTestFailure::Missing("uploaded optional slot"))?;
    assert_eq!(
        (optional_slot.page, optional_slot.left, optional_slot.top),
        (newer_slot.page, newer_slot.left, newer_slot.top)
    );

    atlas.start_frame(&host);
    assert!(!atlas.contains_mask(&optional_key));
    assert!(atlas.contains_mask(&older_key));
    assert!(atlas.contains_mask(&AtlasMaskKey::Glyph(newer)));

    let retry_slot = uploaded(atlas.place(retry_mask, &half_mask))
        .ok_or(AtlasTestFailure::Missing("retry slot"))?;
    assert_eq!(
        (retry_slot.page, retry_slot.left, retry_slot.top),
        (older_slot.page, older_slot.left, older_slot.top)
    );
    assert!(!atlas.contains_mask(&older_key));
    assert_eq!(atlas.resident(&newer), Some(newer_slot));
    Ok(())
}

#[test]
fn commit_frame_handles_interior_dropped_page_gaps() -> Result<(), AtlasTestFailure> {
    let face = face()?;
    let mut host = device(16, 8);
    let mut atlas = GlyphAtlas::new(&host);
    let (first, middle, last) = (
        key(face, 1, GlyphMaskKind::Grayscale)?,
        key(face, 2, GlyphMaskKind::Grayscale)?,
        key(face, 3, GlyphMaskKind::Grayscale)?,
    );
    let first_slot = uploaded(atlas.place(first, &gray(16, 16)?))
        .ok_or(AtlasTestFailure::Missing("first slot"))?;
    let middle_slot = uploaded(atlas.place(middle, &gray(16, 16)?))
        .ok_or(AtlasTestFailure::Missing("middle slot"))?;
    let last_slot = uploaded(atlas.place(last, &gray(16, 16)?))
        .ok_or(AtlasTestFailure::Missing("last slot"))?;
    assert_eq!(
        (first_slot.page, middle_slot.page, last_slot.page),
        (0, 1, 2)
    );
    atlas.commit_frame();
    assert_eq!(atlas.page_count(AtlasFormat::R8), 3);

    host.drawing(1, 1)?;
    atlas.start_frame(&host);
    assert_eq!(atlas.resident(&first), Some(first_slot));
    assert_eq!(atlas.resident(&last), Some(last_slot));
    atlas.commit_frame();
    assert_eq!(atlas.page_count(AtlasFormat::R8), 2);
    assert_eq!(atlas.page_side(AtlasFormat::R8, 0), Some(16));
    assert_eq!(atlas.page_side(AtlasFormat::R8, 1), None);
    assert_eq!(atlas.page_side(AtlasFormat::R8, 2), Some(16));
    assert!(!atlas.contains_mask(&AtlasMaskKey::Glyph(middle)));

    host.drawing(2, 2)?;
    atlas.start_frame(&host);
    assert_eq!(atlas.resident(&first), Some(first_slot));
    assert_eq!(atlas.resident(&last), Some(last_slot));
    atlas.commit_frame();
    assert_eq!(atlas.page_count(AtlasFormat::R8), 2);
    assert_eq!(atlas.page_side(AtlasFormat::R8, 0), Some(16));
    assert_eq!(atlas.page_side(AtlasFormat::R8, 1), None);
    assert_eq!(atlas.page_side(AtlasFormat::R8, 2), Some(16));

    host.drawing(3, 3)?;
    atlas.start_frame(&host);
    assert_eq!(atlas.resident(&first), Some(first_slot));
    atlas.commit_frame();
    assert_eq!(atlas.page_count(AtlasFormat::R8), 1);
    assert_eq!(atlas.page_side(AtlasFormat::R8, 0), Some(16));
    assert_eq!(atlas.page_side(AtlasFormat::R8, 1), None);
    assert_eq!(atlas.page_side(AtlasFormat::R8, 2), None);
    assert!(!atlas.contains_mask(&AtlasMaskKey::Glyph(last)));
    assert!(atlas.contains_mask(&AtlasMaskKey::Glyph(first)));
    Ok(())
}

#[test]
fn commit_frame_keeps_active_pages_and_drops_idle_pages_per_format() -> Result<(), AtlasTestFailure>
{
    let face = face()?;
    let mut host = device(16, 16);
    let mut atlas = GlyphAtlas::new(&host);
    let (r8_kept, r8_dropped, rgba_kept, r8_new) = (
        key(face, 1, GlyphMaskKind::Grayscale)?,
        key(face, 2, GlyphMaskKind::Grayscale)?,
        key(face, 3, GlyphMaskKind::SubpixelRgb)?,
        key(face, 4, GlyphMaskKind::Grayscale)?,
    );
    let subpixel = GlyphMask::new(
        0,
        0,
        PixelExtent::new(16, 16)?,
        GlyphMaskPixels::Rgba8(vec![[255; 4]; 16 * 16]),
    )?;
    let r8_kept_slot = uploaded(atlas.place(r8_kept, &gray(16, 16)?))
        .ok_or(AtlasTestFailure::Missing("r8 kept slot"))?;
    let r8_dropped_slot = uploaded(atlas.place(r8_dropped, &gray(16, 16)?))
        .ok_or(AtlasTestFailure::Missing("r8 dropped slot"))?;
    let rgba_kept_slot = uploaded(atlas.place(rgba_kept, &subpixel))
        .ok_or(AtlasTestFailure::Missing("rgba kept slot"))?;
    atlas.commit_frame();
    assert_eq!(atlas.page_count(AtlasFormat::R8), 2);
    assert_eq!(atlas.page_count(AtlasFormat::Rgba8), 1);

    for frame in 1..4 {
        host.drawing(frame, frame)?;
        atlas.start_frame(&host);
        assert_eq!(atlas.resident(&r8_kept), Some(r8_kept_slot));
        assert_eq!(atlas.resident(&r8_dropped), Some(r8_dropped_slot));
        assert_eq!(atlas.resident(&rgba_kept), Some(rgba_kept_slot));
        atlas.commit_frame();
        assert_eq!(atlas.page_count(AtlasFormat::R8), 2);
        assert_eq!(atlas.page_count(AtlasFormat::Rgba8), 1);
    }

    host.drawing(4, 4)?;
    atlas.start_frame(&host);
    assert_eq!(atlas.resident(&r8_kept), Some(r8_kept_slot));
    assert_eq!(atlas.resident(&rgba_kept), Some(rgba_kept_slot));
    atlas.commit_frame();
    assert_eq!(atlas.page_count(AtlasFormat::R8), 1);
    assert_eq!(atlas.page_count(AtlasFormat::Rgba8), 1);
    assert!(!atlas.contains_mask(&AtlasMaskKey::Glyph(r8_dropped)));
    assert_eq!(atlas.resident(&r8_kept), Some(r8_kept_slot));
    assert_eq!(atlas.resident(&rgba_kept), Some(rgba_kept_slot));

    host.drawing(5, 5)?;
    atlas.start_frame(&host);
    assert_eq!(atlas.resident(&r8_kept), Some(r8_kept_slot));
    let r8_new_slot = uploaded(atlas.place(r8_new, &gray(16, 16)?))
        .ok_or(AtlasTestFailure::Missing("r8 new slot"))?;
    assert_eq!(r8_new_slot.page, 1);
    assert_eq!(atlas.page_count(AtlasFormat::R8), 2);
    Ok(())
}

#[test]
fn consolidation_sees_working_set_masks_updated_lazily_by_resident_mask()
-> Result<(), AtlasTestFailure> {
    let face = face()?;
    let mut host = device(4096, 4);
    let mut atlas = GlyphAtlas::new(&host);
    let mask = gray(200, 200)?;

    for glyph in 0..12 {
        assert!(
            uploaded(atlas.place(key(face, glyph, GlyphMaskKind::Grayscale)?, &mask)).is_some()
        );
    }
    atlas.commit_frame();
    assert!(atlas.page_count(AtlasFormat::R8) > 1);

    host.spare_memory_bytes = Some(page_bytes(1024, AtlasFormat::R8) - 1);
    host.drawing(1, 0)?;
    atlas.start_frame(&host);
    for glyph in 0..12 {
        let mask_key = key(face, glyph, GlyphMaskKind::Grayscale)?;
        assert!(atlas.resident(&mask_key).is_some());
    }
    atlas.commit_frame();
    assert!(atlas.page_count(AtlasFormat::R8) > 1);

    host.spare_memory_bytes = Some(4 * page_bytes(4096, AtlasFormat::R8));
    host.drawing(2, 1)?;
    atlas.start_frame(&host);
    assert_eq!(atlas.page_count(AtlasFormat::R8), 0);
    for glyph in 0..12 {
        assert!(
            uploaded(atlas.place(key(face, glyph, GlyphMaskKind::Grayscale)?, &mask)).is_some()
        );
    }
    atlas.commit_frame();
    assert_eq!(atlas.page_count(AtlasFormat::R8), 1);
    assert_eq!(atlas.page_side(AtlasFormat::R8, 0), Some(1024));
    Ok(())
}
