// SPDX-License-Identifier: GPL-3.0-only

use crate::bridge::{
    self, BridgeError, GradientPaints, LeafPlacement, Recording, TransformMapping,
};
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
    PlacedGroup, PlacedLeaf, Presented,
};
use lavashell_core::surface::SurfaceId;
use lavashell_core::units::Dp;
use lavashell_draw::{AffineTransform, LeafDraft, RetainedLeaf};

enum Planned<'a> {
    Group {
        values: GroupValues,
        placement: LeafPlacement,
        children: usize,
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

pub(crate) struct PlannedSteps<'a>(Vec<Planned<'a>>);

impl PlannedSteps<'_> {
    pub(crate) fn len(&self) -> usize {
        self.0.len()
    }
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
    pub gradients: &'r GradientPaints,
}

impl LeafRecorder<'_> {
    pub fn record_steps(self, steps: &PlannedSteps<'_>, leaf: &mut LeafDraft) {
        self.record_slice(&steps.0, leaf);
    }

    fn record_slice(self, mut steps: &[Planned<'_>], leaf: &mut LeafDraft) {
        while let Some((step, rest)) = steps.split_first() {
            match step {
                Planned::Group {
                    values,
                    placement,
                    children,
                } => {
                    let (body, after) = rest.split_at(*children);
                    if let Err(failure) = self.record_group(values, *placement, body, leaf) {
                        self.failures.record_caused(failure.failure(), &failure);
                    }
                    steps = after;
                }
                Planned::Retained(retained) => {
                    leaf.place_retained(retained);
                    steps = rest;
                }
                Planned::TransformedRetained {
                    transform,
                    leaf: retained,
                } => {
                    leaf.transformed(*transform, |inner| inner.place_retained(retained));
                    steps = rest;
                }
                Planned::Recorded { content, placement } => {
                    Recording::new(self, *placement).record_content(*content, leaf);
                    steps = rest;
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
            self.record_slice(steps, leaf);
            return Ok(());
        };
        Recording::new(self, placement).record_group_scope(scope, leaf, |inner| {
            self.record_slice(steps, inner);
        })
    }
}

struct Walk<'p, 'a> {
    recorder: LeafRecorder<'p>,
    dp_to_output: Affine,
    cache: SurfacePacketCache<'p>,
    steps: Vec<Planned<'a>>,
}

pub(crate) fn plan<'a>(
    recorder: LeafRecorder<'_>,
    tree: Presented<'a>,
    dp_to_output: Affine,
    cache: &mut PacketCache,
    capacity: usize,
) -> PlannedSteps<'a> {
    let mut walk = Walk {
        recorder,
        dp_to_output,
        cache: cache.surface(recorder.surface),
        steps: Vec::with_capacity(capacity),
    };
    tree.paint_order().walk(&mut walk);
    let Walk {
        steps, mut cache, ..
    } = walk;
    cache.retain_live(|key| tree.contains_node(key));
    PlannedSteps(steps)
}

impl<'a> Walk<'_, 'a> {
    fn push_recorded(&mut self, content: LeafContent<'a>, placement: LeafPlacement) {
        self.steps.push(Planned::Recorded { content, placement });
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
        let paragraphs = recording.into_retained_paragraphs();
        (self.cache).keep(key, cache_key, recorded_scale, retained.clone(), paragraphs);
        Some(retained)
    }
}

impl<'a> PaintVisitor<'a> for Walk<'_, 'a> {
    type Saved = Option<usize>;

    fn group(&mut self, mut group: PlacedGroup) -> Option<usize> {
        let output = self.dp_to_output.then(group.world);
        if group.snaps_translation {
            group.values.transform = snap_translation_to_pixels(group.values.transform, output);
        }
        let placement = LeafPlacement {
            pixels_per_dp: output.stretch(),
        };
        let start = self.steps.len();
        self.steps.push(Planned::Group {
            values: group.values,
            placement,
            children: 0,
        });
        Some(start)
    }

    fn graft(&mut self, _: NodeKey, _: NamespaceId) -> Option<usize> {
        None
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
                        self.steps.push(Planned::TransformedRetained {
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
            self.steps.push(Planned::Retained(retained));
        }
    }

    fn exit(&mut self, saved: Option<usize>) {
        if let Some(start) = saved {
            let children = self.steps.len() - start - 1;
            if let Some(Planned::Group { children: slot, .. }) = self.steps.get_mut(start) {
                *slot = children;
            }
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
