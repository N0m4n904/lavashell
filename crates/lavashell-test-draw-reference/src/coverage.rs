// SPDX-License-Identifier: GPL-3.0-only
mod edge;
mod field;
mod pixel;
mod polynomial;
mod shadow;
mod sweep;

pub(crate) use pixel::{CoverageRegion, PixelCoverage};

use lavashell_draw::{
    AffineTransform, ClipSide, ClipStack, DrawError, PathData, PathShape, PixelRect, Placement,
    PrimitiveOp, PrimitiveShape, RoundedRectShape, ShadowInterior, ShapeArena,
};

pub(crate) fn coverage_of_primitive(
    op: &PrimitiveOp,
    shapes: &ShapeArena,
) -> Result<PixelCoverage, DrawError> {
    let convex = |id, side| {
        Ok::<_, DrawError>(CoverageRegion::convex(
            shapes.shape(id).ok_or(DrawError::MissingShape)?,
            side,
        ))
    };
    let mut field = None;
    let (regions, density) = match op.shape() {
        PrimitiveShape::RoundedRect(shape) => (vec![convex(*shape, ClipSide::Inside)?], None),
        PrimitiveShape::Band { outer, inner } => (
            vec![
                convex(*outer, ClipSide::Inside)?,
                convex(*inner, ClipSide::Outside)?,
            ],
            None,
        ),
        PrimitiveShape::Field(shape) => {
            field = Some(shape);
            (Vec::new(), None)
        }
        PrimitiveShape::Path(path) => (vec![CoverageRegion::path(path, ClipSide::Inside)], None),
        PrimitiveShape::Shadow { caster, params } => {
            let cut = match params.interior() {
                ShadowInterior::Drawn => None,
                ShadowInterior::Cut => Some(convex(*caster, ClipSide::Outside)?),
            };
            (cut.into_iter().collect(), Some(*params))
        }
        PrimitiveShape::Glyphs(_) => (Vec::new(), None),
    };
    PixelCoverage::new(regions, field, density, op.clip(), op.placement(), shapes)
}

pub(crate) fn coverage_of_region(
    shape: &RoundedRectShape,
    clip: Option<ClipStack>,
    placement: Placement,
    shapes: &ShapeArena,
) -> Result<PixelCoverage, DrawError> {
    let region = CoverageRegion::convex(shape, ClipSide::Inside);
    PixelCoverage::new(vec![region], None, None, clip, placement, shapes)
}

pub(crate) fn coverage_of_clip(
    clip: Option<ClipStack>,
    placement: Placement,
    shapes: &ShapeArena,
) -> Result<PixelCoverage, DrawError> {
    PixelCoverage::new(Vec::new(), None, None, clip, placement, shapes)
}

pub(crate) fn coverage_of_glyph_outline(
    outline: &PathData,
    transform: AffineTransform,
    op: &PrimitiveOp,
    shapes: &ShapeArena,
) -> Result<Option<(PixelCoverage, PixelRect)>, DrawError> {
    let Some(shape) = PathShape::of_glyph_outline(outline, transform)? else {
        return Ok(None);
    };
    let region = CoverageRegion::path(&shape, ClipSide::Inside);
    let coverage = PixelCoverage::new(vec![region], None, None, op.clip(), op.placement(), shapes)?;
    Ok(Some((coverage, op.placement().device_rect(shape.bounds()))))
}

#[cfg(test)]
mod tests;
