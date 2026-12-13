// SPDX-License-Identifier: GPL-3.0-only
mod content;

use crate::Painter;
use crate::bridge::LeafPlacement;
use content::{CachedContent, ImageMeta, PacketSlice, RetainedPacketKey};
use lavashell_core::frame::RenderStats;
use lavashell_core::scene::DrawCommand;
use lavashell_core::scene::tree::{ContentGeneration, ImageLeaf, NodeKey, OuterRigidTransform};
use lavashell_core::surface::SurfaceId;
use lavashell_draw::{FastHashBuilder, ResidentLeafId, RetainedLeaf};
use lavashell_ids::UniqueId;
use std::collections::HashMap;
use std::collections::hash_map::Entry;
use std::sync::{Arc, Weak};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PacketCaching {
    Enabled,
    Disabled,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum RecordedScale {
    Any,
    PixelsPerDp(f64),
}

impl RecordedScale {
    fn fits(self, placement: LeafPlacement) -> bool {
        match self {
            Self::Any => true,
            Self::PixelsPerDp(recorded) => scales_match(recorded, placement.pixels_per_dp),
        }
    }
}

const SCALE_MATCH_RELATIVE_TOLERANCE: f64 = 4.0 * f64::EPSILON;

fn scales_match(recorded: f64, current: f64) -> bool {
    recorded.is_finite()
        && current.is_finite()
        && (recorded - current).abs()
            <= recorded.abs().max(current.abs()) * SCALE_MATCH_RELATIVE_TOLERANCE
}

pub(crate) enum CacheKey<'a> {
    Packet {
        generation: &'a ContentGeneration,
        commands: &'a Arc<[DrawCommand]>,
    },
    InnerCommands {
        generation: &'a ContentGeneration,
        commands: &'a Arc<[DrawCommand]>,
        outer: OuterRigidTransform<'a>,
    },
    Image(&'a ImageLeaf),
}

struct CachedLeaf {
    content: CachedContent,
    recorded_scale: RecordedScale,
    leaf: RetainedLeaf,
    last_seen: u64,
}

struct OffscreenEntry<T> {
    meta: T,
    recorded_scale: RecordedScale,
    leaf: RetainedLeaf,
}

#[derive(Default)]
struct SurfaceLeaves {
    frame: u64,
    leaves: HashMap<NodeKey, CachedLeaf, FastHashBuilder>,
    offscreen_packets:
        HashMap<RetainedPacketKey, OffscreenEntry<Weak<[DrawCommand]>>, FastHashBuilder>,
    offscreen_images: HashMap<UniqueId, OffscreenEntry<ImageMeta>, FastHashBuilder>,
}

impl SurfaceLeaves {
    fn stash_offscreen(
        offscreen_packets: &mut HashMap<
            RetainedPacketKey,
            OffscreenEntry<Weak<[DrawCommand]>>,
            FastHashBuilder,
        >,
        offscreen_images: &mut HashMap<UniqueId, OffscreenEntry<ImageMeta>, FastHashBuilder>,
        evicted: CachedLeaf,
    ) {
        let CachedLeaf {
            content,
            recorded_scale,
            leaf,
            ..
        } = evicted;
        match content {
            CachedContent::Packet { key, liveness, .. } => {
                if liveness.strong_count() > 0 {
                    drop(offscreen_packets.insert(
                        key,
                        OffscreenEntry {
                            meta: liveness,
                            recorded_scale,
                            leaf,
                        },
                    ));
                }
            }
            CachedContent::InnerCommands { key, liveness, .. } => {
                if liveness.strong_count() > 1 {
                    drop(offscreen_packets.insert(
                        key,
                        OffscreenEntry {
                            meta: liveness,
                            recorded_scale,
                            leaf,
                        },
                    ));
                }
            }
            CachedContent::Image { id, meta, .. } => {
                if meta.liveness.is_alive() {
                    drop(offscreen_images.insert(
                        id,
                        OffscreenEntry {
                            meta,
                            recorded_scale,
                            leaf,
                        },
                    ));
                }
            }
        }
    }

    fn take_offscreen(
        &mut self,
        wanted: &CacheKey<'_>,
        placement: LeafPlacement,
    ) -> Option<(RecordedScale, RetainedLeaf)> {
        match wanted {
            CacheKey::Packet { commands, .. } => {
                self.take_offscreen_packet(PacketSlice::Whole, commands, placement)
            }
            CacheKey::InnerCommands { commands, .. } => {
                self.take_offscreen_packet(PacketSlice::Inner, commands, placement)
            }
            CacheKey::Image(image) => self.take_offscreen_image(image, placement),
        }
    }

    fn take_offscreen_packet(
        &mut self,
        slice: PacketSlice,
        commands: &Arc<[DrawCommand]>,
        placement: LeafPlacement,
    ) -> Option<(RecordedScale, RetainedLeaf)> {
        if self.offscreen_packets.is_empty() {
            return None;
        }
        let packet_key = RetainedPacketKey::new(commands, slice);
        let Entry::Occupied(entry) = self.offscreen_packets.entry(packet_key) else {
            return None;
        };
        let cached = entry.get();
        let same_commands = cached
            .meta
            .upgrade()
            .is_some_and(|live| Arc::ptr_eq(&live, commands));
        if !same_commands {
            if cached.meta.strong_count() == 0 {
                drop(entry.remove());
            }
            return None;
        }
        let taken = entry.remove();
        taken
            .recorded_scale
            .fits(placement)
            .then_some((taken.recorded_scale, taken.leaf))
    }

    fn take_offscreen_image(
        &mut self,
        image: &ImageLeaf,
        placement: LeafPlacement,
    ) -> Option<(RecordedScale, RetainedLeaf)> {
        if self.offscreen_images.is_empty() {
            return None;
        }
        let Entry::Occupied(entry) = self.offscreen_images.entry(image.image().id()) else {
            return None;
        };
        let cached = entry.get();
        if !cached.meta.liveness.is_alive() {
            drop(entry.remove());
            return None;
        }
        let same_geometry =
            cached.meta.destination == image.destination() && cached.meta.frame == image.frame();
        if !same_geometry {
            return None;
        }
        let taken = entry.remove();
        taken
            .recorded_scale
            .fits(placement)
            .then_some((taken.recorded_scale, taken.leaf))
    }
}

pub(crate) struct PacketCache {
    surfaces: HashMap<SurfaceId, SurfaceLeaves, FastHashBuilder>,
    caching: PacketCaching,
    pub stats: RenderStats,
}

pub(crate) struct SurfacePacketCache<'a> {
    entries: &'a mut SurfaceLeaves,
    frame: u64,
    seen_live: usize,
    caching: PacketCaching,
    pub stats: &'a mut RenderStats,
}

