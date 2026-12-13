// SPDX-License-Identifier: GPL-3.0-only
use super::*;
use crate::glyph_masks::{GlyphFaces, bitmap_mask};
use lavashell_draw::{
    ColorPrimaries, GlyphFaceId, GlyphMaskKey, GlyphMaskKind, GlyphMaskPixels, LinearRec2020,
    OutputColorSpace, PositiveScalar, SubpixelOrigin, TransferFunction, UnitInterval, VectorPoint,
    WorkingColor, WorkingPixel,
};
use lavashell_draw_image::ImageFileError;
use lavashell_test_draw_reference::{PngWriteError, encode_png};
use lavashell_test_fixtures::bitmap_glyph_fonts::{
    BITMAP_GLYPH, CBDT_BEARINGS, ORIGIN_OFFSET, STRIKE_PPEM, UNITS_PER_EM, cbdt_font_file,
    four_by_two_bitmap, sbix_font_file,
};

#[derive(Debug, thiserror::Error)]
enum BitmapTestFailure {
    #[error(transparent)]
    Draw(#[from] DrawError),
    #[error(transparent)]
    Image(#[from] ImageFileError),
    #[error(transparent)]
    WritePng(#[from] PngWriteError),
    #[error(transparent)]
    Bitmap(#[from] BitmapGlyphError),
    #[error(transparent)]
    Mask(#[from] crate::GlyphMaskError),
    #[error("the test has no {0}")]
    Missing(&'static str),
}

const STRIKE_SCALE: f64 = 2.0;
const PEN: [f64; 2] = [10.0, 50.0];
const SOLID_JPEG: &[u8] = include_bytes!("solid.jpg");

fn font_of(file: Vec<u8>) -> Result<Font, BitmapTestFailure> {
    Font::new(file, 0).ok_or(BitmapTestFailure::Missing("font"))
}

fn sbix_font(graphic_type: [u8; 4], image: &[u8]) -> Result<Font, BitmapTestFailure> {
    font_of(sbix_font_file(graphic_type, image))
}

fn cbdt_font(bit_depth: u8, image_format: u16, image: &[u8]) -> Result<Font, BitmapTestFailure> {
    font_of(cbdt_font_file(bit_depth, image_format, image))
}

fn placement() -> Result<GlyphPlacement, DrawError> {
    Ok(GlyphPlacement {
        pixels_per_em: STRIKE_SCALE * f64::from(STRIKE_PPEM),
        units_per_em: f64::from(UNITS_PER_EM),
        pen: VectorPoint::new(PEN[0], PEN[1])?,
    })
}

fn face() -> Result<GlyphFaceId, BitmapTestFailure> {
    GlyphFaceId::next().ok_or(BitmapTestFailure::Missing("glyph face id"))
}

fn brush_of(font: &Font) -> Result<Option<ImageBrush>, BitmapTestFailure> {
    let glyph = u32::from(BITMAP_GLYPH);
    Ok((BitmapImages::default()).brush(&FaceBitmaps::of(font), face()?, glyph, &placement()?)?)
}

fn drawn(font: &Font) -> Result<ImageBrush, BitmapTestFailure> {
    brush_of(font)?.ok_or(BitmapTestFailure::Missing("bitmap"))
}

fn pixels_of(brush: &ImageBrush) -> Result<&[WorkingPixel], BitmapTestFailure> {
    match &brush.image {
        ImageSource::Decoded { image: handle, .. } => Ok(handle.pixels().pixels()),
        ImageSource::External { .. } => Err(BitmapTestFailure::Missing("decoded image")),
    }
}

fn bottom_left_at_origin_offset(width: f64, height: f64) -> Result<PixelRect, DrawError> {
    let [offset_x, offset_y] = ORIGIN_OFFSET.map(f64::from);
    let left = PEN[0] + offset_x * STRIKE_SCALE;
    let bottom = PEN[1] - offset_y * STRIKE_SCALE;
    PixelRect::from_edges(
        left,
        bottom - height * STRIKE_SCALE,
        left + width * STRIKE_SCALE,
        bottom,
    )
}

fn top_left_at_bearings(width: f64, height: f64) -> Result<PixelRect, DrawError> {
    let [bearing_x, bearing_y] = CBDT_BEARINGS.map(f64::from);
    let left = PEN[0] + bearing_x * STRIKE_SCALE;
    let top = PEN[1] - bearing_y * STRIKE_SCALE;
    PixelRect::from_edges(
        left,
        top,
        left + width * STRIKE_SCALE,
        top + height * STRIKE_SCALE,
    )
}

#[test]
fn an_sbix_png_draws_with_its_bottom_left_corner_at_its_origin_offset()
-> Result<(), BitmapTestFailure> {
    let png = encode_png(&four_by_two_bitmap()?, OutputColorSpace::SrgbRgba8)?;
    let brush = drawn(&sbix_font(*b"png ", &png)?)?;
    assert_eq!(brush.destination, bottom_left_at_origin_offset(4.0, 2.0)?);
    assert_eq!(brush.image.sampling(), ImageSampling::Mipmapped);
    assert_eq!(pixels_of(&brush)?, four_by_two_bitmap()?.pixels());
    Ok(())
}

#[test]
fn an_sbix_jpeg_draws_its_decoded_pixels_at_its_origin_offset() -> Result<(), BitmapTestFailure> {
    let brush = drawn(&sbix_font(*b"jpg ", SOLID_JPEG)?)?;
    let jpeg = EncodedImage::read(SOLID_JPEG)?;
    let size = jpeg.size();
    let expected = jpeg.decode(
        size,
        LargestImage {
            side: size.width.max(size.height),
        },
    )?;
    assert_eq!(
        brush.destination,
        bottom_left_at_origin_offset(f64::from(size.width), f64::from(size.height))?
    );
    assert_eq!(pixels_of(&brush)?, expected.pixels());
    Ok(())
}

#[test]
fn an_sbix_tiff_is_left_to_the_outline() -> Result<(), BitmapTestFailure> {
    assert!(brush_of(&sbix_font(*b"tiff", &[0; 8])?)?.is_none());
    Ok(())
}

#[test]
fn a_cbdt_png_draws_with_its_top_left_corner_at_its_bearings() -> Result<(), BitmapTestFailure> {
    let png = encode_png(&four_by_two_bitmap()?, OutputColorSpace::SrgbRgba8)?;
    let brush = drawn(&cbdt_font(32, 17, &png)?)?;
    assert_eq!(brush.destination, top_left_at_bearings(4.0, 2.0)?);
    assert_eq!(pixels_of(&brush)?, four_by_two_bitmap()?.pixels());
    Ok(())
}

fn working_of_premultiplied_bgra(
    [blue, green, red, alpha]: [u8; 4],
) -> Result<WorkingPixel, DrawError> {
    let decoded =
        |channel: u8| TransferFunction::Srgb.decode(f64::from(channel) / f64::from(alpha));
    let [red, green, blue] = ColorPrimaries::Srgb
        .to_primaries(ColorPrimaries::Rec2020)
        .mul_vec([red, green, blue].map(decoded));
    let rgb = LinearRec2020::new(red, green, blue)?;
    Ok(WorkingColor::new(rgb, UnitInterval::from_byte(alpha)).to_premultiplied())
}

#[test]
fn a_cbdt_bgra_bitmap_draws_its_premultiplied_srgb_pixels() -> Result<(), BitmapTestFailure> {
    let opaque = [90, 60, 200, 255];
    let half_covered = [45, 30, 100, 128];
    let bgra = [
        half_covered,
        opaque,
        opaque,
        opaque,
        opaque,
        opaque,
        opaque,
        opaque,
    ]
    .concat();
    let brush = drawn(&cbdt_font(32, 1, &bgra)?)?;
    assert_eq!(brush.destination, top_left_at_bearings(4.0, 2.0)?);
    let pixels = pixels_of(&brush)?;
    assert_eq!(
        pixels.first().copied(),
        Some(working_of_premultiplied_bgra(half_covered)?)
    );
    assert_eq!(
        pixels.get(1).copied(),
        Some(working_of_premultiplied_bgra(opaque)?)
    );
    Ok(())
}

#[test]
fn a_cbdt_mask_draws_as_a_glyph_mask_at_its_strike_size() -> Result<(), BitmapTestFailure> {
    let coverage = [0, 64, 128, 255, 255, 128, 64, 0];
    let font = cbdt_font(8, 1, &coverage)?;
    let key = GlyphMaskKey {
        face: GlyphFaceId::next().ok_or(BitmapTestFailure::Missing("face id"))?,
        glyph: u32::from(BITMAP_GLYPH),
        size: PositiveScalar::new(f64::from(STRIKE_PPEM))?,
        subpixel: SubpixelOrigin::Zero,
        kind: GlyphMaskKind::Grayscale,
    };
    let mask = bitmap_mask(&font, &key, false)?.ok_or(BitmapTestFailure::Missing("mask"))?;
    let [bearing_x, bearing_y] = CBDT_BEARINGS.map(i32::from);
    assert_eq!((mask.left(), mask.top()), (bearing_x, -bearing_y));
    assert_eq!((mask.extent().width(), mask.extent().height()), (4, 2));
    assert_eq!(mask.pixels(), &GlyphMaskPixels::R8(coverage.to_vec()));
    assert!(brush_of(&font)?.is_none());
    Ok(())
}

#[test]
fn an_aliased_mask_of_a_grey_strike_covers_the_pixels_whose_centres_lie_more_than_half_inside()
-> Result<(), BitmapTestFailure> {
    let coverage = [0, 64, 128, 255, 255, 127, 64, 0];
    let font = cbdt_font(8, 1, &coverage)?;
    let key = GlyphMaskKey {
        face: GlyphFaceId::next().ok_or(BitmapTestFailure::Missing("face id"))?,
        glyph: u32::from(BITMAP_GLYPH),
        size: PositiveScalar::new(f64::from(STRIKE_PPEM))?,
        subpixel: SubpixelOrigin::Zero,
        kind: GlyphMaskKind::Aliased,
    };
    let mask = bitmap_mask(&font, &key, false)?.ok_or(BitmapTestFailure::Missing("mask"))?;
    let binary = [0, 0, 255, 255, 255, 0, 0, 0];
    assert_eq!(mask.pixels(), &GlyphMaskPixels::R8(binary.to_vec()));
    Ok(())
}

#[test]
fn a_bitmap_of_a_face_decodes_once_across_frames_and_a_glyph_without_one_has_none()
-> Result<(), BitmapTestFailure> {
    let png = encode_png(&four_by_two_bitmap()?, OutputColorSpace::SrgbRgba8)?;
    let font = sbix_font(*b"png ", &png)?;
    let (faces, face) = (GlyphFaces::default(), face()?);
    let glyph = u32::from(BITMAP_GLYPH);
    let bitmaps = FaceBitmaps::of(&font);
    let placement = placement()?;
    let brush =
        |glyph| faces.with_bitmaps(|images| images.brush(&bitmaps, face, glyph, &placement));
    let first = brush(glyph)?;
    faces.start_frame();
    let again = brush(glyph)?;
    assert_eq!(
        first.map(|brush| brush.image),
        again.map(|brush| brush.image)
    );
    assert!(brush(0)?.is_none());
    Ok(())
}

#[test]
fn retained_bitmaps_survive_animated_frames_and_sweep_once_dropped() -> Result<(), BitmapTestFailure>
{
    let png = encode_png(&four_by_two_bitmap()?, OutputColorSpace::SrgbRgba8)?;
    let font = sbix_font(*b"png ", &png)?;
    let bitmaps = FaceBitmaps::of(&font);
    let placement = placement()?;
    let glyph = u32::from(BITMAP_GLYPH);
    let faces = GlyphFaces::default();
    let static_faces: Vec<GlyphFaceId> = (0..100).map(|_| face()).collect::<Result<_, _>>()?;
    let mut retained = Vec::with_capacity(static_faces.len());
    for &static_face in &static_faces {
        let brush = faces
            .with_bitmaps(|images| images.brush(&bitmaps, static_face, glyph, &placement))?
            .ok_or(BitmapTestFailure::Missing("static bitmap"))?;
        retained.push(brush);
    }
    for _ in 0..10_u8 {
        faces.start_frame();
        let animated_face = face()?;
        let animated = faces
            .with_bitmaps(|images| images.brush(&bitmaps, animated_face, glyph, &placement))?
            .ok_or(BitmapTestFailure::Missing("animated bitmap"))?;
        drop(animated);
    }
    faces.start_frame();
    for (&static_face, kept) in static_faces.iter().zip(&retained) {
        let again = faces
            .with_bitmaps(|images| images.brush(&bitmaps, static_face, glyph, &placement))?
            .ok_or(BitmapTestFailure::Missing("cached static bitmap"))?;
        assert_eq!(again.image, kept.image);
    }
    let original_images: Vec<ImageSource> = retained.into_iter().map(|brush| brush.image).collect();
    let original_ids: Vec<_> = original_images
        .iter()
        .map(|source| match source {
            ImageSource::Decoded { image, .. } => Ok(image.id()),
            ImageSource::External { .. } => Err(BitmapTestFailure::Missing("decoded image")),
        })
        .collect::<Result<_, _>>()?;
    drop(original_images);
    faces.start_frame();
    for (&static_face, original_id) in static_faces.iter().zip(original_ids) {
        let reloaded = faces
            .with_bitmaps(|images| images.brush(&bitmaps, static_face, glyph, &placement))?
            .ok_or(BitmapTestFailure::Missing("reloaded bitmap"))?;
        let ImageSource::Decoded { image, .. } = reloaded.image else {
            return Err(BitmapTestFailure::Missing("decoded image"));
        };
        assert_ne!(image.id(), original_id);
    }
    Ok(())
}
