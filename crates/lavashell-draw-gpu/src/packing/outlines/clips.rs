// SPDX-License-Identifier: GPL-3.0-only
mod lists;

use crate::error::GpuDrawError;
use crate::frame_inputs::ExternalSamplingKey;
use crate::packing::axis_rrect::{AxisRrectGeometry, Containment};
use crate::packing::drawn_quads::DrawnQuads;
use crate::packing::needs::PieceNeeds;
use crate::packing::{Packing, entry_count};
use lavashell_draw::{ClipOutline, ClipSide, ClipStack, DrawError, PixelRect, Placement};
use lavashell_draw_shaders::ShaderFeature;
use lavashell_draw_shaders::records::{PlacementRecord, Words};
use lavashell_draw_shaders::shader_codes::{ClipOutlineKind, ShaderCode};
pub(in crate::packing) use lists::{
    BoxClipCoverage, ClipLists, ClipRegion, PackedClip, PlacementClipShape, box_clip_coverage,
};
use lists::{
    EdgeClips, FilteredRoundedClips, RoundedClip, clip_bounds, clip_bounds_intersection,
    clip_region_needs, edge_free_clip, effective_clip_quad, rounded_encloses,
};

fn has_rounded_clips(clip: ClipStack) -> bool {
    clip.shape_ids().len() > 0
}

