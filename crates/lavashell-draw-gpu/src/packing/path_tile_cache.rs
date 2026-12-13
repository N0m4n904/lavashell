// SPDX-License-Identifier: GPL-3.0-only
use super::path_tiles::{PathTiles, bin_segments_into_tiles};
use crate::error::GpuDrawError;
use lavashell_draw::{FastHashBuilder, FlatSegment, PathShape, hash_raw_segments};
use std::collections::HashMap;
use std::collections::hash_map::Entry;
use std::hash::{Hash, Hasher};
use std::sync::Arc;

#[derive(Default)]
pub struct PathTileCache {
    binned: HashMap<ExactSegments, CachedTiles, FastHashBuilder>,
    by_ptr: HashMap<usize, u64, FastHashBuilder>,
}

struct ExactSegments {
    segments: Arc<[FlatSegment]>,
    content_hash: u64,
}

struct CachedTiles {
    tiles: Arc<PathTiles>,
    used: bool,
}

impl PathTileCache {
    pub(super) fn tiles_of(&mut self, path: &PathShape) -> Result<Arc<PathTiles>, GpuDrawError> {
        let shared = path.shared_segments();
        let ptr = Arc::as_ptr(shared).addr();
        let content_hash = path
            .precomputed_segments_hash()
            .or_else(|| self.by_ptr.get(&ptr).copied())
            .unwrap_or_else(|| hash_raw_segments(shared));
        let key = ExactSegments {
            segments: Arc::clone(shared),
            content_hash,
        };
        let tiles = match self.binned.entry(key) {
            Entry::Occupied(mut binned) => {
                if Arc::ptr_eq(&binned.key().segments, shared) {
                    let cached = binned.get_mut();
                    cached.used = true;
                    Arc::clone(&cached.tiles)
                } else {
                    let (old_key, mut cached) = binned.remove_entry();
                    let kept_hash = self
                        .by_ptr
                        .remove(&Arc::as_ptr(&old_key.segments).addr())
                        .unwrap_or(content_hash);
                    cached.used = true;
                    let tiles = Arc::clone(&cached.tiles);
                    self.binned.extend([(
                        ExactSegments {
                            segments: Arc::clone(shared),
                            content_hash: kept_hash,
                        },
                        cached,
                    )]);
                    self.by_ptr.extend([(ptr, kept_hash)]);
                    tiles
                }
            }
            Entry::Vacant(unbinned) => {
                let inserted = unbinned.insert(CachedTiles {
                    tiles: Arc::new(bin_segments_into_tiles(path.segments(), path.bounds())?),
                    used: true,
                });
                self.by_ptr.extend([(ptr, content_hash)]);
                Arc::clone(&inserted.tiles)
            }
        };
        Ok(tiles)
    }

    pub(super) fn forget_unused(&mut self) {
        let mut evicted = false;
        self.binned.retain(|key, cached| {
            let used = std::mem::take(&mut cached.used);
            let kept = used || Arc::strong_count(&key.segments) > 1;
            if !kept {
                evicted = true;
            }
            kept
        });
        if evicted {
            self.by_ptr.clear();
            self.by_ptr.extend(
                self.binned
                    .keys()
                    .map(|key| (Arc::as_ptr(&key.segments).addr(), key.content_hash)),
            );
        }
    }
}

fn coordinate_bits(segments: &[FlatSegment]) -> impl Iterator<Item = u64> + '_ {
    (segments.iter())
        .flat_map(|segment| [segment.start(), segment.end()])
        .flatten()
        .map(f64::to_bits)
}

impl PartialEq for ExactSegments {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.segments, &other.segments)
            || (self.content_hash == other.content_hash
                && coordinate_bits(&self.segments).eq(coordinate_bits(&other.segments)))
    }
}

impl Eq for ExactSegments {}

impl Hash for ExactSegments {
    fn hash<H: Hasher>(&self, state: &mut H) {
        state.write_u64(self.content_hash);
    }
}

#[cfg(test)]
mod tests;
