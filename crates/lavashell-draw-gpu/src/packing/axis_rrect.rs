// SPDX-License-Identifier: GPL-3.0-only
mod band_split;
mod bands;
mod clipped;
mod geometry;
mod radial_disk;
mod split;

pub(crate) use geometry::AxisRrectGeometry;
pub(in crate::packing) use geometry::Containment;

use super::Packing;
use super::drawn_quads::DrawnQuads;
use super::geometry::{OpPiece, covered_hole, instance_quads, quads_bounds_f32};
use super::needs::PieceNeeds;
use super::outlines::{ClipRegion, PackedClip, PlacementClipShape, rect_shape_words_for};
use crate::error::GpuDrawError;
use crate::frame_inputs::ExternalSamplingKey;
use crate::word_space::{narrow_to_f32, rect_edges};
use lavashell_draw::{
    DrawError, PixelRect, Placement, PrimitiveOp, PrimitivePaint, PrimitiveShape, ShapeId,
};
use lavashell_draw_shaders::records::{AxisRrectRecord, InstanceRecord, Words};
use lavashell_draw_shaders::shader_codes::{ShaderCode, ShapeKind};
use lavashell_draw_shaders::{Coverage, ShaderFeature};

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(super) enum AxisPlacementDependence {
    #[default]
    None,
    RequiresBoxPlacementClip(ClipRegion),
    BlockedByCurvedPlacementClip(ClipRegion),
    PromotedPlacementClip(ClipRegion),
}

#[derive(Clone, Copy)]
pub(super) struct PromotedAxisShape {
    pub(super) packed: PackedAxisRrect,
    pub(super) geometry: AxisRrectGeometry,
    pub(super) record: AxisRrectRecord,
}

pub(super) enum AxisPackOutcome<Sampling> {
    Packed(Vec<OpPiece<Sampling>>),
    BlockedByCurvedClips(ClipRegion),
    Ineligible,
}

#[derive(Clone, Copy)]
pub(super) struct AxisPieceDomain<'clip> {
    pub(super) quad: PixelRect,
    pub(super) clip: PackedClip,
    pub(super) clip_holes: &'clip [PixelRect],
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct PackedAxisRrect {
    pub(super) at: u32,
    pub(super) is_sharp: bool,
}

pub(super) struct AxisQuadSplit {
    pub(super) interior: Vec<PixelRect>,
    pub(super) rim: Vec<PixelRect>,
}

pub(super) fn split_axis_quads_for(
    geometry: &AxisRrectGeometry,
    record: AxisRrectRecord,
    quads: &[PixelRect],
) -> Result<AxisQuadSplit, DrawError> {
    let narrowed = AxisRrectGeometry::from_record(record);
    let split = split::split_axis_quads(geometry, &narrowed, quads)?;
    Ok(AxisQuadSplit {
        interior: split.interior,
        rim: split.rim,
    })
}

