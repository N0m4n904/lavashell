// SPDX-License-Identifier: GPL-3.0-only
mod content;
mod content_hash;
mod recent;

use crate::Painter;
use crate::bridge::LeafPlacement;
use content::{
    CachedContent, ContentKey, ImageMeta, LiveIndex, RecentPacketKey, RetainedPacketKey,
    StashTarget, packet_matches,
};
use lavashell_core::frame::RenderStats;
use lavashell_core::scene::DrawCommand;
use lavashell_core::scene::tree::{ContentGeneration, ImageLeaf, NodeKey, OuterRigidTransform};
use lavashell_core::surface::SurfaceId;
use lavashell_draw::{FastHashBuilder, ResidentLeafId, RetainedLeaf};
use lavashell_draw_text::Paragraph;
use lavashell_ids::UniqueId;
use recent::RecentPackets;
use std::collections::hash_map::Entry;
use std::collections::{HashMap, HashSet};
use std::hash::Hash;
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

pub(super) struct RetainedEntry {
    pub(super) recorded_scale: RecordedScale,
    leaf: RetainedLeaf,
    paragraphs: Vec<Arc<Paragraph>>,
}

impl Drop for RetainedEntry {
    fn drop(&mut self) {
        self.paragraphs.clear();
    }
}

struct CachedLeaf {
    content: CachedContent,
    entry: RetainedEntry,
    last_seen: u64,
}

struct OffscreenEntry<T> {
    meta: T,
    entry: RetainedEntry,
}

enum OffscreenMatch {
    Matched,
    MismatchKeep,
    Dead,
}

fn take_offscreen_entry<K: Eq + Hash, T>(
    map: &mut HashMap<K, OffscreenEntry<T>, FastHashBuilder>,
    key: K,
    placement: LeafPlacement,
    classify: impl FnOnce(&T) -> OffscreenMatch,
) -> Option<RetainedEntry> {
    if map.is_empty() {
        return None;
    }
    let Entry::Occupied(entry) = map.entry(key) else {
        return None;
    };
    match classify(&entry.get().meta) {
        OffscreenMatch::Matched => {
            let taken = entry.remove();
            taken
                .entry
                .recorded_scale
                .fits(placement)
                .then_some(taken.entry)
        }
        OffscreenMatch::Dead => {
            drop(entry.remove());
            None
        }
        OffscreenMatch::MismatchKeep => None,
    }
}

#[derive(Default)]
struct SurfaceLeaves {
    frame: u64,
    hasher: FastHashBuilder,
    leaves: HashMap<NodeKey, CachedLeaf, FastHashBuilder>,
    live_index: LiveIndex,
    offscreen_packets:
        HashMap<RetainedPacketKey, OffscreenEntry<Weak<[DrawCommand]>>, FastHashBuilder>,
    recent_packets: RecentPackets,
    offscreen_images: HashMap<UniqueId, OffscreenEntry<ImageMeta>, FastHashBuilder>,
}

impl SurfaceLeaves {
    fn take_shifted_live(
        &mut self,
        key: NodeKey,
        wanted: &CacheKey<'_>,
        placement: LeafPlacement,
        frame: u64,
    ) -> Option<(NodeKey, RetainedEntry)> {
        let donor_key = self.live_index.donor_of(wanted)?;
        if donor_key == key {
            return None;
        }
        let Entry::Occupied(slot) = self.leaves.entry(donor_key) else {
            return None;
        };
        let donor = slot.get();
        if donor.last_seen == frame
            || !donor.entry.recorded_scale.fits(placement)
            || !donor.content.matches_shifted(wanted)
        {
            return None;
        }
        let donor = slot.remove();
        self.live_index.remove(donor_key, &donor.content);
        Some((donor_key, donor.entry))
    }

