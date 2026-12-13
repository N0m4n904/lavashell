// SPDX-License-Identifier: GPL-3.0-only
use crate::bitmap_glyph::{BitmapImages, BitmapMetrics, GlyphPlacement};
use crate::error::{GlyphMaskError, TextError};
use lavashell_draw::{
    DrawError, FastHashBuilder, FillRule, GlyphFaceId, GlyphMask, GlyphMaskKey, GlyphMaskKind,
    GlyphMaskPixels, GlyphMasks, PathCommand, PathContour, PathData, PixelExtent, PixelRect,
    ScalarError, VectorPoint, narrow_f64_to_f32, pixel_at_or_below, whole_number_at_or_below,
};
use lavashell_draw_fonts::{AxisSetting, FaceId, FontInstance};
use lavashell_error_chain::erased_failure::ErasedFailure;
use skrifa::GlyphId;
use skrifa::font::Font;
use skrifa::font::glyph::bitmap::{Mask, Pixels};
use skrifa::font::glyph::outline::{DrawMemory, DrawOptions, PathElement};
use skrifa::font::glyph::{GlyphSource, GlyphSourceOrder};
use std::collections::HashMap;
use std::sync::{Arc, Mutex, PoisonError, Weak};

type FaceIds = HashMap<(FaceId, Vec<AxisSetting>), Weak<GlyphFaceId>, FastHashBuilder>;

#[derive(Default)]
pub struct GlyphFaces {
    ids: Mutex<FaceIds>,
    bitmaps: Mutex<BitmapImages>,
}

impl GlyphFaces {
    pub fn id_of(&self, instance: &FontInstance) -> Result<Arc<GlyphFaceId>, TextError> {
        let mut ids = self.ids.lock().unwrap_or_else(PoisonError::into_inner);
        let identity = (instance.id(), instance.location().to_vec());
        if let Some(existing) = ids.get(&identity).and_then(Weak::upgrade) {
            return Ok(existing);
        }
        let id = Arc::new(GlyphFaceId::next().ok_or(TextError::FaceIdsUsedUp)?);
        ids.extend([(identity, Arc::downgrade(&id))]);
        Ok(id)
    }

    pub fn start_frame(&self) {
        (self.ids.lock().unwrap_or_else(PoisonError::into_inner))
            .retain(|_, face| face.strong_count() > 0);
        (self.bitmaps.lock().unwrap_or_else(PoisonError::into_inner)).start_frame();
    }

    pub(crate) fn with_bitmaps<T>(&self, use_bitmaps: impl FnOnce(&mut BitmapImages) -> T) -> T {
        use_bitmaps(&mut self.bitmaps.lock().unwrap_or_else(PoisonError::into_inner))
    }
}

pub(crate) struct RunFonts {
    fonts: Vec<(Arc<GlyphFaceId>, Font)>,
}

impl RunFonts {
    pub(crate) const fn new(fonts: Vec<(Arc<GlyphFaceId>, Font)>) -> Self {
        Self { fonts }
    }

    fn font(&self, face: GlyphFaceId) -> Result<&Font, ErasedFailure> {
        (self.fonts.iter())
            .find_map(|(id, font)| (**id == face).then_some(font))
            .ok_or(GlyphMaskError::UnknownFace { face })
            .map_err(ErasedFailure::of)
    }
}

impl GlyphMasks for RunFonts {
    fn outline(&self, key: &GlyphMaskKey) -> Result<Option<PathData>, ErasedFailure> {
        glyph_outline(self.font(key.face)?, key).map_err(ErasedFailure::of)
    }

    fn rasterize(&self, key: &GlyphMaskKey) -> Result<Option<GlyphMask>, ErasedFailure> {
        let font = self.font(key.face)?;
        let outline = glyph_outline(font, key).map_err(ErasedFailure::of)?;
        if let Some(mask) = bitmap_mask(font, key, outline.is_none()).map_err(ErasedFailure::of)? {
            return Ok(Some(mask));
        }
        (outline.map(|outline| GlyphMask::of_outline(&outline, FillRule::NonZero, key.kind)))
            .transpose()
            .map(Option::flatten)
            .map_err(ErasedFailure::of)
    }
}

pub(crate) fn bitmap_mask(
    font: &Font,
    key: &GlyphMaskKey,
    without_outline: bool,
) -> Result<Option<GlyphMask>, GlyphMaskError> {
    let geometry_failure = |source: DrawError| GlyphMaskError::OutlineGeometry {
        glyph: key.glyph,
        source,
    };
    let size =
        narrow_f64_to_f32(key.size.get()).map_err(|source| geometry_failure(source.into()))?;
    let strikes = font.bitmap_strikes_with(GlyphSourceOrder::new(&[
        GlyphSource::Sbix,
        GlyphSource::Cbdt,
        GlyphSource::Ebdt,
    ]));
    let Some(bitmap) = strikes.select_bitmap(GlyphId::new(key.glyph), Some(size)) else {
        return Ok(None);
    };
    let Pixels::Mask(coverage) = bitmap.pixels() else {
        return Ok(None);
    };
    let strike_is_the_size = f64::from(bitmap.ppem()).total_cmp(&key.size.get()).is_eq();
    if !strike_is_the_size && !without_outline {
        return Ok(None);
    }
    let placement = GlyphPlacement {
        pixels_per_em: key.size.get(),
        units_per_em: f64::from(font.units_per_em()),
        pen: VectorPoint::new(key.subpixel.offset(), 0.0)
            .map_err(|source| geometry_failure(source.into()))?,
    };
    let drawn = (BitmapMetrics::of(&bitmap).destination(&placement))
        .and_then(|destination| mask_covering(destination, &coverage, key.kind))
        .map_err(geometry_failure)?;
    Ok(Some(drawn))
}

