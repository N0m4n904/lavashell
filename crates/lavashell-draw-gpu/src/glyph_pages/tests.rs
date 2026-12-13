// SPDX-License-Identifier: GPL-3.0-only
use super::{AtlasPage, GlyphPages};
use crate::error::GpuDrawError;
use lavashell_draw::{
    AtlasFormat, AtlasPlacement, AtlasSlot, DrawError, FramesInFlight, GlyphAtlas, GlyphAtlasFull,
    GlyphAtlasHost, GlyphFaceId, GlyphMask, GlyphMaskKey, GlyphMaskKind, GlyphMaskPixels,
    PixelExtent, PositiveScalar, SubpixelOrigin,
};

const LARGEST_PAGE_SIDE: u32 = 256;

#[derive(Debug, thiserror::Error)]
enum PageTestFailure {
    #[error(transparent)]
    Draw(#[from] DrawError),
    #[error(transparent)]
    Gpu(#[from] GpuDrawError),
    #[error(transparent)]
    Full(#[from] GlyphAtlasFull),
    #[error("every glyph face id is used")]
    FaceIdsUsedUp,
    #[error("the atlas placed no new mask")]
    NotUploaded,
    #[error("a page held already was created again for {0:?}")]
    CreatedAgain(AtlasPage),
}

struct FramesOfAtlas {
    frames: FramesInFlight,
}

impl GlyphAtlasHost for FramesOfAtlas {
    fn largest_image_side(&self) -> u32 {
        LARGEST_PAGE_SIDE
    }

    fn frames_in_flight(&self) -> FramesInFlight {
        self.frames
    }

    fn spare_memory_bytes(&self) -> Option<u64> {
        None
    }
}

fn place_gray_mask(atlas: &mut GlyphAtlas) -> Result<AtlasSlot, PageTestFailure> {
    let key = GlyphMaskKey {
        face: GlyphFaceId::next().ok_or(PageTestFailure::FaceIdsUsedUp)?,
        glyph: 1,
        size: PositiveScalar::new(12.0)?,
        subpixel: SubpixelOrigin::Zero,
        kind: GlyphMaskKind::Grayscale,
    };
    let extent = PixelExtent::new(8, 10)?;
    let mask = GlyphMask::new(
        0,
        0,
        extent,
        GlyphMaskPixels::R8(vec![255; extent.pixel_count()]),
    )?;
    match atlas.place(key, &mask)? {
        AtlasPlacement::Uploaded(slot) => Ok(slot),
        AtlasPlacement::Resident(_) | AtlasPlacement::LargerThanAPage => {
            Err(PageTestFailure::NotUploaded)
        }
    }
}

fn hold_page(
    pages: &mut GlyphPages<(AtlasFormat, u32)>,
    slot: AtlasSlot,
) -> Result<(AtlasFormat, u32), PageTestFailure> {
    pages.hold_pages([slot], |format, side| {
        Ok::<_, PageTestFailure>((format, side))
    })?;
    Ok(*pages.page(AtlasPage::of(&slot))?)
}

#[test]
fn a_page_is_created_once_for_every_mask_placed_on_it() -> Result<(), PageTestFailure> {
    let host = FramesOfAtlas {
        frames: FramesInFlight::default(),
    };
    let mut pages = GlyphPages::new(&host);
    let atlas = pages.start_frame(&host);
    let first = place_gray_mask(atlas)?;
    let second = place_gray_mask(atlas)?;
    assert_eq!(AtlasPage::of(&first), AtlasPage::of(&second));
    assert_eq!(
        hold_page(&mut pages, first)?,
        (AtlasFormat::R8, first.page_side)
    );
    pages.hold_pages([second], |_, _| {
        Err(PageTestFailure::CreatedAgain(AtlasPage::of(&second)))
    })?;
    assert_eq!(
        *pages.page(AtlasPage::of(&second))?,
        (AtlasFormat::R8, first.page_side)
    );
    Ok(())
}

#[test]
fn a_page_never_created_is_not_held() {
    let host = FramesOfAtlas {
        frames: FramesInFlight::default(),
    };
    let pages = GlyphPages::<(AtlasFormat, u32)>::new(&host);
    let missing = AtlasPage {
        format: AtlasFormat::Rgba8,
        index: 2,
    };
    assert!(matches!(
        pages.page(missing),
        Err(GpuDrawError::AtlasPageNotHeld {
            format: AtlasFormat::Rgba8,
            page: 2
        })
    ));
}

#[test]
fn pages_are_kept_while_the_atlas_keeps_them_and_released_once_it_drops_them()
-> Result<(), PageTestFailure> {
    let mut host = FramesOfAtlas {
        frames: FramesInFlight::new(0, 0)?,
    };
    let mut pages = GlyphPages::new(&host);
    let slot = place_gray_mask(pages.start_frame(&host))?;
    let held = hold_page(&mut pages, slot)?;
    pages.commit_frame();
    assert_eq!(*pages.page(AtlasPage::of(&slot))?, held);
    let mut atlas_pages_at_start = Vec::new();
    let mut held_at_start = Vec::new();
    for drawing in 1..4 {
        host.frames = FramesInFlight::new(drawing, drawing)?;
        atlas_pages_at_start.push(pages.start_frame(&host).page_count(AtlasFormat::R8));
        held_at_start.push(pages.page(AtlasPage::of(&slot)).is_ok());
        pages.commit_frame();
    }
    assert_eq!(atlas_pages_at_start, [1, 0, 0]);
    assert_eq!(held_at_start, [true, false, false]);
    assert!(pages.page(AtlasPage::of(&slot)).is_err());
    Ok(())
}