    fn stash_offscreen(
        hasher: FastHashBuilder,
        offscreen_packets: &mut HashMap<
            RetainedPacketKey,
            OffscreenEntry<Weak<[DrawCommand]>>,
            FastHashBuilder,
        >,
        recent_packets: &mut RecentPackets,
        offscreen_images: &mut HashMap<UniqueId, OffscreenEntry<ImageMeta>, FastHashBuilder>,
        evicted: CachedLeaf,
    ) {
        let CachedLeaf { content, entry, .. } = evicted;
        match content.into_stash_target(hasher) {
            Some(StashTarget::Packet(key, meta)) => {
                drop(offscreen_packets.insert(key, OffscreenEntry { meta, entry }));
            }
            Some(StashTarget::RecentPacket(key, commands)) => {
                recent_packets.insert(key, commands, entry);
            }
            Some(StashTarget::Image(id, meta)) => {
                drop(offscreen_images.insert(id, OffscreenEntry { meta, entry }));
            }
            None => {}
        }
    }

    fn take_offscreen(
        &mut self,
        wanted: &CacheKey<'_>,
        placement: LeafPlacement,
    ) -> Option<RetainedEntry> {
        match ContentKey::of(wanted) {
            ContentKey::Packet {
                key,
                commands,
                slice,
                content,
            } => take_offscreen_entry(&mut self.offscreen_packets, key, placement, |liveness| {
                if packet_matches(liveness, commands) {
                    OffscreenMatch::Matched
                } else if liveness.strong_count() == 0 {
                    OffscreenMatch::Dead
                } else {
                    OffscreenMatch::MismatchKeep
                }
            })
            .or_else(|| {
                if self.recent_packets.is_empty() {
                    return None;
                }
                let recent_key = RecentPacketKey::of(self.hasher, content, slice);
                self.recent_packets.take(recent_key, content, placement)
            }),
            ContentKey::Image(image) => take_offscreen_entry(
                &mut self.offscreen_images,
                image.image().id(),
                placement,
                |meta| {
                    if !meta.liveness.is_alive() {
                        OffscreenMatch::Dead
                    } else if meta.matches_geometry(image) {
                        OffscreenMatch::Matched
                    } else {
                        OffscreenMatch::MismatchKeep
                    }
                },
            ),
        }
    }
}

#[derive(Clone, Copy)]
enum ReplacedLeaf {
    Discard,
    StashOffscreen,
}

pub(crate) struct PacketCache {
    surfaces: HashMap<SurfaceId, SurfaceLeaves, FastHashBuilder>,
    vacated: HashSet<NodeKey, FastHashBuilder>,
    caching: PacketCaching,
    pub stats: RenderStats,
}

pub(crate) struct SurfacePacketCache<'a> {
    entries: &'a mut SurfaceLeaves,
    frame: u64,
    seen_live: usize,
    vacated: &'a mut HashSet<NodeKey, FastHashBuilder>,
    caching: PacketCaching,
    pub stats: &'a mut RenderStats,
}

