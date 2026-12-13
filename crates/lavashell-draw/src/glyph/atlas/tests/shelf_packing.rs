// SPDX-License-Identifier: GPL-3.0-only
use super::*;

const WINDOW_SIZE: usize = 4;
const CARD_COUNT: u32 = 11;

struct MaskSpec {
    glyph: u32,
    width: u32,
    height: u32,
}

fn place_uploaded(
    atlas: &mut GlyphAtlas,
    face: GlyphFaceId,
    glyph: u32,
    width: u32,
    height: u32,
) -> Result<AtlasSlot, AtlasTestFailure> {
    let placement = atlas.place(
        key(face, glyph, GlyphMaskKind::Grayscale)?,
        &gray(width, height)?,
    )?;
    uploaded(placement).ok_or(AtlasTestFailure::Missing("uploaded slot"))
}

fn card_workload() -> Vec<Vec<MaskSpec>> {
    const GLYPH_HEIGHTS: [u32; 4] = [24, 30, 36, 44];
    let mut next_glyph = 0_u32;
    let mut push_mask = |masks: &mut Vec<MaskSpec>, width: u32, height: u32| {
        masks.push(MaskSpec {
            glyph: next_glyph,
            width,
            height,
        });
        next_glyph += 1;
    };

    (0..CARD_COUNT)
        .map(|card| {
            let mut masks = Vec::new();
            push_mask(&mut masks, 380 + (card % 3) * 30, 180 + (card % 2) * 16);
            for icon in 0..6_u32 {
                let side = 64 + (icon % 3) * 8;
                push_mask(&mut masks, side, side);
            }
            for (item, &height) in (0..166_u32).zip(GLYPH_HEIGHTS.iter().cycle()) {
                push_mask(&mut masks, 22 + (item % 7) * 4, height);
            }
            masks
        })
        .collect()
}

fn scroll_windows(cards: &[Vec<MaskSpec>]) -> impl Iterator<Item = &[Vec<MaskSpec>]> {
    cards
        .windows(WINDOW_SIZE)
        .chain(cards.windows(WINDOW_SIZE).rev())
}

fn place_card_window(
    atlas: &mut GlyphAtlas,
    face: GlyphFaceId,
    window: &[Vec<MaskSpec>],
    mut on_upload: impl FnMut(),
) -> Result<(), AtlasTestFailure> {
    for card in window {
        for spec in card {
            let placement = atlas.place(
                key(face, spec.glyph, GlyphMaskKind::Grayscale)?,
                &gray(spec.width, spec.height)?,
            )?;
            match placement {
                AtlasPlacement::Uploaded(_) => on_upload(),
                AtlasPlacement::Resident(_) => {}
                AtlasPlacement::LargerThanAPage => {
                    assert_ne!(placement, AtlasPlacement::LargerThanAPage);
                }
            }
        }
    }
    Ok(())
}

#[test]
fn short_mask_opens_new_shelf_instead_of_wasting_tall_shelf_and_falls_back_when_vertically_full()
-> Result<(), AtlasTestFailure> {
    let face = face()?;
    let mut atlas = roomy_atlas(128);

    let tall = place_uploaded(&mut atlas, face, 1, 40, 64)?;
    assert_eq!((tall.page, tall.left, tall.top), (0, 0, 0));

    let short = place_uploaded(&mut atlas, face, 2, 20, 24)?;
    assert_eq!((short.page, short.left, short.top), (0, 0, 64));

    let companion = place_uploaded(&mut atlas, face, 3, 20, 20)?;
    assert_eq!((companion.page, companion.left, companion.top), (0, 20, 64));

    let short_filler = place_uploaded(&mut atlas, face, 4, 88, 24)?;
    assert_eq!(
        (short_filler.page, short_filler.left, short_filler.top),
        (0, 40, 64)
    );

    let bottom = place_uploaded(&mut atlas, face, 5, 128, 40)?;
    assert_eq!((bottom.page, bottom.left, bottom.top), (0, 0, 88));

    let fallback = place_uploaded(&mut atlas, face, 6, 20, 20)?;
    assert_eq!((fallback.page, fallback.left, fallback.top), (0, 40, 0));
    assert_eq!(atlas.page_count(AtlasFormat::R8), 1);
    Ok(())
}

#[test]
fn new_shelf_skips_narrower_pages_when_placing_wider_mask() -> Result<(), AtlasTestFailure> {
    let face = face()?;
    let mut atlas = roomy_atlas(2048);

    let narrow = place_uploaded(&mut atlas, face, 1, 100, 100)?;
    assert_eq!(narrow.page, 0);
    assert_eq!(narrow.page_side, 512);

    let tall = place_uploaded(&mut atlas, face, 2, 600, 300)?;
    assert_eq!((tall.page, tall.left, tall.top), (1, 0, 0));
    assert_eq!(tall.page_side, 600);
    assert_eq!(atlas.page_count(AtlasFormat::R8), 2);
    Ok(())
}

#[test]
fn mixed_scrolling_workload_packs_into_one_2048_page_without_reuploading_revisited_windows()
-> Result<(), AtlasTestFailure> {
    let face = face()?;
    let cards = card_workload();

    let mut host = device(2048, 4);
    let mut atlas = GlyphAtlas::new(&host);

    let mut frame = 0_u64;
    let mut advance_frame = |host: &mut Device, atlas: &mut GlyphAtlas| -> Result<(), DrawError> {
        let previous = frame;
        frame += 1;
        host.drawing(frame, previous)?;
        atlas.start_frame(host);
        Ok(())
    };

    let mut initial_windows = scroll_windows(&cards);
    let first_window = initial_windows
        .next()
        .ok_or(AtlasTestFailure::Missing("initial card window"))?;
    place_card_window(&mut atlas, face, first_window, || {})?;
    atlas.commit_frame();

    for window in initial_windows {
        advance_frame(&mut host, &mut atlas)?;
        place_card_window(&mut atlas, face, window, || {})?;
        atlas.commit_frame();
    }

    assert_eq!(atlas.page_count(AtlasFormat::R8), 1);
    assert_eq!(atlas.page_side(AtlasFormat::R8, 0), Some(2048));

    host.spare_memory_bytes = Some(0);
    let mut revisit_uploads = 0_usize;
    for window in scroll_windows(&cards) {
        advance_frame(&mut host, &mut atlas)?;
        place_card_window(&mut atlas, face, window, || revisit_uploads += 1)?;
        atlas.commit_frame();
        assert_eq!(atlas.page_count(AtlasFormat::R8), 1);
        assert_eq!(atlas.page_side(AtlasFormat::R8, 0), Some(2048));
    }
    assert_eq!(revisit_uploads, 0);
    Ok(())
}
