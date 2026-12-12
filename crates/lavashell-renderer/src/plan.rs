// SPDX-License-Identifier: GPL-3.0-only

use crate::bridge::{self, BridgeError, LeafPlacement, Recording, TransformMapping};
use crate::cached_paths::CachedPaths;
use crate::decoded_images::DecodedImages;
use crate::effect_registry::EffectRegistry;
use crate::failure::{DrawFailure, Failures};
use crate::packet_cache::{CacheKey, PacketCache, RecordedScale, SurfacePacketCache};
use crate::paint::StreamFrames;
use crate::shader_fills::ShaderFills;
use crate::source_filters::SourceFilters;
use crate::text::TextPainting;
use lavashell_core::geometry::Point;
use lavashell_core::scene::Affine;
use lavashell_core::scene::tree::{
    GroupScope, GroupValues, ImageLeaf, LeafContent, NamespaceId, NodeKey, Packet, PaintVisitor,
    PlacedLeaf, Presented,
};
use lavashell_core::surface::SurfaceId;
use lavashell_core::units::Dp;
use lavashell_draw::{AffineTransform, LeafDraft, RetainedLeaf};

pub(crate) enum Planned<'a> {
    Group {
        values: GroupValues,
        placement: LeafPlacement,
        steps: Vec<Planned<'a>>,
    },
    Retained(RetainedLeaf),
    TransformedRetained {
        transform: AffineTransform,
        leaf: RetainedLeaf,
    },
    Recorded {
        content: LeafContent<'a>,
        placement: LeafPlacement,
    },
}

#[derive(Clone, Copy)]
pub(crate) struct LeafRecorder<'r> {
    pub surface: SurfaceId,
    pub failures: &'r Failures,
    pub streams: &'r StreamFrames,
    pub effects: &'r EffectRegistry,
    pub source_filters: &'r SourceFilters,
    pub shader_fills: &'r ShaderFills,
    pub text: &'r TextPainting,
    pub images: &'r DecodedImages,
    pub paths: &'r CachedPaths,
}

impl LeafRecorder<'_> {
    pub fn record_steps(self, steps: &[Planned<'_>], leaf: &mut LeafDraft) {
        for step in steps {
            match step {
                Planned::Group {
                    values,
                    placement,
                    steps,
                } => {
                    if let Err(failure) = self.record_group(values, *placement, steps, leaf) {
                        self.failures.record_caused(failure.failure(), &failure);
                    }
                }
                Planned::Retained(retained) => leaf.place_retained(retained),
                Planned::TransformedRetained {
                    transform,
                    leaf: retained,
                } => leaf.transformed(*transform, |inner| inner.place_retained(retained)),
                Planned::Recorded { content, placement } => {
                    Recording::new(self, *placement).record_content(*content, leaf);
                }
            }
        }
    }

    fn record_group(
        self,
        values: &GroupValues,
        placement: LeafPlacement,
        steps: &[Planned<'_>],
        leaf: &mut LeafDraft,
    ) -> Result<(), BridgeError> {
        let transform = match bridge::transform_mapping(values.transform)? {
            TransformMapping::Shown(transform) => transform,
            TransformMapping::Collapsed => return Ok(()),
        };
        let clip = values.clip.map(bridge::rounded_rect).transpose()?;
        let mut recorded = Ok(());
        leaf.transformed(transform, |moved| {
            let mut inside = |shown: &mut LeafDraft| {
                recorded = self.record_faded(values, placement, steps, shown);
            };
            match clip {
                Some(clip) => moved.clipped(clip, inside),
                None => inside(moved),
            }
        });
        recorded
    }

    fn record_faded(
        self,
        values: &GroupValues,
        placement: LeafPlacement,
        steps: &[Planned<'_>],
        leaf: &mut LeafDraft,
    ) -> Result<(), BridgeError> {
        let scope = values.scope.as_deref();
        let Some(opacity) = values.fade() else {
            return self.record_scoped(scope, placement, steps, leaf);
        };
        let mut scoped = Ok(());
        bridge::record_opacity(opacity, leaf, |group| {
            scoped = self.record_scoped(scope, placement, steps, group);
        })?;
        scoped
    }

    fn record_scoped(
        self,
        scope: Option<&GroupScope>,
        placement: LeafPlacement,
        steps: &[Planned<'_>],
        leaf: &mut LeafDraft,
    ) -> Result<(), BridgeError> {
        let Some(scope) = scope else {
            self.record_steps(steps, leaf);
            return Ok(());
        };
        Recording::new(self, placement).record_group_scope(scope, leaf, |inner| {
            self.record_steps(steps, inner);
        })
    }
}

struct GroupFrame<'a> {
    values: Option<(GroupValues, LeafPlacement)>,
    steps: Vec<Planned<'a>>,
}

struct Walk<'p, 'a> {
    recorder: LeafRecorder<'p>,
    tree: Presented<'a>,
    dp_to_output: Affine,
    cache: SurfacePacketCache<'p>,
    frame: GroupFrame<'a>,
}

pub(crate) fn plan<'a>(
    recorder: LeafRecorder<'_>,
    tree: Presented<'a>,
    dp_to_output: Affine,
    cache: &mut PacketCache,
) -> Vec<Planned<'a>> {
    let mut walk = Walk {
        recorder,
        tree,
        dp_to_output,
        cache: cache.surface(recorder.surface),
        frame: GroupFrame {
            values: None,
            steps: Vec::new(),
        },
    };
    tree.paint_order().walk(&mut walk);
    let Walk {
        frame, mut cache, ..
    } = walk;
    cache.retain_live(|key| tree.contains_node(key));
    frame.steps
}

