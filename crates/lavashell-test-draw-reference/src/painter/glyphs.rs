// SPDX-License-Identifier: GPL-3.0-only
use super::{Painter, PixelShading};
use crate::coverage::{PixelCoverage, coverage_of_glyph_outline, coverage_of_primitive};
use lavashell_draw::{
    DrawError, GlyphDrawing, GlyphsShape, PixelRect, PrimitiveOp, ShapeArena, UnitInterval,
    WorkingImage, WorkingPixel,
};

struct GlyphTarget<'frame, Source, Blend> {
    painter: Painter<'frame>,
    image: &'frame mut WorkingImage,
    area: PixelRect,
    shading: &'frame PixelShading<Source, Blend>,
}

impl Painter<'_> {
    pub(super) fn draw_glyphs<Source, Blend>(
        self,
        image: &mut WorkingImage,
        op: &PrimitiveOp,
        glyphs: &GlyphsShape,
        shapes: &ShapeArena,
        area: PixelRect,
        shading: &PixelShading<Source, Blend>,
    ) -> Result<(), DrawError>
    where
        Source: Fn(u32, u32) -> Result<WorkingPixel, DrawError>,
        Blend: Fn(WorkingPixel, WorkingPixel, UnitInterval) -> Result<WorkingPixel, DrawError>,
    {
        let mut target = GlyphTarget {
            painter: self,
            image,
            area,
            shading,
        };
        let clip = coverage_of_primitive(op, shapes)?;
        let masks = glyphs.run().masks();
        for drawing in glyphs.drawings_within(op.placement().local_rect(area)) {
            match drawing? {
                GlyphDrawing::Mask { key, origin } => {
                    let Some(mask) = self.caches.glyph_mask(key, masks)? else {
                        continue;
                    };
                    let [left, top] = op.placement().device_pixel(mask.top_left_at(origin)?)?;
                    let placed = PixelRect::from_origin_size(
                        f64::from(left),
                        f64::from(top),
                        f64::from(mask.extent().width()),
                        f64::from(mask.extent().height()),
                    )?;
                    target.cover(placed, &clip, |x, y| {
                        (offset_from(x, left).zip(offset_from(y, top)))
                            .and_then(|(column, row)| mask.channel_coverage(column, row))
                    })?;
                }
                GlyphDrawing::Outline { key, transform } => {
                    let Some(outline) = masks
                        .outline(&key)
                        .map_err(|failure| DrawError::RasterizeGlyph { key, failure })?
                    else {
                        continue;
                    };
                    let Some((coverage, bounds)) =
                        coverage_of_glyph_outline(&outline, transform, op, shapes)?
                    else {
                        continue;
                    };
                    target.cover(bounds, &coverage, |_x, _y| Some([1.0; 4]))?;
                }
            }
        }
        Ok(())
    }
}

impl<Source, Blend> GlyphTarget<'_, Source, Blend>
where
    Source: Fn(u32, u32) -> Result<WorkingPixel, DrawError>,
    Blend: Fn(WorkingPixel, WorkingPixel, UnitInterval) -> Result<WorkingPixel, DrawError>,
{
    fn cover(
        &mut self,
        placed: PixelRect,
        covering: &PixelCoverage,
        channel_coverage: impl Fn(u32, u32) -> Option<[f64; 4]>,
    ) -> Result<(), DrawError> {
        let Some(region) =
            (placed.intersect(self.area)).and_then(|drawn| drawn.pixel_range(self.image.extent()))
        else {
            return Ok(());
        };
        for y in region.rows.clone() {
            let covering_row = covering.row(y);
            for x in region.columns.clone() {
                let covered = covering_row.at(x);
                let Some(coverage) = channel_coverage(x, y).filter(|_| covered > 0.0) else {
                    continue;
                };
                let source = (self.shading.source_at)(x, y)?;
                let pixel = self.image.pixel_mut(x, y);
                let [red, green, blue, whole] = coverage.map(|channel| {
                    (self.shading.blend)(source, *pixel, UnitInterval::clamped(covered * channel)?)
                });
                let blended = WorkingPixel::new([
                    red?.channels()[0],
                    green?.channels()[1],
                    blue?.channels()[2],
                    whole?.alpha(),
                ])?;
                *pixel = self.painter.store(blended)?;
            }
        }
        Ok(())
    }
}

fn offset_from(pixel: u32, start: i32) -> Option<u32> {
    u32::try_from(i64::from(pixel) - i64::from(start)).ok()
}

#[cfg(test)]
mod tests;