impl SurfacePacketCache<'_> {
    pub fn is_enabled(&self) -> bool {
        self.caching == PacketCaching::Enabled
    }

    pub fn leaf(
        &mut self,
        key: NodeKey,
        wanted: &CacheKey<'_>,
        placement: LeafPlacement,
    ) -> Option<RetainedLeaf> {
        if let Some(cached) = self.entries.leaves.get_mut(&key) {
            if cached.recorded_scale.fits(placement) && cached.content.match_and_refresh(wanted) {
                if cached.last_seen != self.frame {
                    cached.last_seen = self.frame;
                    self.seen_live += 1;
                }
                self.stats.cache_hits += 1;
                return Some(cached.leaf.clone());
            }
            self.stats.cache_misses += 1;
            return None;
        }
        if let Some((recorded_scale, leaf)) = self.entries.take_offscreen(wanted, placement) {
            let cached = CachedLeaf {
                content: CachedContent::from_key(wanted),
                recorded_scale,
                leaf: leaf.clone(),
                last_seen: self.frame,
            };
            drop(self.entries.leaves.insert(key, cached));
            self.seen_live += 1;
            self.stats.cache_hits += 1;
            return Some(leaf);
        }
        self.stats.cache_misses += 1;
        None
    }

    pub fn resident_id(&self, key: NodeKey) -> Option<ResidentLeafId> {
        self.entries
            .leaves
            .get(&key)
            .map(|cached| cached.leaf.resident_id().clone())
    }

    pub fn keep(
        &mut self,
        key: NodeKey,
        content: &CacheKey<'_>,
        recorded_scale: RecordedScale,
        leaf: RetainedLeaf,
    ) {
        if self.caching == PacketCaching::Disabled {
            return;
        }
        let cached = CachedLeaf {
            content: CachedContent::from_key(content),
            recorded_scale,
            leaf,
            last_seen: self.frame,
        };
        let previous = self.entries.leaves.insert(key, cached);
        if previous.is_none_or(|old| old.last_seen != self.frame) {
            self.seen_live += 1;
        }
    }

    pub fn retain_live(&mut self, mut is_live: impl FnMut(NodeKey) -> bool) {
        if self.seen_live == self.entries.leaves.len() {
            return;
        }
        let frame = self.frame;
        let mut evicted_any = false;
        for (_, cached) in self
            .entries
            .leaves
            .extract_if(|&key, cached| cached.last_seen != frame && !is_live(key))
        {
            evicted_any = true;
            SurfaceLeaves::stash_offscreen(
                &mut self.entries.offscreen_packets,
                &mut self.entries.offscreen_images,
                cached,
            );
        }
        if evicted_any {
            self.entries
                .offscreen_packets
                .retain(|_, cached| cached.meta.strong_count() > 0);
            self.entries
                .offscreen_images
                .retain(|_, cached| cached.meta.liveness.is_alive());
        }
    }
}

impl PacketCache {
    pub fn new() -> Self {
        Self {
            surfaces: HashMap::with_hasher(FastHashBuilder::new()),
            caching: PacketCaching::Enabled,
            stats: RenderStats::default(),
        }
    }

    pub fn surface(&mut self, surface: SurfaceId) -> SurfacePacketCache<'_> {
        let entries = self.surfaces.entry(surface).or_default();
        entries.frame = entries.frame.wrapping_add(1);
        if entries.frame == 0 {
            for cached in entries.leaves.values_mut() {
                cached.last_seen = 0;
            }
            entries.frame = 1;
        }
        let frame = entries.frame;
        SurfacePacketCache {
            entries,
            frame,
            seen_live: 0,
            caching: self.caching,
            stats: &mut self.stats,
        }
    }

    pub fn set_caching(&mut self, caching: PacketCaching) {
        self.caching = caching;
        if caching == PacketCaching::Disabled {
            self.clear();
        }
    }

    pub fn clear(&mut self) {
        self.surfaces.clear();
    }

    pub fn forget_surface(&mut self, surface: SurfaceId) {
        drop(self.surfaces.remove(&surface));
    }
}

impl Painter {
    #[must_use]
    pub fn render_stats(&self) -> RenderStats {
        self.packet_cache.stats
    }

    pub fn clear_packet_cache(&mut self) {
        self.packet_cache.clear();
    }

    pub fn set_packet_caching(&mut self, caching: PacketCaching) {
        self.packet_cache.set_caching(caching);
    }
}

#[cfg(test)]
mod tests;