impl<'a> Walk<'_, 'a> {
    fn open(&mut self, values: Option<(GroupValues, LeafPlacement)>) -> GroupFrame<'a> {
        let inner = GroupFrame {
            values,
            steps: Vec::new(),
        };
        std::mem::replace(&mut self.frame, inner)
    }

    fn push_recorded(&mut self, content: LeafContent<'a>, placement: LeafPlacement) {
        self.frame
            .steps
            .push(Planned::Recorded { content, placement });
    }

    fn retain(
        &mut self,
        key: NodeKey,
        cache_key: &CacheKey<'_>,
        placement: LeafPlacement,
        record: impl FnOnce(&Recording<'_>, &mut LeafDraft),
    ) -> Option<RetainedLeaf> {
        if let Some(cached) = self.cache.leaf(key, cache_key, placement) {
            return Some(cached);
        }
        let recording = Recording::new(self.recorder, placement);
        let recorded = match self.cache.resident_id(key) {
            Some(resident_id) => RetainedLeaf::record_with_resident_id(resident_id, |draft| {
                record(&recording, draft);
            }),
            None => RetainedLeaf::record(|draft| record(&recording, draft)),
        };
        let retained = match recorded {
            Ok(retained) => retained,
            Err(failure) => {
                (self.recorder.failures).record_caused(DrawFailure::of(&failure), &failure);
                return None;
            }
        };
        let recorded_scale = if recording.depends_on_scale() {
            RecordedScale::PixelsPerDp(placement.pixels_per_dp)
        } else {
            RecordedScale::Any
        };
        (self.cache).keep(key, cache_key, recorded_scale, retained.clone());
        Some(retained)
    }
}

impl<'a> PaintVisitor<'a> for Walk<'_, 'a> {
    type Saved = GroupFrame<'a>;