impl<Sampling: ExternalSamplingKey> Packing<'_, Sampling> {
    fn is_box_only_clip(&self, clip: ClipStack) -> bool {
        !has_rounded_clips(clip) && self.shapes.outline_clips(clip).is_empty()
    }

    fn with_clip_lists<Value>(
        &mut self,
        clip: ClipStack,
        read: impl FnOnce(&ClipLists) -> Value,
    ) -> Result<Value, GpuDrawError> {
        if let Some(lists) = self.range().cached_clip_lists(clip) {
            return Ok(read(lists));
        }
        let lists = self.build_clip_lists(clip)?;
        let lists = self.range().insert_clip_lists(clip, lists);
        Ok(read(lists))
    }

    pub(in crate::packing) fn clip(
        &mut self,
        clip: Option<ClipStack>,
    ) -> Result<PackedClip, GpuDrawError> {
        let Some(clip) = clip else {
            return Ok(PackedClip::default());
        };
        if self.is_box_only_clip(clip) {
            return Ok(PackedClip {
                words: [0, 0, 1, self.empty_outline_clips()?],
                bounds: clip_bounds(clip)?,
                needs: PieceNeeds::default(),
            });
        }
        let ([rounded_at, outlines_at], count, needs) =
            self.with_clip_lists(clip, |lists| (lists.at, lists.rounded.len(), lists.needs))?;
        Ok(PackedClip {
            words: [rounded_at, entry_count(count)?, 1, outlines_at],
            bounds: clip_bounds(clip)?,
            needs,
        })
    }

    pub(in crate::packing) fn clip_needs_within(
        &mut self,
        clip: Option<ClipStack>,
        region: ClipRegion,
    ) -> Result<PieceNeeds, GpuDrawError> {
        let Some(clip) = clip else {
            return Ok(PieceNeeds::default());
        };
        if clip_bounds_intersection(clip, region.quad).is_none() {
            return Ok(PieceNeeds::default());
        }
        if self.is_box_only_clip(clip) {
            return clip_region_needs(None, clip, region);
        }
        self.with_clip_lists(clip, |lists| clip_region_needs(Some(lists), clip, region))?
    }

    pub(in crate::packing) fn clip_needs_within_drawn(
        &mut self,
        clip: ClipStack,
        quad: PixelRect,
        axis_shape: Option<AxisRrectGeometry>,
        drawn: &DrawnQuads,
    ) -> Result<PieceNeeds, GpuDrawError> {
        let evaluate = |lists: Option<&ClipLists>| -> Result<PieceNeeds, GpuDrawError> {
            let coarse =
                clip_region_needs(lists, clip, ClipRegion::with_axis_shape(quad, axis_shape))?;
            if coarse == PieceNeeds::default() || axis_shape.is_some() || drawn.len() <= 1 {
                return Ok(coarse);
            }
            let mut refined = PieceNeeds::default();
            for rect in drawn.iter() {
                refined = refined.and(clip_region_needs(lists, clip, ClipRegion::rect(rect))?);
            }
            Ok(refined)
        };
        if clip_bounds_intersection(clip, quad).is_none() {
            return Ok(PieceNeeds::default());
        }
        if self.is_box_only_clip(clip) {
            return evaluate(None);
        }
        self.with_clip_lists(clip, |lists| evaluate(Some(lists)))?
    }

    fn rounded_clips_enclose(
        &self,
        clip: ClipStack,
        target: ClipRegion,
    ) -> Result<Containment, DrawError> {
        if !has_rounded_clips(clip) {
            return Ok(Containment::Enclosed);
        }
        if let Some(lists) = self.range_ref().clip_lists(clip) {
            return Ok(if lists.remaining_rounded_count(target)? == 0 {
                Containment::Enclosed
            } else {
                Containment::Protruding
            });
        }
        for id in clip.shape_ids() {
            let shape = self.shapes.shape(id).ok_or(DrawError::MissingShape)?;
            let bands = shape.inscribed_bands()?;
            if rounded_encloses(bands, AxisRrectGeometry::of(shape), target)?
                == Containment::Protruding
            {
                return Ok(Containment::Protruding);
            }
        }
        Ok(Containment::Enclosed)
    }

    pub(in crate::packing) fn rounded_clips_enclose_quad(
        &self,
        clip: ClipStack,
        quad: PixelRect,
    ) -> Result<Containment, DrawError> {
        if !has_rounded_clips(clip) {
            return Ok(Containment::Enclosed);
        }
        let effective = ClipRegion::rect(effective_clip_quad(clip, quad));
        self.rounded_clips_enclose(clip, effective)
    }

    pub(in crate::packing) fn sharp_clip_within(
        &mut self,
        clip: ClipStack,
        quad: PixelRect,
    ) -> Result<PackedClip, GpuDrawError> {
        edge_free_clip(
            clip,
            quad,
            || self.empty_outline_clips(),
            PieceNeeds::default(),
        )
    }

    pub(in crate::packing) fn box_clip_with_bounds(
        &mut self,
        clip: PackedClip,
        bounds: [f32; 4],
    ) -> Result<PackedClip, GpuDrawError> {
        if clip.has_box_clip() {
            Ok(clip.intersect_box_bounds(bounds)?)
        } else {
            Ok(PackedClip {
                words: [0, 0, 1, self.empty_outline_clips()?],
                bounds,
                needs: clip.needs,
            })
        }
    }

    pub(in crate::packing) fn placement_clip_shape_within(
        &self,
        placement: Placement,
        local: ClipRegion,
    ) -> Result<PlacementClipShape, GpuDrawError> {
        let Some(clip) = placement.clip() else {
            return Ok(PlacementClipShape::BoxOnly);
        };
        if !self.shapes.outline_clips(clip).is_empty() {
            return Ok(PlacementClipShape::Curved);
        }
        let Some(target) = local.placed_by(placement) else {
            return Ok(PlacementClipShape::BoxOnly);
        };
        Ok(match self.rounded_clips_enclose(clip, target)? {
            Containment::Enclosed => PlacementClipShape::BoxOnly,
            Containment::Protruding => PlacementClipShape::Curved,
        })
    }

    pub(in crate::packing) fn clip_if_edge_free(
        &mut self,
        clip: Option<ClipStack>,
        quad: PixelRect,
    ) -> Result<Option<PackedClip>, GpuDrawError> {
        let Some(clip) = clip else {
            return Ok(Some(PackedClip::default()));
        };
        if self.is_box_only_clip(clip) {
            return edge_free_clip(
                clip,
                quad,
                || self.empty_outline_clips(),
                PieceNeeds::default(),
            )
            .map(Some);
        }
        let Some(lists) = self.range().cached_clip_lists(clip) else {
            return Ok(None);
        };
        if lists.edge_clips(ClipRegion::rect(effective_clip_quad(clip, quad)))?
            == EdgeClips::Present
        {
            return Ok(None);
        }
        let outlines_at = lists.at[1];
        edge_free_clip(clip, quad, || Ok(outlines_at), PieceNeeds::default()).map(Some)
    }

    pub(in crate::packing) fn clip_within(
        &mut self,
        clip: Option<ClipStack>,
        region: ClipRegion,
    ) -> Result<PackedClip, GpuDrawError> {
        let Some(clip) = clip else {
            return Ok(PackedClip::default());
        };
        if self.is_box_only_clip(clip) {
            return edge_free_clip(
                clip,
                region.quad,
                || self.empty_outline_clips(),
                PieceNeeds::default(),
            );
        }
        let mut scratch = std::mem::take(&mut self.data.filtered_clip_scratch);
        let result = self.pack_filtered_clip(clip, region, &mut scratch);
        self.data.filtered_clip_scratch = scratch;
        result
    }

    fn pack_filtered_clip(
        &mut self,
        clip: ClipStack,
        region: ClipRegion,
        scratch: &mut Vec<u32>,
    ) -> Result<PackedClip, GpuDrawError> {
        let target =
            ClipRegion::with_axis_shape(effective_clip_quad(clip, region.quad), region.axis_shape);
        let filtered = self.with_clip_lists(clip, |lists| lists.filter_for(target, scratch))??;
        match filtered {
            FilteredRoundedClips::None {
                outlines_at,
                outline_needs,
            } => edge_free_clip(clip, region.quad, || Ok(outlines_at), outline_needs),
            FilteredRoundedClips::All {
                at: [rounded_at, outlines_at],
                count,
                needs,
            } => Ok(PackedClip {
                words: [rounded_at, entry_count(count)?, 1, outlines_at],
                bounds: clip_bounds(clip)?,
                needs,
            }),
            FilteredRoundedClips::Subset {
                outlines_at,
                outline_needs,
            } => {
                let count = entry_count(scratch.len())?;
                let rounded_at = self.filtered_rounded_clips(scratch)?;
                let rounded_needs = PieceNeeds::regions(ShaderFeature::Edges, count);
                Ok(PackedClip {
                    words: [rounded_at, count, 1, outlines_at],
                    bounds: clip_bounds(clip)?,
                    needs: rounded_needs.and(outline_needs).clipped(),
                })
            }
        }
    }

    fn empty_outline_clips(&mut self) -> Result<u32, GpuDrawError> {
        if let Some(at) = self.range_ref().empty_outlines_at {
            self.range().mark_reused_geometry_record();
            return Ok(at);
        }
        let at = self.range().words.push(&[0_u32; 4])?;
        self.range().empty_outlines_at = Some(at);
        Ok(at)
    }

    fn build_clip_lists(&mut self, clip: ClipStack) -> Result<ClipLists, GpuDrawError> {
        let (rounded_at, rounded_needs, rounded) = self.rounded_clips(clip)?;
        let (outlines_at, outline_needs, cutout_holes) = self.outline_clips(clip)?;
        Ok(ClipLists {
            at: [rounded_at, outlines_at],
            needs: rounded_needs.and(outline_needs).clipped(),
            outline_needs,
            rounded,
            cutout_holes,
        })
    }

    fn filtered_rounded_clips(&mut self, outlines: &[u32]) -> Result<u32, GpuDrawError> {
        if let Some(&at) = self.range_ref().filtered_clips_at.get(outlines) {
            self.range().mark_reused_geometry_record();
            return Ok(at);
        }
        let at = (self.range().words).extend(outlines.iter().map(|&outline| [outline, 0, 0, 0]))?;
        self.range()
            .filtered_clips_at
            .extend([(outlines.to_vec(), at)]);
        Ok(at)
    }

    pub(in crate::packing) fn clip_cutout_holes(&self, clip: Option<ClipStack>) -> &[PixelRect] {
        let Some(clip) = clip else {
            return &[];
        };
        if self.shapes.outline_clips(clip).is_empty() {
            return &[];
        }
        self.range_ref()
            .clip_lists(clip)
            .map_or(&[], |lists| lists.cutout_holes.as_slice())
    }

    pub(in crate::packing) fn placement(
        &mut self,
        placement: Placement,
    ) -> Result<[u32; 4], GpuDrawError> {
        if let Some(at) = self.range().placement_at.get(&placement) {
            return Ok([*at, 0, 0, 0]);
        }
        let at = if let Some(at) = self.range().header_record(placement)? {
            at
        } else {
            let record = self.placement_record(placement)?;
            self.range().words.push(&record)?
        };
        self.range().placement_at.extend([(placement, at)]);
        Ok([at, 0, 0, 0])
    }

    pub(in crate::packing) fn placement_record(
        &mut self,
        placement: Placement,
    ) -> Result<PlacementRecord, GpuDrawError> {
        let clip = self.clip(placement.clip())?;
        let [x, y] = placement.offset();
        Ok(PlacementRecord {
            offset: [x, y, 0, 0],
            clips: clip.words,
            clip_bounds: clip.bounds,
        })
    }

    fn rounded_clips(
        &mut self,
        clip: ClipStack,
    ) -> Result<(u32, PieceNeeds, Vec<RoundedClip>), GpuDrawError> {
        let mut rounded = Vec::with_capacity(clip.shape_ids().len());
        for id in clip.shape_ids() {
            let outline = self.outline(id)?;
            rounded.push(RoundedClip {
                outline_at: outline.at,
                bands: outline.inscribed_bands,
                axis: outline.axis,
            });
        }
        let needs = if rounded.is_empty() {
            PieceNeeds::default()
        } else {
            PieceNeeds::regions(ShaderFeature::Edges, entry_count(rounded.len())?)
        };
        let at =
            (self.range().words).extend(rounded.iter().map(|entry| [entry.outline_at, 0, 0, 0]))?;
        Ok((at, needs, rounded))
    }

    fn outline_clips(
        &mut self,
        clip: ClipStack,
    ) -> Result<(u32, PieceNeeds, Vec<PixelRect>), GpuDrawError> {
        let clips = self.clips_of(clip);
        if clips.is_empty() {
            return Ok((
                self.empty_outline_clips()?,
                PieceNeeds::default(),
                Vec::new(),
            ));
        }
        let mut needs = PieceNeeds::default();
        let mut cutout_holes = Vec::new();
        let entries = (clips.iter())
            .map(|clip| {
                let side = clip.side().code();
                Ok(match clip.outline() {
                    ClipOutline::RoundedRect(id) => {
                        needs = needs.and(PieceNeeds::regions(ShaderFeature::Edges, 1));
                        let outline = self.outline(*id)?;
                        if clip.side() == ClipSide::Outside
                            && let Some(hole) = outline.hole
                        {
                            cutout_holes.push(hole);
                        }
                        [ClipOutlineKind::RoundedRect.code(), outline.at, side, 0]
                    }
                    ClipOutline::Path(path) => {
                        needs = needs.and(PieceNeeds::regions(ShaderFeature::Paths, 1));
                        [
                            ClipOutlineKind::Path.code(),
                            self.path(path)?,
                            side,
                            path.rule().code(),
                        ]
                    }
                    ClipOutline::Field(field) => {
                        let queried = match clip.side() {
                            ClipSide::Inside => field.bounds(),
                            ClipSide::Outside => field.reached(),
                        };
                        let packed = self.field(field, queried)?;
                        needs = needs.and(packed.needs);
                        [ClipOutlineKind::Field.code(), packed.at, side, 0]
                    }
                })
            })
            .collect::<Result<Vec<Words>, GpuDrawError>>()?;
        let header = [entry_count(entries.len())?, 0, 0, 0];
        let at = (self.range().words).extend(std::iter::once(header).chain(entries))?;
        Ok((at, needs, cutout_holes))
    }
}
