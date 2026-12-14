// SPDX-License-Identifier: GPL-3.0-only
use super::CacheKey;
use super::content_hash::hash_commands;
use lavashell_core::geometry::Rect;
use lavashell_core::image::ImageLiveness;
use lavashell_core::scene::DrawCommand;
use lavashell_core::scene::tree::{ContentGeneration, ImageLeaf, InnerCommands, NodeKey};
use lavashell_draw::FastHashBuilder;
use lavashell_ids::UniqueId;
use std::collections::HashMap;
use std::hash::Hash;
use std::sync::{Arc, Weak};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(super) enum PacketSlice {
    Whole,
    Inner,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(super) struct RetainedPacketKey {
    commands: usize,
    slice: PacketSlice,
}

impl RetainedPacketKey {
    pub(super) fn new(commands: &Arc<[DrawCommand]>, slice: PacketSlice) -> Self {
        Self {
            commands: commands.as_ptr().addr(),
            slice,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(super) struct RecentPacketKey {
    hash: u64,
    slice: PacketSlice,
}

impl RecentPacketKey {
    pub(super) fn of(
        builder: FastHashBuilder,
        commands: &[DrawCommand],
        slice: PacketSlice,
    ) -> Self {
        Self {
            hash: hash_commands(builder, commands),
            slice,
        }
    }
}

pub(super) enum RecentCommands {
    Whole(Arc<[DrawCommand]>),
    Inner(InnerCommands),
}

impl RecentCommands {
    pub(super) fn slice(&self) -> &[DrawCommand] {
        match self {
            Self::Whole(commands) => commands,
            Self::Inner(inner) => inner.commands(),
        }
    }
}

pub(super) enum ContentKey<'a> {
    Packet {
        key: RetainedPacketKey,
        commands: &'a Arc<[DrawCommand]>,
        slice: PacketSlice,
        content: &'a [DrawCommand],
    },
    Image(&'a ImageLeaf),
}

impl<'a> ContentKey<'a> {
    pub(super) fn of(wanted: &'a CacheKey<'a>) -> Self {
        match wanted {
            CacheKey::Packet { commands, .. } => Self::Packet {
                key: RetainedPacketKey::new(commands, PacketSlice::Whole),
                commands,
                slice: PacketSlice::Whole,
                content: commands,
            },
            CacheKey::InnerCommands {
                commands, outer, ..
            } => Self::Packet {
                key: RetainedPacketKey::new(commands, PacketSlice::Inner),
                commands,
                slice: PacketSlice::Inner,
                content: outer.commands(),
            },
            CacheKey::Image(image) => Self::Image(image),
        }
    }
}

pub(super) fn packet_matches(
    liveness: &Weak<[DrawCommand]>,
    commands: &Arc<[DrawCommand]>,
) -> bool {
    liveness
        .upgrade()
        .is_some_and(|live| Arc::ptr_eq(&live, commands))
}

pub(super) struct ImageMeta {
    pub(super) liveness: ImageLiveness,
    pub(super) destination: Rect,
    pub(super) frame: Rect,
}

impl ImageMeta {
    pub(super) fn matches_geometry(&self, image: &ImageLeaf) -> bool {
        self.destination == image.destination() && self.frame == image.frame()
    }

    pub(super) fn matches_live(&self, image: &ImageLeaf) -> bool {
        self.liveness.is_alive() && self.matches_geometry(image)
    }
}

fn remove_if_owner<K: Eq + Hash>(
    map: &mut HashMap<K, NodeKey, FastHashBuilder>,
    key: &K,
    owner: NodeKey,
) {
    if map.get(key) == Some(&owner) {
        let removed = map.remove(key);
        debug_assert_eq!(removed, Some(owner));
    }
}

#[derive(Default)]
pub(super) struct LiveIndex {
    packets: HashMap<RetainedPacketKey, NodeKey, FastHashBuilder>,
    images: HashMap<UniqueId, NodeKey, FastHashBuilder>,
}

impl LiveIndex {
    pub(super) fn insert(&mut self, key: NodeKey, content: &CachedContent) {
        match content {
            CachedContent::Packet { key: packet, .. }
            | CachedContent::InnerCommands { key: packet, .. } => {
                self.packets.extend([(*packet, key)]);
            }
            CachedContent::Image { id, .. } => {
                self.images.extend([(id.clone(), key)]);
            }
        }
    }

    pub(super) fn remove(&mut self, key: NodeKey, content: &CachedContent) {
        match content {
            CachedContent::Packet { key: packet, .. }
            | CachedContent::InnerCommands { key: packet, .. } => {
                remove_if_owner(&mut self.packets, packet, key);
            }
            CachedContent::Image { id, .. } => {
                remove_if_owner(&mut self.images, id, key);
            }
        }
    }

    pub(super) fn update_packet(
        &mut self,
        key: NodeKey,
        old: Option<RetainedPacketKey>,
        new: Option<RetainedPacketKey>,
    ) {
        if old == new {
            return;
        }
        if let Some(old) = old {
            remove_if_owner(&mut self.packets, &old, key);
        }
        if let Some(new) = new {
            self.packets.extend([(new, key)]);
        }
    }

    pub(super) fn donor_of(&self, wanted: &CacheKey<'_>) -> Option<NodeKey> {
        match ContentKey::of(wanted) {
            ContentKey::Packet { key, .. } => self.packets.get(&key).copied(),
            ContentKey::Image(image) => self.images.get(&image.image().id()).copied(),
        }
    }
}

pub(super) enum StashTarget {
    Packet(RetainedPacketKey, Weak<[DrawCommand]>),
    RecentPacket(RecentPacketKey, RecentCommands),
    Image(UniqueId, ImageMeta),
}

pub(super) enum CachedContent {
    Packet {
        generation: ContentGeneration,
        key: RetainedPacketKey,
        commands: Arc<[DrawCommand]>,
    },
    InnerCommands {
        generation: ContentGeneration,
        key: RetainedPacketKey,
        liveness: Weak<[DrawCommand]>,
        inner: InnerCommands,
    },
    Image {
        generation: ContentGeneration,
        id: UniqueId,
        meta: ImageMeta,
    },
}

impl CachedContent {
    pub(super) fn from_key(key: &CacheKey<'_>) -> Self {
        match key {
            CacheKey::Packet {
                generation,
                commands,
            } => Self::Packet {
                generation: (*generation).clone(),
                key: RetainedPacketKey::new(commands, PacketSlice::Whole),
                commands: Arc::clone(commands),
            },
            CacheKey::InnerCommands {
                generation,
                commands,
                outer,
            } => Self::InnerCommands {
                generation: (*generation).clone(),
                key: RetainedPacketKey::new(commands, PacketSlice::Inner),
                liveness: Arc::downgrade(commands),
                inner: outer.owned_commands(),
            },
            CacheKey::Image(image) => Self::Image {
                generation: image.generation().clone(),
                id: image.image().id(),
                meta: ImageMeta {
                    liveness: image.image().liveness(),
                    destination: image.destination(),
                    frame: image.frame(),
                },
            },
        }
    }

    pub(super) fn packet_key(&self) -> Option<RetainedPacketKey> {
        match self {
            Self::Packet { key, .. } | Self::InnerCommands { key, .. } => Some(*key),
            Self::Image { .. } => None,
        }
    }

    pub(super) fn into_stash_target(self, hasher: FastHashBuilder) -> Option<StashTarget> {
        match self {
            Self::Packet { key, commands, .. } => {
                if Arc::strong_count(&commands) > 1 {
                    Some(StashTarget::Packet(key, Arc::downgrade(&commands)))
                } else {
                    let recent_key = RecentPacketKey::of(hasher, &commands, PacketSlice::Whole);
                    Some(StashTarget::RecentPacket(
                        recent_key,
                        RecentCommands::Whole(commands),
                    ))
                }
            }
            Self::InnerCommands {
                key,
                liveness,
                inner,
                ..
            } => {
                if liveness.strong_count() > 1 {
                    drop(inner);
                    Some(StashTarget::Packet(key, liveness))
                } else {
                    let recent_key =
                        RecentPacketKey::of(hasher, inner.commands(), PacketSlice::Inner);
                    Some(StashTarget::RecentPacket(
                        recent_key,
                        RecentCommands::Inner(inner),
                    ))
                }
            }
            Self::Image { id, meta, .. } => meta
                .liveness
                .is_alive()
                .then_some(StashTarget::Image(id, meta)),
        }
    }

    pub(super) fn matches_shifted(&self, wanted: &CacheKey<'_>) -> bool {
        match (self, ContentKey::of(wanted)) {
            (
                Self::Packet {
                    key,
                    commands: live,
                    ..
                },
                ContentKey::Packet {
                    key: wanted_key,
                    commands,
                    ..
                },
            ) => *key == wanted_key && Arc::ptr_eq(live, commands),
            (
                Self::InnerCommands { key, liveness, .. },
                ContentKey::Packet {
                    key: wanted_key,
                    commands,
                    ..
                },
            ) => *key == wanted_key && packet_matches(liveness, commands),
            (Self::Image { id, meta, .. }, ContentKey::Image(image)) => {
                *id == image.image().id() && meta.matches_live(image)
            }
            (Self::Packet { .. } | Self::InnerCommands { .. }, ContentKey::Image(_))
            | (Self::Image { .. }, ContentKey::Packet { .. }) => false,
        }
    }

    pub(super) fn match_and_refresh(&mut self, wanted: &CacheKey<'_>) -> bool {
        match (self, wanted) {
            (
                Self::Packet {
                    generation: cached,
                    key: cached_key,
                    commands: cached_commands,
                },
                CacheKey::Packet {
                    generation,
                    commands,
                },
            ) => {
                if cached == *generation {
                    return true;
                }
                if !Arc::ptr_eq(cached_commands, commands)
                    && cached_commands.as_ref() != commands.as_ref()
                {
                    return false;
                }
                *cached = (*generation).clone();
                *cached_key = RetainedPacketKey::new(commands, PacketSlice::Whole);
                *cached_commands = Arc::clone(commands);
                true
            }
            (
                Self::Image {
                    generation: cached, ..
                },
                CacheKey::Image(image),
            ) => cached == image.generation(),
            (
                Self::InnerCommands {
                    generation: cached_generation,
                    key: cached_key,
                    liveness: cached_liveness,
                    inner: cached_inner,
                },
                CacheKey::InnerCommands {
                    generation,
                    commands,
                    outer,
                },
            ) => {
                if cached_generation == *generation {
                    return true;
                }
                if cached_inner.commands() != outer.commands() {
                    return false;
                }
                *cached_generation = (*generation).clone();
                *cached_key = RetainedPacketKey::new(commands, PacketSlice::Inner);
                *cached_liveness = Arc::downgrade(commands);
                *cached_inner = outer.owned_commands();
                true
            }
            (Self::Packet { .. }, CacheKey::InnerCommands { .. } | CacheKey::Image(_))
            | (Self::InnerCommands { .. }, CacheKey::Packet { .. } | CacheKey::Image(_))
            | (Self::Image { .. }, CacheKey::Packet { .. } | CacheKey::InnerCommands { .. }) => {
                false
            }
        }
    }
}
