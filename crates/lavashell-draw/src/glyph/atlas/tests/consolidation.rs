// SPDX-License-Identifier: GPL-3.0-only
use super::*;

fn place_square_masks(
    atlas: &mut GlyphAtlas,
    face: GlyphFaceId,
    count: u32,
    side: u32,
) -> Result<(usize, usize), AtlasTestFailure> {
    let mask = gray(side, side)?;
    let mut uploaded_count = 0_usize;
    let mut resident_count = 0_usize;
    for glyph in 0..count {
        match atlas.place(key(face, glyph, GlyphMaskKind::Grayscale)?, &mask) {
            AtlasPlacement::Uploaded(_) => uploaded_count += 1,
            AtlasPlacement::Resident(_) => resident_count += 1,
            AtlasPlacement::LargerThanAPage => {
                return Err(AtlasTestFailure::Missing("mask fitting on a page"));
            }
        }
    }
    Ok((uploaded_count, resident_count))
}

#[test]
fn fragmented_undersized_pages_consolidate_to_one_page_without_thrashing()
-> Result<(), AtlasTestFailure> {
    let face = face()?;
    let mut host = device(4096, 4);
    let mut atlas = GlyphAtlas::new(&host);

    assert_eq!(place_square_masks(&mut atlas, face, 12, 200)?, (12, 0));
    atlas.commit_frame();
    assert!(atlas.page_count(AtlasFormat::R8) > 1);
    assert_eq!(atlas.page_side(AtlasFormat::R8, 0), Some(512));

    host.drawing(1, 0)?;
    atlas.start_frame(&host);
    assert_eq!(atlas.page_count(AtlasFormat::R8), 0);
    assert_eq!(place_square_masks(&mut atlas, face, 12, 200)?, (12, 0));
    atlas.commit_frame();
    assert_eq!(atlas.page_count(AtlasFormat::R8), 1);
    assert_eq!(atlas.page_side(AtlasFormat::R8, 0), Some(1024));

    for frame in 2..6 {
        host.drawing(frame, frame - 1)?;
        atlas.start_frame(&host);
        assert_eq!(place_square_masks(&mut atlas, face, 12, 200)?, (0, 12));
        atlas.commit_frame();
        assert_eq!(atlas.page_count(AtlasFormat::R8), 1);
        assert_eq!(atlas.page_side(AtlasFormat::R8, 0), Some(1024));
    }
    Ok(())
}

#[test]
fn shelf_packing_overflow_steps_up_once_and_settles_on_one_page() -> Result<(), AtlasTestFailure> {
    let face = face()?;
    let mut host = device(4096, 4);
    let mut atlas = GlyphAtlas::new(&host);

    assert_eq!(place_square_masks(&mut atlas, face, 2, 513)?, (2, 0));
    atlas.commit_frame();
    assert_eq!(atlas.page_count(AtlasFormat::R8), 2);
    assert_eq!(page_sides(&atlas), [1024, 1024]);

    host.drawing(1, 0)?;
    atlas.start_frame(&host);
    assert_eq!(place_square_masks(&mut atlas, face, 2, 513)?, (2, 0));
    atlas.commit_frame();
    assert_eq!(atlas.page_count(AtlasFormat::R8), 1);
    assert_eq!(page_sides(&atlas), [2048]);

    for frame in 2..5 {
        host.drawing(frame, frame - 1)?;
        atlas.start_frame(&host);
        assert_eq!(place_square_masks(&mut atlas, face, 2, 513)?, (0, 2));
        atlas.commit_frame();
        assert_eq!(atlas.page_count(AtlasFormat::R8), 1);
    }
    Ok(())
}

#[test]
fn working_set_exceeding_largest_page_side_does_not_consolidate_or_thrash()
-> Result<(), AtlasTestFailure> {
    let face = face()?;
    let mut host = device(1024, 8);
    let mut atlas = GlyphAtlas::new(&host);

    assert_eq!(place_square_masks(&mut atlas, face, 12, 320)?, (12, 0));
    atlas.commit_frame();
    let initial_pages = page_sides(&atlas);
    assert!(initial_pages.len() > 1, "{initial_pages:?}");

    for frame in 1..5 {
        host.drawing(frame, frame - 1)?;
        atlas.start_frame(&host);
        assert_eq!(place_square_masks(&mut atlas, face, 12, 320)?, (0, 12));
        atlas.commit_frame();
        assert_eq!(page_sides(&atlas), initial_pages);
    }
    Ok(())
}

#[test]
fn insufficient_spare_memory_skips_consolidation_without_thrashing() -> Result<(), AtlasTestFailure>
{
    let face = face()?;
    let mut host = device(4096, 4);
    let mut atlas = GlyphAtlas::new(&host);

    assert_eq!(place_square_masks(&mut atlas, face, 12, 200)?, (12, 0));
    atlas.commit_frame();
    let initial_pages = page_sides(&atlas);
    assert!(initial_pages.len() > 1, "{initial_pages:?}");

    host.spare_memory_bytes = Some(page_bytes(1024, AtlasFormat::R8) - 1);
    for frame in 1..4 {
        host.drawing(frame, frame - 1)?;
        atlas.start_frame(&host);
        assert_eq!(place_square_masks(&mut atlas, face, 12, 200)?, (0, 12));
        atlas.commit_frame();
        assert_eq!(page_sides(&atlas), initial_pages);
    }
    Ok(())
}

