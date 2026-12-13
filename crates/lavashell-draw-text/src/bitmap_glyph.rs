// SPDX-License-Identifier: GPL-3.0-only
use crate::error::BitmapGlyphError;
use lavashell_draw::{
    DrawError, FastHashBuilder, GlyphFaceId, ImageBrush, ImageHandle, ImageSampling, ImageSource,
    PixelExtent, PixelRect, VectorPoint, WeakImageHandle, WorkingImage, narrow_f64_to_f32,
};
use lavashell_draw_image::{EncodedImage, ImageSize, LargestImage, decode_premultiplied_srgb_bgra};
use skrifa::font::Font;
use skrifa::font::glyph::bitmap::{Bgra, BitmapGlyph, BitmapSource, BitmapStrikes, Origin, Pixels};
use skrifa::raw::TableProvider;
use skrifa::{GlyphId, Tag};
use std::collections::HashMap;
use std::sync::Arc;

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
struct BitmapKey {
    face: GlyphFaceId,
    glyph: u32,
    strike: u16,
}

#[derive(Default)]
pub(crate) struct BitmapImages {
    decoded: HashMap<BitmapKey, WeakImageHandle, FastHashBuilder>,
}

pub(crate) struct FaceBitmaps<'a> {
    font: &'a Font,
    strikes: BitmapStrikes<'a>,
}

impl<'a> FaceBitmaps<'a> {
    pub(crate) fn of(font: &'a Font) -> Self {
        Self {
            font,
            strikes: font.bitmap_strikes(),
        }
    }
}

pub(crate) struct GlyphPlacement {
    pub pixels_per_em: f64,
    pub units_per_em: f64,
    pub pen: VectorPoint,
}

#[derive(Clone, Copy)]
pub(crate) struct BitmapMetrics {
    width: u32,
    height: u32,
    x_bearing: i32,
    y_bearing: i32,
    inner_x_bearing: i32,
    inner_y_bearing: i32,
    ppem_x: u16,
    ppem_y: u16,
    origin: Origin,
}

enum ColorPixels<'a> {
    Encoded(&'a [u8]),
    Bgra(Bgra<'a>),
}

struct ColorBitmap<'a> {
    pixels: ColorPixels<'a>,
    metrics: BitmapMetrics,
    strike: u16,
}

impl BitmapMetrics {
    pub fn of(bitmap: &BitmapGlyph<'_>) -> Self {
        Self {
            width: bitmap.width(),
            height: bitmap.height(),
            x_bearing: bitmap.x_bearing(),
            y_bearing: bitmap.y_bearing(),
            inner_x_bearing: bitmap.inner_x_bearing(),
            inner_y_bearing: bitmap.inner_y_bearing(),
            ppem_x: bitmap.ppem_x(),
            ppem_y: bitmap.ppem_y(),
            origin: bitmap.origin(),
        }
    }

    pub fn destination(&self, placement: &GlyphPlacement) -> Result<PixelRect, DrawError> {
        let font_scale = placement.pixels_per_em / placement.units_per_em;
        let [strike_x, strike_y] =
            [self.ppem_x, self.ppem_y].map(|ppem| placement.pixels_per_em / f64::from(ppem));
        let (pen_x, baseline) = (placement.pen.x(), placement.pen.y());
        let origin_x = pen_x + f64::from(self.x_bearing) * font_scale;
        let origin_y = baseline - f64::from(self.y_bearing) * font_scale;
        let corner_above_origin = match self.origin {
            Origin::TopLeft => f64::from(self.inner_y_bearing),
            Origin::BottomLeft => f64::from(self.inner_y_bearing) + f64::from(self.height),
        };
        let left = origin_x + f64::from(self.inner_x_bearing) * strike_x;
        let top = origin_y - corner_above_origin * strike_y;
        PixelRect::from_edges(
            left,
            top,
            left + f64::from(self.width) * strike_x,
            top + f64::from(self.height) * strike_y,
        )
    }
}

impl BitmapImages {
    pub fn start_frame(&mut self) {
        self.decoded.retain(|_, handle| handle.is_alive());
    }

