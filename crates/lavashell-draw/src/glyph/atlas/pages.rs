// SPDX-License-Identifier: GPL-3.0-only
use std::collections::BTreeSet;

#[derive(Clone, Debug, Default)]
pub(super) struct FormatPages {
    pub(super) pages: Vec<Option<Page>>,
    shelves_by_room: BTreeSet<ShelfRoom>,
    pages_by_room: BTreeSet<PageRoom>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
struct ShelfRoom {
    height: u32,
    free_width: u32,
    page: usize,
    shelf: usize,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
struct PageRoom {
    free_height: u32,
    page: usize,
}

#[derive(Clone, Debug)]
pub(super) struct Page {
    pub(super) side: u32,
    shelves: Vec<Shelf>,
}

#[derive(Clone, Copy, Debug)]
struct Shelf {
    top: u32,
    height: u32,
    filled: u32,
}

#[derive(Clone, Copy, Debug)]
pub(super) struct Cell {
    pub(super) page: usize,
    pub(super) page_side: u32,
    pub(super) left: u32,
    pub(super) top: u32,
    pub(super) room: [u32; 2],
}

fn shelf_fits_tightly(shelf_height: u32, mask_height: u32) -> bool {
    shelf_height
        .checked_sub(mask_height)
        .is_some_and(|waste| waste < mask_height)
}

impl FormatPages {
    pub(super) fn cell(&mut self, width: u32, height: u32) -> Option<Cell> {
        let candidate = self.shelf_with_room(width, height);
        if let Some(room) = candidate
            && shelf_fits_tightly(room.height, height)
        {
            return self.place_on_shelf(room, width);
        }
        self.cell_on_a_new_shelf(width, height)
            .or_else(|| candidate.and_then(|room| self.place_on_shelf(room, width)))
    }

    fn shelf_with_room(&self, width: u32, height: u32) -> Option<ShelfRoom> {
        let mut from = ShelfRoom {
            height,
            free_width: width,
            page: 0,
            shelf: 0,
        };
        loop {
            let found = *self.shelves_by_room.range(from..).next()?;
            if found.free_width >= width {
                return Some(found);
            }
            from = ShelfRoom {
                height: found.height,
                ..from
            };
        }
    }

    fn place_on_shelf(&mut self, room: ShelfRoom, width: u32) -> Option<Cell> {
        let page = self.pages.get_mut(room.page)?.as_mut()?;
        let chosen = page.shelves.get_mut(room.shelf)?;
        let left = chosen.filled;
        chosen.filled += width;
        assert!(self.shelves_by_room.remove(&room));
        self.shelves_by_room.extend([ShelfRoom {
            free_width: room.free_width - width,
            ..room
        }]);
        Some(Cell {
            page: room.page,
            page_side: page.side,
            left,
            top: chosen.top,
            room: [width, chosen.height],
        })
    }

    fn cell_on_a_new_shelf(&mut self, width: u32, height: u32) -> Option<Cell> {
        let from = PageRoom {
            free_height: height,
            page: 0,
        };
        let room = *self.pages_by_room.range(from..).find(|room| {
            self.pages
                .get(room.page)
                .and_then(Option::as_ref)
                .is_some_and(|page| page.side >= width)
        })?;
        let page = self.pages.get_mut(room.page)?.as_mut()?;
        let top = page.side - room.free_height;
        assert!(self.pages_by_room.remove(&room));
        self.pages_by_room.extend([PageRoom {
            free_height: room.free_height - height,
            ..room
        }]);
        self.shelves_by_room.extend([ShelfRoom {
            height,
            free_width: page.side - width,
            page: room.page,
            shelf: page.shelves.len(),
        }]);
        page.shelves.push(Shelf {
            top,
            height,
            filled: width,
        });
        Some(Cell {
            page: room.page,
            page_side: page.side,
            left: 0,
            top,
            room: [width, height],
        })
    }

    pub(super) fn new_page(&mut self, side: u32, width: u32, height: u32) -> Cell {
        let index = (self.pages.iter().position(Option::is_none)).unwrap_or(self.pages.len());
        if index == self.pages.len() {
            self.pages.push(None);
        }
        self.pages[index] = Some(Page {
            side,
            shelves: vec![Shelf {
                top: 0,
                height,
                filled: width,
            }],
        });
        self.pages_by_room.extend([PageRoom {
            free_height: side - height,
            page: index,
        }]);
        self.shelves_by_room.extend([ShelfRoom {
            height,
            free_width: side - width,
            page: index,
            shelf: 0,
        }]);
        Cell {
            page: index,
            page_side: side,
            left: 0,
            top: 0,
            room: [width, height],
        }
    }

    pub(super) fn keep_only(&mut self, kept: impl Fn(usize) -> bool) {
        let mut dropped = false;
        for (index, page) in self.pages.iter_mut().enumerate() {
            if page.is_some() && !kept(index) {
                *page = None;
                dropped = true;
            }
        }
        if !dropped {
            return;
        }
        while self.pages.last().is_some_and(Option::is_none) {
            drop(self.pages.pop());
        }
        let pages = &self.pages;
        let on_a_kept_page = |page: usize| pages.get(page).is_some_and(Option::is_some);
        self.shelves_by_room
            .retain(|room| on_a_kept_page(room.page));
        self.pages_by_room.retain(|room| on_a_kept_page(room.page));
    }
}