impl SurfacePacketCache<'_> {
    pub fn is_enabled(&self) -> bool {
        self.caching == PacketCaching::Enabled
    }

    fn store_live(
        &mut self,
        key: NodeKey,
        content: CachedContent,
        entry: RetainedEntry,
        replaced: ReplacedLeaf,
    ) {
        let cached = CachedLeaf {
            content,
            entry,
            last_seen: self.frame,
        };
        let old = match self.entries.leaves.entry(key) {
            Entry::Occupied(mut slot) => {
                let previous = slot.insert(cached);
                self.entries.live_index.remove(key, &previous.content);
                self.entries.live_index.insert(key, &slot.get().content);
                Some(previous)
            }
            Entry::Vacant(slot) => {
                let inserted = slot.insert(cached);
                self.entries.live_index.insert(key, &inserted.content);
                None
            }
        };
        match old {
            Some(previous) if previous.last_seen == self.frame => {}
            Some(previous) => {
                self.seen_live += 1;
                if matches!(replaced, ReplacedLeaf::StashOffscreen) {
                    SurfaceLeaves::stash_offscreen(
                        self.entries.hasher,
                        &mut self.entries.offscreen_packets,
                        &mut self.entries.recent_packets,
                        &mut self.entries.offscreen_images,
                        previous,
                    );
                }
            }
            None => {
                self.seen_live += 1;
            }
        }
    }

    pub fn leaf(
        &mut self,
        key: NodeKey,
        wanted: &CacheKey<'_>,
        placement: LeafPlacement,
    ) -> Option<RetainedLeaf> {
        let existing_live = if let Some(cached) = self.entries.leaves.get_mut(&key) {
            if cached.entry.recorded_scale.fits(placement) {
                let before = cached.content.packet_key();
                if cached.content.match_and_refresh(wanted) {
                    let after = cached.content.packet_key();
                    if cached.last_seen != self.frame {
                        cached.last_seen = self.frame;
                        self.seen_live += 1;
                    }
                    let leaf = cached.entry.leaf.clone();
                    self.entries.live_index.update_packet(key, before, after);
                    self.stats.cache_hits += 1;
                    return Some(leaf);
                }
            }
            true
        } else {
            false
        };
        let can_shift_live = existing_live || self.vacated.remove(&key);
        let rescued = self.entries.take_offscreen(wanted, placement).or_else(|| {
            if !can_shift_live {
                return None;
            }
            let (donor_key, entry) = self
                .entries
                .take_shifted_live(key, wanted, placement, self.frame)?;
            self.vacated.extend([donor_key]);
            Some(entry)
        });
        if let Some(entry) = rescued {
            let leaf = entry.leaf.clone();
            self.store_live(
                key,
                CachedContent::from_key(wanted),
                entry,
                ReplacedLeaf::StashOffscreen,
            );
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
            .map(|cached| cached.entry.leaf.resident_id().clone())
    }

    pub fn keep(
        &mut self,
        key: NodeKey,
        content: &CacheKey<'_>,
        recorded_scale: RecordedScale,
        leaf: RetainedLeaf,
        paragraphs: Vec<Arc<Paragraph>>,
    ) {
        if self.caching == PacketCaching::Disabled {
            return;
        }
        self.store_live(
            key,
            CachedContent::from_key(content),
            RetainedEntry {
                recorded_scale,
                leaf,
                paragraphs,
            },
            ReplacedLeaf::Discard,
        );
    }

    pub fn retain_live(&mut self, mut is_live: impl FnMut(NodeKey) -> bool) {
        if self.seen_live == self.entries.leaves.len() {
            return;
        }
        let frame = self.frame;
        let mut evicted_any = false;
        for (evicted_key, cached) in self
            .entries
            .leaves
            .extract_if(|&key, cached| cached.last_seen != frame && !is_live(key))
        {
            evicted_any = true;
            self.entries.live_index.remove(evicted_key, &cached.content);
            SurfaceLeaves::stash_offscreen(
                self.entries.hasher,
                &mut self.entries.offscreen_packets,
                &mut self.entries.recent_packets,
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
            vacated: HashSet::with_hasher(FastHashBuilder::new()),
            caching: PacketCaching::Enabled,
            stats: RenderStats::default(),
        }
    }

    pub fn surface(&mut self, surface: SurfaceId) -> SurfacePacketCache<'_> {
        let entries = self.surfaces.entry(surface).or_default();
        entries.recent_packets.start_frame();
        entries.frame = entries.frame.wrapping_add(1);
        if entries.frame == 0 {
            for cached in entries.leaves.values_mut() {
                cached.last_seen = 0;
            }
            entries.frame = 1;
        }
        let frame = entries.frame;
        self.vacated.clear();
        SurfacePacketCache {
            entries,
            frame,
            seen_live: 0,
            vacated: &mut self.vacated,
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
        self.vacated.clear();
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
