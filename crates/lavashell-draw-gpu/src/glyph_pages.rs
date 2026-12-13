// SPDX-License-Identifier: GPL-3.0-only
use crate::error::GpuDrawError;
use crate::staged_bytes::StagedTexels;
use lavashell_draw::{
    AtlasFormat, AtlasSlot, FastHashBuilder, GlyphAtlas, GlyphAtlasHost, MaskPrecision,
};
use lavashell_draw_shaders::records::ShadowMaskConstants;
use std::collections::HashMap;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct AtlasPage {
    pub format: AtlasFormat,
    pub index: usize,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct MaskUpload {
    pub slot: AtlasSlot,
    pub texels: StagedTexels,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ShadowMaskRender {
    pub slot: AtlasSlot,
    pub precision: MaskPrecision,
    pub constants: ShadowMaskConstants,
}

#[derive(Debug)]
pub struct ShadowMaskPage<'a> {
    pub page: AtlasPage,
    pub precision: MaskPrecision,
    pub renders: Vec<&'a ShadowMaskRender>,
}

#[must_use]
pub fn group_shadow_masks_by_page(renders: &[ShadowMaskRender]) -> Vec<ShadowMaskPage<'_>> {
    let mut grouped: Vec<ShadowMaskPage<'_>> = Vec::new();
    for render in renders {
        let page = AtlasPage::of(&render.slot);
        if let Some(group) = grouped.iter_mut().find(|existing| existing.page == page) {
            group.renders.push(render);
        } else {
            grouped.push(ShadowMaskPage {
                page,
                precision: render.precision,
                renders: vec![render],
            });
        }
    }
    grouped
}

struct HeldPage<Page> {
    side: u32,
    page: Page,
}

pub struct GlyphPages<Page> {
    atlas: GlyphAtlas,
    pages: HashMap<AtlasPage, HeldPage<Page>, FastHashBuilder>,
}

impl AtlasPage {
    #[must_use]
    pub const fn of(slot: &AtlasSlot) -> Self {
        Self {
            format: slot.format,
            index: slot.page,
        }
    }
}

impl<Page> GlyphPages<Page> {
    #[must_use]
    pub fn new(host: &dyn GlyphAtlasHost) -> Self {
        Self {
            atlas: GlyphAtlas::new(host),
            pages: HashMap::with_hasher(FastHashBuilder::new()),
        }
    }

    pub fn start_frame(&mut self, host: &dyn GlyphAtlasHost) -> &mut GlyphAtlas {
        self.atlas.start_frame(host);
        self.keep_pages_of_the_atlas();
        &mut self.atlas
    }

    pub fn commit_frame(&mut self) {
        self.atlas.commit_frame();
        self.keep_pages_of_the_atlas();
    }

    fn keep_pages_of_the_atlas(&mut self) {
        let atlas = &self.atlas;
        self.pages
            .retain(|page, held| atlas.page_side(page.format, page.index) == Some(held.side));
    }

    pub fn hold_pages<Failure>(
        &mut self,
        slots: impl IntoIterator<Item = AtlasSlot>,
        mut create: impl FnMut(AtlasFormat, u32) -> Result<Page, Failure>,
    ) -> Result<(), Failure> {
        for slot in slots {
            let page = AtlasPage::of(&slot);
            if !self.pages.contains_key(&page) {
                let held = HeldPage {
                    side: slot.page_side,
                    page: create(slot.format, slot.page_side)?,
                };
                self.pages.extend([(page, held)]);
            }
        }
        Ok(())
    }

    pub fn page(&self, page: AtlasPage) -> Result<&Page, GpuDrawError> {
        (self.pages.get(&page))
            .map(|held| &held.page)
            .ok_or(GpuDrawError::AtlasPageNotHeld {
                format: page.format,
                page: page.index,
            })
    }

    pub fn page_mut(&mut self, page: AtlasPage) -> Result<&mut Page, GpuDrawError> {
        (self.pages.get_mut(&page))
            .map(|held| &mut held.page)
            .ok_or(GpuDrawError::AtlasPageNotHeld {
                format: page.format,
                page: page.index,
            })
    }
}

#[cfg(test)]
mod tests;