    fn group(&mut self, key: NodeKey, mut values: GroupValues, world: Affine) -> GroupFrame<'a> {
        let output = self.dp_to_output.then(world);
        if self.tree.snaps_group_translation(key) {
            values.transform = snap_translation_to_pixels(values.transform, output);
        }
        let placement = LeafPlacement {
            pixels_per_dp: output.stretch(),
        };
        self.open(Some((values, placement)))
    }

    fn graft(&mut self, _: NodeKey, _: NamespaceId) -> GroupFrame<'a> {
        self.open(None)
    }

    fn leaf(&mut self, leaf: PlacedLeaf<'a>) {
        let world = self.dp_to_output.then(leaf.world);
        match bridge::transform_mapping(world) {
            Ok(TransformMapping::Collapsed) => {
                return;
            }
            Ok(TransformMapping::Shown(_)) => {}
            Err(_reported_where_the_frame_composes_it) => {}
        }
        let placement = LeafPlacement {
            pixels_per_dp: world.stretch(),
        };
        let cacheable = match leaf.content {
            LeafContent::Packet(packet) if packet.footprint().cacheable => {
                CacheableLeaf::Packet(packet)
            }
            LeafContent::Image(image) => CacheableLeaf::Image(image),
            LeafContent::Packet(_) | LeafContent::Stream(_) => {
                self.cache.stats.uncached_leaves += 1;
                self.push_recorded(leaf.content, placement);
                return;
            }
        };
        if !self.cache.is_enabled() {
            self.cache.stats.cache_misses += 1;
            self.push_recorded(leaf.content, placement);
            return;
        }
        let cache_key = match cacheable {
            CacheableLeaf::Packet(packet) => {
                if let Some(outer) = packet.outer_rigid_transform()
                    && let Ok(TransformMapping::Shown(transform)) =
                        bridge::transform_mapping(outer.transform())
                {
                    let cache_key = CacheKey::InnerCommands {
                        generation: packet.generation(),
                        commands: packet.commands(),
                        outer,
                    };
                    if let Some(retained) =
                        self.retain(leaf.key, &cache_key, placement, |recording, draft| {
                            recording.record_commands(outer.commands(), draft);
                        })
                    {
                        self.frame.steps.push(Planned::TransformedRetained {
                            transform,
                            leaf: retained,
                        });
                    }
                    return;
                }
                CacheKey::Packet {
                    generation: packet.generation(),
                    commands: packet.commands(),
                }
            }
            CacheableLeaf::Image(image) => CacheKey::Image(image),
        };
        if let Some(retained) = self.retain(leaf.key, &cache_key, placement, |recording, draft| {
            recording.record_content(leaf.content, draft);
        }) {
            self.frame.steps.push(Planned::Retained(retained));
        }
    }

    fn exit(&mut self, outer: GroupFrame<'a>) {
        let inner = std::mem::replace(&mut self.frame, outer);
        match inner.values {
            Some((values, placement)) => self.frame.steps.push(Planned::Group {
                values,
                placement,
                steps: inner.steps,
            }),
            None => self.frame.steps.extend(inner.steps),
        }
    }
}

fn snap_translation_to_pixels(transform: Affine, output: Affine) -> Affine {
    let unit = 1.0_f64.to_bits();
    let is_pure_translation = transform.xx.to_bits() == unit
        && transform.xy == 0.0
        && transform.yx == 0.0
        && transform.yy.to_bits() == unit;
    let is_axis_aligned_output =
        output.xy == 0.0 && output.yx == 0.0 && output.xx != 0.0 && output.yy != 0.0;
    if !is_pure_translation || !is_axis_aligned_output {
        return transform;
    }
    let tx = (transform.translation.x.get() * output.xx).round() / output.xx;
    let ty = (transform.translation.y.get() * output.yy).round() / output.yy;
    if tx.is_finite() && ty.is_finite() {
        Affine::translate(Point::new(Dp::new(tx), Dp::new(ty)))
    } else {
        transform
    }
}

enum CacheableLeaf<'a> {
    Packet(&'a Packet),
    Image(&'a ImageLeaf),
}

#[cfg(test)]
mod tests;