fn mask_covering(
    destination: PixelRect,
    coverage: &Mask<'_>,
    kind: GlyphMaskKind,
) -> Result<GlyphMask, DrawError> {
    let covered = destination.covered_pixels();
    let (left, top) = (covered.min_x(), covered.min_y());
    let side =
        |length: f64| whole_number_at_or_below(length, u32::MAX).ok_or(DrawError::GeometryOverflow);
    let extent = PixelExtent::new(side(covered.width())?, side(covered.height())?)?;
    let texel = |position: f64, start: f64, length: f64, side: u32| {
        let along = (position - start) / length * f64::from(side);
        (0.0..f64::from(side))
            .contains(&along)
            .then(|| whole_number_at_or_below(along, side - 1))
            .flatten()
    };
    let samples: Vec<u8> = (0..extent.height())
        .flat_map(|y| (0..extent.width()).map(move |x| (x, y)))
        .map(|(x, y)| {
            let centre_x = left + f64::from(x) + 0.5;
            let centre_y = top + f64::from(y) + 0.5;
            texel(
                centre_x,
                destination.min_x(),
                destination.width(),
                coverage.width(),
            )
            .zip(texel(
                centre_y,
                destination.min_y(),
                destination.height(),
                coverage.height(),
            ))
            .and_then(|(column, row)| coverage.pixel(column, row))
            .unwrap_or(0)
        })
        .collect();
    let pixels = match kind {
        GlyphMaskKind::Aliased => GlyphMaskPixels::R8(
            (samples.into_iter())
                .map(|sample| if sample > u8::MAX / 2 { u8::MAX } else { 0 })
                .collect(),
        ),
        GlyphMaskKind::Grayscale => GlyphMaskPixels::R8(samples),
        GlyphMaskKind::SubpixelRgb | GlyphMaskKind::SubpixelBgr => GlyphMaskPixels::Rgba8(
            samples
                .into_iter()
                .map(|sample| [sample, sample, sample, sample])
                .collect(),
        ),
    };
    GlyphMask::new(
        pixel_at_or_below(left)?,
        pixel_at_or_below(top)?,
        extent,
        pixels,
    )
}

fn glyph_outline(font: &Font, key: &GlyphMaskKey) -> Result<Option<PathData>, GlyphMaskError> {
    let geometry_failure = |source: DrawError| GlyphMaskError::OutlineGeometry {
        glyph: key.glyph,
        source,
    };
    let size =
        narrow_f64_to_f32(key.size.get()).map_err(|source| geometry_failure(source.into()))?;
    let drawn = outline_elements(font, key.glyph, Some(size)).map_err(|source| {
        GlyphMaskError::DrawOutline {
            glyph: key.glyph,
            source,
        }
    })?;
    let origin = key.subpixel.offset();
    (drawn.map(|elements| {
        path_of(&elements, |x, y| {
            VectorPoint::new(f64::from(x) + origin, -f64::from(y))
        })
    }))
    .transpose()
    .map_err(geometry_failure)
}

pub(crate) fn outline_elements(
    font: &Font,
    glyph: u32,
    ppem: Option<f32>,
) -> Result<Option<Vec<PathElement>>, skrifa::font::Error> {
    let Some(outline) = font.outline_glyphs().get(GlyphId::new(glyph)) else {
        return Ok(None);
    };
    let mut elements = Vec::new();
    let _metrics_of_the_unhinted_outline = outline.draw(
        &DrawOptions::new().with_ppem(ppem),
        DrawMemory::default(),
        &mut elements,
    )?;
    Ok(Some(elements))
}

pub(crate) fn path_of(
    elements: &[PathElement],
    point: impl Fn(f32, f32) -> Result<VectorPoint, ScalarError>,
) -> Result<PathData, DrawError> {
    let mut contours = Vec::new();
    let mut commands = Vec::new();
    for element in elements {
        let command = match *element {
            PathElement::MoveTo { x, y } => {
                if !commands.is_empty() {
                    contours.push(PathContour::new(std::mem::take(&mut commands)));
                }
                PathCommand::MoveTo(point(x, y)?)
            }
            PathElement::LineTo { x, y } => PathCommand::LineTo(point(x, y)?),
            PathElement::QuadTo { cx0, cy0, x, y } => {
                PathCommand::QuadTo(point(cx0, cy0)?, point(x, y)?)
            }
            PathElement::CurveTo {
                cx0,
                cy0,
                cx1,
                cy1,
                x,
                y,
            } => PathCommand::CubicTo(point(cx0, cy0)?, point(cx1, cy1)?, point(x, y)?),
            PathElement::Close => PathCommand::Close,
        };
        commands.push(command);
    }
    if !commands.is_empty() {
        contours.push(PathContour::new(commands));
    }
    Ok(PathData::from_contours(contours))
}

#[cfg(test)]
mod tests;
