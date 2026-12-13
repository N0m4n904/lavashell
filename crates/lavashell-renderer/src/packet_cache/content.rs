// SPDX-License-Identifier: GPL-3.0-only
use super::CacheKey;
use lavashell_core::geometry::Rect;
use lavashell_core::image::ImageLiveness;
use lavashell_core::scene::DrawCommand;
use lavashell_core::scene::tree::{ContentGeneration, InnerCommands};
use lavashell_ids::UniqueId;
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

pub(super) struct ImageMeta {
    pub(super) liveness: ImageLiveness,
    pub(super) destination: Rect,
    pub(super) frame: Rect,
}

pub(super) enum CachedContent {
    Packet {
        generation: ContentGeneration,
        key: RetainedPacketKey,
        liveness: Weak<[DrawCommand]>,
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
                liveness: Arc::downgrade(commands),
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

    pub(super) fn match_and_refresh(&mut self, wanted: &CacheKey<'_>) -> bool {
        match (self, wanted) {
            (
                Self::Packet {
                    generation: cached, ..
                },
                CacheKey::Packet { generation, .. },
            ) => cached == *generation,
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