    pub fn brush(
        &mut self,
        bitmaps: &FaceBitmaps<'_>,
        face: GlyphFaceId,
        glyph: u32,
        placement: &GlyphPlacement,
    ) -> Result<Option<ImageBrush>, BitmapGlyphError> {
        let geometry = |source: DrawError| BitmapGlyphError::Geometry { source };
        let ppem =
            narrow_f64_to_f32(placement.pixels_per_em).map_err(|source| geometry(source.into()))?;
        let Some(bitmap) = color_bitmap(bitmaps, GlyphId::new(glyph), ppem)? else {
            return Ok(None);
        };
        let key = BitmapKey {
            face,
            glyph,
            strike: bitmap.strike,
        };
        let handle =
            if let Some(existing) = self.decoded.get(&key).and_then(WeakImageHandle::upgrade) {
                existing
            } else {
                let fresh = decoded(&bitmap)?;
                self.decoded.extend([(key, fresh.downgrade())]);
                fresh
            };
        let extent = handle.pixels().extent();
        Ok(Some(ImageBrush {
            image: ImageSource::Decoded {
                image: handle,
                sampling: ImageSampling::Mipmapped,
            },
            source: PixelRect::from_extent(extent),
            destination: (bitmap.metrics.destination(placement)).map_err(geometry)?,
        }))
    }
}

fn decoded(bitmap: &ColorBitmap<'_>) -> Result<ImageHandle, BitmapGlyphError> {
    let image = match &bitmap.pixels {
        ColorPixels::Encoded(file) => decode_file(file, &bitmap.metrics)?,
        ColorPixels::Bgra(pixels) => {
            let extent = PixelExtent::new(pixels.width(), pixels.height())
                .map_err(|source| BitmapGlyphError::Pixels { source })?;
            decode_premultiplied_srgb_bgra(extent, pixels.rows())
                .map_err(|source| BitmapGlyphError::Decode { source })?
        }
    };
    ImageHandle::new(Arc::new(image)).ok_or(BitmapGlyphError::ImageIdsUsedUp)
}

fn color_bitmap<'a>(
    bitmaps: &FaceBitmaps<'a>,
    glyph: GlyphId,
    ppem: f32,
) -> Result<Option<ColorBitmap<'a>>, BitmapGlyphError> {
    let Some(bitmap) = bitmaps.strikes.select_bitmap(glyph, Some(ppem)) else {
        return match bitmaps.strikes.source() {
            Some(BitmapSource::Sbix) => sbix_jpeg(bitmaps.font, glyph, ppem),
            Some(BitmapSource::Cbdt | BitmapSource::Ebdt) | None => Ok(None),
        };
    };
    let pixels = match bitmap.pixels() {
        Pixels::Png(file) => ColorPixels::Encoded(file),
        Pixels::Bgra(pixels) => ColorPixels::Bgra(pixels),
        Pixels::Mask(_) => return Ok(None),
    };
    Ok(Some(ColorBitmap {
        pixels,
        metrics: BitmapMetrics::of(&bitmap),
        strike: bitmap.ppem(),
    }))
}

// https://learn.microsoft.com/en-us/typography/opentype/spec/sbix
fn sbix_jpeg(
    font: &Font,
    glyph: GlyphId,
    ppem: f32,
) -> Result<Option<ColorBitmap<'_>>, BitmapGlyphError> {
    let Ok(sbix) = font.tables().sbix() else {
        return Ok(None);
    };
    let jpeg = Tag::new(b"jpg ");
    let entries = (sbix.strikes().iter().flatten()).filter_map(|strike| {
        let entry = strike.glyph_data(glyph).ok()??;
        (entry.graphic_type() == jpeg).then(|| (strike.ppem(), entry))
    });
    let Some((strike, entry)) = entries.reduce(|best, candidate| {
        if closer_to(ppem, candidate.0, best.0) {
            candidate
        } else {
            best
        }
    }) else {
        return Ok(None);
    };
    let size = (EncodedImage::read(entry.data()))
        .map_err(|source| BitmapGlyphError::Decode { source })?
        .size();
    Ok(Some(ColorBitmap {
        pixels: ColorPixels::Encoded(entry.data()),
        metrics: BitmapMetrics {
            width: size.width,
            height: size.height,
            x_bearing: 0,
            y_bearing: 0,
            inner_x_bearing: i32::from(entry.origin_offset_x()),
            inner_y_bearing: i32::from(entry.origin_offset_y()),
            ppem_x: strike,
            ppem_y: strike,
            origin: Origin::BottomLeft,
        },
        strike,
    }))
}

fn closer_to(ppem: f32, candidate: u16, best: u16) -> bool {
    let (candidate, best) = (f32::from(candidate), f32::from(best));
    (ppem <= candidate && candidate < best) || (ppem > best && candidate > best)
}

fn decode_file(file: &[u8], metrics: &BitmapMetrics) -> Result<WorkingImage, BitmapGlyphError> {
    let declared = ImageSize {
        width: metrics.width,
        height: metrics.height,
    };
    let largest = LargestImage {
        side: declared.width.max(declared.height),
    };
    EncodedImage::read(file)
        .and_then(|image| image.decode(declared, largest))
        .map_err(|source| BitmapGlyphError::Decode { source })
}

#[cfg(test)]
mod tests;
