// SPDX-License-Identifier: GPL-3.0-only
use super::{OpPiece, piece_source};
use crate::error::GpuDrawError;
use crate::frame_inputs::ExternalSamplingKey;
use crate::packing::axis_rrect::AxisRrectGeometry;
use crate::packing::runs::PieceBlend;
use crate::packing::{Packing, order_pieces};
use crate::pixel_ranges::{covers, non_empty_overlap};
use crate::steps::{DrawRun, GeometryRun, ImageTexture, Shading};
use crate::workload::DrawnShading;
use lavashell_draw::{
    BlendMode, Brush, GradientExtend, GradientKind, Paint, PixelRange, PrimitiveOp, PrimitivePaint,
    PrimitiveShape, UnitInterval,
};
use lavashell_draw_shaders::{BlendRoute, Brushing, Coverage, ShaderFeatures};

pub(in crate::packing) fn ramp_piece_blend<Sampling>(
    op: &PrimitiveOp,
    mode: BlendMode,
    piece: &OpPiece<Sampling>,
    needs: ShaderFeatures,
) -> PieceBlend {
    if matches!(mode, BlendMode::SrcOver | BlendMode::Src)
        && piece.coverage == Coverage::Shared
        && needs == ShaderFeatures::default()
        && piece.mask.is_none()
        && op
            .group_opacity()
            .is_none_or(|opacity| opacity == UnitInterval::ONE)
        && is_opaque_paint(op.paint())
        && matches!(piece.image, Some(ImageTexture::Atlas(..)))
    {
        PieceBlend::Overwrite
    } else {
        PieceBlend::Batch
    }
}

fn is_opaque_paint(paint: &PrimitivePaint) -> bool {
    match paint {
        PrimitivePaint::Brushed(Paint {
            brush: Brush::Solid(color),
            ..
        }) => color.alpha() == UnitInterval::ONE,
        PrimitivePaint::Brushed(Paint {
            brush: Brush::Gradient(spec),
            ..
        }) => {
            spec.extend() != GradientExtend::Decal
                && !matches!(spec.kind(), GradientKind::TwoPointConical { .. })
                && spec.stops().all_opaque()
        }
        PrimitivePaint::Image(_) | PrimitivePaint::Program(_) => false,
    }
}

fn covers_clear_range(bounds: [f32; 4], offset: [i32; 2], clear_range: &PixelRange) -> bool {
    let [dx, dy] = offset;
    let [min_x, min_y, max_x, max_y] = bounds;
    let integer_edges = bounds.iter().all(|edge| edge.fract() == 0.0);
    integer_edges
        && f64::from(min_x) + f64::from(dx) <= f64::from(clear_range.columns.start)
        && f64::from(min_y) + f64::from(dy) <= f64::from(clear_range.rows.start)
        && f64::from(max_x) + f64::from(dx) >= f64::from(clear_range.columns.end)
        && f64::from(max_y) + f64::from(dy) >= f64::from(clear_range.rows.end)
}

impl<Sampling: ExternalSamplingKey> Packing<'_, Sampling> {
    pub(super) fn try_overwrite_clear_run(
        &mut self,
        op: &PrimitiveOp,
        mode: BlendMode,
        clear_range: &PixelRange,
        written: &PixelRange,
        op_pieces: &[OpPiece<Sampling>],
    ) -> Result<Option<GeometryRun<Sampling>>, GpuDrawError> {
        if !matches!(mode, BlendMode::SrcOver | BlendMode::Src)
            || op.clip().is_some()
            || op.placement().clip().is_some()
            || op
                .group_opacity()
                .is_some_and(|opacity| opacity != UnitInterval::ONE)
            || !is_opaque_paint(op.paint())
        {
            return Ok(None);
        }
        let PrimitiveShape::RoundedRect(shape_id) = op.shape() else {
            return Ok(None);
        };
        let shape = self.shape(*shape_id)?;
        let Some(geometry) = AxisRrectGeometry::of(&shape) else {
            return Ok(None);
        };
        let Some((record, true)) = geometry.record()? else {
            return Ok(None);
        };
        if !covers_clear_range(record.bounds, op.placement().offset(), clear_range) {
            return Ok(None);
        }
        let [piece] = op_pieces else {
            return Ok(None);
        };
        if piece.coverage != Coverage::Shared
            || piece.mask.is_some()
            || piece.instances.end.saturating_sub(piece.instances.start) != 1
        {
            return Ok(None);
        }
        let drawn = piece.drawn.placed_by(op.placement());
        let Some(scissor) = drawn
            .bounds()
            .and_then(|bounds| bounds.pixel_range(self.extent))
            .and_then(|range| non_empty_overlap(&range, written))
        else {
            return Ok(None);
        };
        if !covers(&scissor, clear_range) {
            return Ok(None);
        }
        let needs = piece.needs.shader_features();
        let group = self.routing.partition.group_of(needs);
        let source = piece_source(op.paint(), None, piece.image.clone());
        let shading = source.shading(group);
        let Shading::Built(brushing, _group_already_chosen) = shading else {
            return Ok(None);
        };
        if !matches!(brushing, Brushing::Shape | Brushing::Ramp) {
            return Ok(None);
        }
        if let Some(workload) = self.routing.workload.as_deref_mut() {
            workload.count_drawn(
                DrawnShading {
                    brushing,
                    route: BlendRoute::Overwrite,
                    needs,
                },
                Some(&scissor),
            );
        }
        let instances = order_pieces(
            &mut self.data.order,
            [(piece.range, piece.instances.clone())],
        )?;
        Ok(Some(GeometryRun::Draw(DrawRun {
            shading,
            mode,
            route: BlendRoute::Overwrite,
            instances,
            reads: None,
            scissor,
            mask: None,
            image: piece.image.clone(),
        })))
    }
}