impl<Sampling: ExternalSamplingKey> Packing<'_, Sampling> {
    pub(super) fn placement_local_axis_clips(
        &self,
        placement: Placement,
    ) -> Option<impl Iterator<Item = (ShapeId, AxisRrectGeometry)> + '_> {
        let clip = placement.clip()?;
        if !self.shapes.outline_clips(clip).is_empty() {
            return None;
        }
        let neg_offset = placement.offset().map(|coord| -f64::from(coord));
        Some(clip.shape_ids().filter_map(move |id| {
            let local = AxisRrectGeometry::of(self.shapes.shape(id)?)?.translated(neg_offset)?;
            Some((id, local))
        }))
    }

    pub(super) fn store_axis_rrect(
        &mut self,
        id: ShapeId,
        record: AxisRrectRecord,
        is_sharp: bool,
    ) -> Result<PackedAxisRrect, GpuDrawError> {
        if let Some(&packed) = self.range_ref().axis_rrect_at.get(&id) {
            self.range().mark_reused_geometry_record();
            return Ok(packed);
        }
        let at = self.range().words.push(&record)?;
        let packed = PackedAxisRrect { at, is_sharp };
        self.range().axis_rrect_at.extend([(id, packed)]);
        Ok(packed)
    }

    pub(super) fn store_axis_rrect_for(
        &mut self,
        id: Option<ShapeId>,
        record: AxisRrectRecord,
        is_sharp: bool,
    ) -> Result<PackedAxisRrect, GpuDrawError> {
        match id {
            Some(id) => self.store_axis_rrect(id, record, is_sharp),
            None => Ok(PackedAxisRrect {
                at: self.range().words.push(&record)?,
                is_sharp,
            }),
        }
    }

    pub(super) fn try_axis_shape_pieces(
        &mut self,
        op: &PrimitiveOp,
        domain: AxisPieceDomain<'_>,
    ) -> Result<AxisPackOutcome<Sampling>, GpuDrawError> {
        if domain.clip.needs != PieceNeeds::default() {
            return self.try_clipped_axis_shape_pieces(op, domain);
        }
        match op.shape() {
            PrimitiveShape::RoundedRect(shape_id) => {
                self.try_axis_rounded_rect_pieces(op, *shape_id, domain)
            }
            PrimitiveShape::Band { outer, inner } => {
                self.try_axis_band_pieces(op, *outer, *inner, domain)
            }
            _ => Ok(AxisPackOutcome::Ineligible),
        }
    }

    fn try_axis_rounded_rect_pieces(
        &mut self,
        op: &PrimitiveOp,
        shape_id: ShapeId,
        domain: AxisPieceDomain<'_>,
    ) -> Result<AxisPackOutcome<Sampling>, GpuDrawError> {
        let shape = self.shape(shape_id)?;
        let Some(geometry) = AxisRrectGeometry::of(&shape) else {
            return Ok(AxisPackOutcome::Ineligible);
        };
        let Some((record, is_sharp)) = geometry.record()? else {
            return Ok(AxisPackOutcome::Ineligible);
        };
        let region = ClipRegion::axis_rrect(domain.quad, geometry);
        if is_sharp {
            let dependence = if domain.clip_holes.is_empty() {
                match self.placement_clip_shape_within(op.placement(), region)? {
                    PlacementClipShape::BoxOnly => {
                        AxisPlacementDependence::RequiresBoxPlacementClip(region)
                    }
                    PlacementClipShape::Curved => {
                        if let AxisPackOutcome::Packed(pieces) =
                            self.try_promoted_sharp_rect(op, shape_id, None, domain)?
                        {
                            return Ok(AxisPackOutcome::Packed(pieces));
                        }
                        AxisPlacementDependence::BlockedByCurvedPlacementClip(region)
                    }
                }
            } else {
                AxisPlacementDependence::None
            };
            let packed = self.store_axis_rrect(shape_id, record, true)?;
            let quads = instance_quads(domain.quad, None, domain.clip_holes);
            if quads.is_empty() {
                return Ok(AxisPackOutcome::Packed(Vec::new()));
            }
            let shape = rect_shape_words_for(packed.at, record.bounds, &quads)?;
            let pieces = self.pack_axis_quads(
                op,
                shape,
                &quads,
                domain.clip,
                PieceNeeds::default(),
                dependence,
            )?;
            return Ok(AxisPackOutcome::Packed(pieces));
        }
        if self.placement_clip_shape_within(op.placement(), region)? != PlacementClipShape::BoxOnly
        {
            return Ok(AxisPackOutcome::BlockedByCurvedClips(region));
        }
        let packed = self.store_axis_rrect(shape_id, record, false)?;
        let quads = instance_quads(domain.quad, None, domain.clip_holes);
        if quads.is_empty() {
            return Ok(AxisPackOutcome::Packed(Vec::new()));
        }
        let clip = domain.clip.without_redundant_box_clip(record.bounds);
        let dependence = AxisPlacementDependence::RequiresBoxPlacementClip(region);
        let promoted = PromotedAxisShape {
            packed,
            geometry,
            record,
        };
        if let Some(pieces) = self.try_radial_disk_pieces(op, promoted, &quads, clip, dependence)? {
            return Ok(AxisPackOutcome::Packed(pieces));
        }
        let split = split_axis_quads_for(&geometry, record, &quads)?;
        let pieces = self.pack_split_axis_pieces(op, packed, record, &split, clip, dependence)?;
        Ok(AxisPackOutcome::Packed(pieces))
    }

    fn try_radial_disk_pieces(
        &mut self,
        op: &PrimitiveOp,
        shape: PromotedAxisShape,
        quads: &[PixelRect],
        clip: PackedClip,
        dependence: AxisPlacementDependence,
    ) -> Result<Option<Vec<OpPiece<Sampling>>>, GpuDrawError> {
        let narrowed = AxisRrectGeometry::from_record(shape.record);
        let Some(disk) =
            radial_disk::zero_edge_radial_disk(op, &shape.geometry, &narrowed, self.working_space)
        else {
            return Ok(None);
        };
        let cover = radial_disk::cover_disk_with_rects(disk, quads)?;
        if cover.is_empty() {
            return Ok(Some(Vec::new()));
        }
        let clip = match quads_bounds_f32(cover.iter().copied())? {
            Some(bounds) => clip.without_redundant_box_clip(bounds),
            None => clip,
        };
        let shape_words = rect_shape_words_for(
            shape.packed.at,
            disk.effective_bounds(shape.record.bounds),
            &cover,
        )?;
        let pieces = self.pack_axis_quads(
            op,
            shape_words,
            &cover,
            clip,
            PieceNeeds::default(),
            dependence,
        )?;
        Ok(Some(pieces))
    }

    pub(super) fn must_keep_op_together(&self, op: &PrimitiveOp) -> bool {
        matches!(op.paint(), PrimitivePaint::Program(_))
            || self
                .dual_source
                .route(op.blend(), Coverage::Shared)
                .reads_destination()
    }

    pub(super) fn pack_promoted_axis_rrect(
        &mut self,
        op: &PrimitiveOp,
        promoted: PromotedAxisShape,
        clip: PackedClip,
        quad: PixelRect,
        dependence: AxisPlacementDependence,
    ) -> Result<Vec<OpPiece<Sampling>>, GpuDrawError> {
        if let Some(pieces) =
            self.try_radial_disk_pieces(op, promoted, &[quad], clip, dependence)?
        {
            return Ok(pieces);
        }
        let split = split_axis_quads_for(&promoted.geometry, promoted.record, &[quad])?;
        if split.interior.is_empty() && split.rim.is_empty() {
            return Ok(Vec::new());
        }
        let clip = match quads_bounds_f32(split.interior.iter().chain(&split.rim).copied())? {
            Some(bounds) => clip.without_redundant_box_clip(bounds),
            None => clip,
        };
        self.pack_split_axis_pieces(
            op,
            promoted.packed,
            promoted.record,
            &split,
            clip,
            dependence,
        )
    }

    fn pack_split_axis_pieces(
        &mut self,
        op: &PrimitiveOp,
        packed: PackedAxisRrect,
        record: AxisRrectRecord,
        split: &AxisQuadSplit,
        clip: PackedClip,
        dependence: AxisPlacementDependence,
    ) -> Result<Vec<OpPiece<Sampling>>, GpuDrawError> {
        let all_quads: DrawnQuads = (split.interior.iter().chain(&split.rim).copied()).collect();
        if all_quads.bounds().is_none() {
            return Ok(Vec::new());
        }
        let template = self.instance_template(op, clip)?;
        let rect_shape = (!split.interior.is_empty())
            .then(|| rect_shape_words_for(packed.at, record.bounds, &split.interior))
            .transpose()?;
        let rect_needs = template.needs;
        let rim_shape = [ShapeKind::AxisRoundedRect.code(), packed.at, 0, 0];
        let rim_needs = template
            .needs
            .and(PieceNeeds::feature(ShaderFeature::AxisRounded));
        if self.must_keep_op_together(op) {
            let mut records = Vec::with_capacity(split.interior.len() + split.rim.len());
            if let Some(rect_shape) = rect_shape {
                for &quad in &split.interior {
                    records.push(InstanceRecord {
                        quad: narrow_to_f32(rect_edges(quad))?,
                        shape: rect_shape,
                        ..template.record
                    });
                }
            }
            for &quad in &split.rim {
                records.push(InstanceRecord {
                    quad: narrow_to_f32(rect_edges(quad))?,
                    shape: rim_shape,
                    ..template.record
                });
            }
            let needs = if split.rim.is_empty() {
                rect_needs
            } else {
                rim_needs
            };
            let piece =
                self.records_piece(all_quads, None, template.image, records, needs, dependence)?;
            return Ok(vec![piece]);
        }
        let mut pieces = Vec::with_capacity(2);
        if let Some(rect_shape) = rect_shape
            && let Some(piece) = self.shape_piece(
                rect_shape,
                template.record,
                None,
                template.image.clone(),
                &split.interior,
                rect_needs,
            )?
        {
            pieces.push(piece.with_axis_placement(dependence));
        }
        if let Some(piece) = self.shape_piece(
            rim_shape,
            template.record,
            None,
            template.image,
            &split.rim,
            rim_needs,
        )? {
            pieces.push(piece.with_axis_placement(dependence));
        }
        Ok(pieces)
    }

    fn try_axis_band_pieces(
        &mut self,
        op: &PrimitiveOp,
        outer_id: ShapeId,
        inner_id: ShapeId,
        domain: AxisPieceDomain<'_>,
    ) -> Result<AxisPackOutcome<Sampling>, GpuDrawError> {
        let outer = self.shape(outer_id)?;
        let inner = self.shape(inner_id)?;
        let (Some(outer_geometry), Some(inner_geometry)) =
            (AxisRrectGeometry::of(&outer), AxisRrectGeometry::of(&inner))
        else {
            return Ok(AxisPackOutcome::Ineligible);
        };
        if !outer_geometry.contains(&inner_geometry) {
            return Ok(AxisPackOutcome::Ineligible);
        }
        let (Some((outer_record, outer_sharp)), Some((inner_record, inner_sharp))) =
            (outer_geometry.record()?, inner_geometry.record()?)
        else {
            return Ok(AxisPackOutcome::Ineligible);
        };
        if !AxisRrectGeometry::from_record(outer_record)
            .contains(&AxisRrectGeometry::from_record(inner_record))
        {
            return Ok(AxisPackOutcome::Ineligible);
        }
        let region = ClipRegion::axis_rrect(domain.quad, outer_geometry);
        if self.placement_clip_shape_within(op.placement(), region)? != PlacementClipShape::BoxOnly
        {
            return Ok(AxisPackOutcome::BlockedByCurvedClips(region));
        }
        let clip = domain.clip.without_redundant_box_clip(outer_record.bounds);
        let dependence = AxisPlacementDependence::RequiresBoxPlacementClip(region);
        let inner_hole = covered_hole(&inner);
        if let Some(split) = band_split::split_axis_band(
            outer_record,
            inner_record,
            &inner_geometry,
            domain.quad,
            inner_hole,
            domain.clip_holes,
        )? {
            let pieces = self.pack_split_axis_band_pieces(
                op,
                band_split::BandShapes {
                    outer_id,
                    outer_record,
                    outer_sharp,
                    inner_id,
                    inner_record,
                    inner_sharp,
                },
                &split,
                clip,
                dependence,
            )?;
            return Ok(AxisPackOutcome::Packed(pieces));
        }
        let outer_at = self
            .store_axis_rrect(outer_id, outer_record, outer_sharp)?
            .at;
        let inner_at = self
            .store_axis_rrect(inner_id, inner_record, inner_sharp)?
            .at;
        let pieces = self.pack_axis_piece(
            op,
            [ShapeKind::AxisBand.code(), outer_at, inner_at, 0],
            inner_hole,
            AxisPieceDomain { clip, ..domain },
            PieceNeeds::feature(ShaderFeature::AxisRounded),
            dependence,
        )?;
        Ok(AxisPackOutcome::Packed(pieces))
    }

    fn pack_axis_quads(
        &mut self,
        op: &PrimitiveOp,
        shape: Words,
        quads: &[PixelRect],
        clip: PackedClip,
        shape_needs: PieceNeeds,
        axis_placement: AxisPlacementDependence,
    ) -> Result<Vec<OpPiece<Sampling>>, GpuDrawError> {
        let template = self.instance_template(op, clip)?;
        let piece = self
            .shape_piece(
                shape,
                template.record,
                None,
                template.image,
                quads,
                template.needs.and(shape_needs),
            )?
            .map(|piece| piece.with_axis_placement(axis_placement));
        Ok(piece.into_iter().collect())
    }

    fn pack_axis_piece(
        &mut self,
        op: &PrimitiveOp,
        shape: Words,
        shape_hole: Option<PixelRect>,
        domain: AxisPieceDomain<'_>,
        shape_needs: PieceNeeds,
        axis_placement: AxisPlacementDependence,
    ) -> Result<Vec<OpPiece<Sampling>>, GpuDrawError> {
        let quads = instance_quads(domain.quad, shape_hole, domain.clip_holes);
        if quads.is_empty() {
            return Ok(Vec::new());
        }
        self.pack_axis_quads(op, shape, &quads, domain.clip, shape_needs, axis_placement)
    }
}

#[cfg(test)]
mod tests;