#[test]
fn failed_frame_after_consolidation_keeps_target_page_side_on_retry() -> Result<(), AtlasTestFailure>
{
    let face = face()?;
    let mut host = device(4096, 4);
    let mut atlas = GlyphAtlas::new(&host);

    assert_eq!(place_square_masks(&mut atlas, face, 12, 200)?, (12, 0));
    atlas.commit_frame();
    assert!(atlas.page_count(AtlasFormat::R8) > 1);

    host.drawing(1, 0)?;
    atlas.start_frame(&host);
    assert_eq!(place_square_masks(&mut atlas, face, 4, 200)?, (4, 0));
    assert_eq!(atlas.page_side(AtlasFormat::R8, 0), Some(1024));

    atlas.start_frame(&host);
    assert_eq!(place_square_masks(&mut atlas, face, 12, 200)?, (12, 0));
    atlas.commit_frame();
    assert_eq!(atlas.page_count(AtlasFormat::R8), 1);
    assert_eq!(atlas.page_side(AtlasFormat::R8, 0), Some(1024));
    Ok(())
}

fn place_range_masks(
    atlas: &mut GlyphAtlas,
    face: GlyphFaceId,
    glyphs: std::ops::Range<u32>,
    side: u32,
) -> Result<(usize, usize), AtlasTestFailure> {
    let mask = gray(side, side)?;
    let mut uploaded_count = 0_usize;
    let mut resident_count = 0_usize;
    for glyph in glyphs {
        match atlas.place(key(face, glyph, GlyphMaskKind::Grayscale)?, &mask) {
            AtlasPlacement::Uploaded(_) => uploaded_count += 1,
            AtlasPlacement::Resident(_) => resident_count += 1,
            AtlasPlacement::LargerThanAPage => {
                return Err(AtlasTestFailure::Missing("mask fitting on a page"));
            }
        }
    }
    Ok((uploaded_count, resident_count))
}

#[test]
fn alternating_working_sets_on_large_pages_do_not_double() -> Result<(), AtlasTestFailure> {
    let face = face()?;
    let mut host = device(4096, 8);
    let mut atlas = GlyphAtlas::new(&host);

    assert_eq!(place_range_masks(&mut atlas, face, 0..9, 330)?, (9, 0));
    atlas.commit_frame();

    host.drawing(1, 0)?;
    atlas.start_frame(&host);
    assert_eq!(place_range_masks(&mut atlas, face, 0..9, 330)?, (9, 0));
    atlas.commit_frame();
    assert_eq!(page_sides(&atlas), [1024]);

    host.drawing(2, 1)?;
    atlas.start_frame(&host);
    assert_eq!(place_range_masks(&mut atlas, face, 9..18, 330)?, (9, 0));
    atlas.commit_frame();
    assert_eq!(page_sides(&atlas), [1024, 2048]);

    for frame in 3..8 {
        host.drawing(frame, frame - 1)?;
        atlas.start_frame(&host);
        let range = if frame % 2 == 1 { 0..9 } else { 9..18 };
        assert_eq!(place_range_masks(&mut atlas, face, range, 330)?, (0, 9));
        atlas.commit_frame();
        assert_eq!(page_sides(&atlas), [1024, 2048]);
    }
    Ok(())
}

#[test]
fn tight_spare_memory_for_unfit_single_page_never_retires_live_pages_or_fails_full()
-> Result<(), AtlasTestFailure> {
    let face = face()?;
    let mut host = device(4096, 4);
    let mut atlas = GlyphAtlas::new(&host);

    assert_eq!(place_range_masks(&mut atlas, face, 0..1, 200)?, (1, 0));
    assert_eq!(place_range_masks(&mut atlas, face, 1..3, 513)?, (2, 0));
    atlas.commit_frame();
    let initial_pages = page_sides(&atlas);
    assert!(initial_pages.len() > 1, "{initial_pages:?}");
    assert_eq!(initial_pages[0], 512);

    host.spare_memory_bytes = Some(page_bytes(1024, AtlasFormat::R8));
    for frame in 1..4 {
        host.drawing(frame, frame - 1)?;
        atlas.start_frame(&host);
        assert_eq!(place_range_masks(&mut atlas, face, 0..1, 200)?, (0, 1));
        assert_eq!(place_range_masks(&mut atlas, face, 1..3, 513)?, (0, 2));
        atlas.commit_frame();
        assert_eq!(page_sides(&atlas), initial_pages);
    }
    Ok(())
}

#[test]
fn retired_pages_credit_consolidation_with_zero_spare_memory_once_frames_finish()
-> Result<(), AtlasTestFailure> {
    let face = face()?;
    let mut host = device(4096, 4);
    let mut atlas = GlyphAtlas::new(&host);

    assert_eq!(place_square_masks(&mut atlas, face, 12, 200)?, (12, 0));
    atlas.commit_frame();
    assert_eq!(page_sides(&atlas), [512, 512, 1024]);

    host.spare_memory_bytes = Some(0);
    host.drawing(1, 0)?;
    atlas.start_frame(&host);
    assert_eq!(place_square_masks(&mut atlas, face, 12, 200)?, (0, 12));
    atlas.commit_frame();
    assert_eq!(page_sides(&atlas), [512, 512, 1024]);

    host.drawing(2, 2)?;
    atlas.start_frame(&host);
    assert_eq!(atlas.page_count(AtlasFormat::R8), 0);
    assert_eq!(place_square_masks(&mut atlas, face, 12, 200)?, (12, 0));
    atlas.commit_frame();
    assert_eq!(page_sides(&atlas), [1024]);
    Ok(())
}
