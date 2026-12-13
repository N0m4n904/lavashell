// SPDX-License-Identifier: GPL-3.0-only
use super::super::coverage_byte;
use super::rasterize_path_rows;
use crate::DrawError;
use crate::clip::ClipSide;
use crate::coverage::{CoverageRegion, PixelCoverage, inside_spans};
use crate::geometry::{AffineTransform, PixelExtent, VectorPoint};
use crate::glyph::{GlyphMask, GlyphMaskKind, GlyphMaskPixels};
use crate::path::{FillRule, FlatSegment, PathCommand, PathContour, PathData, flatten_path};
use crate::placement::Placement;
use crate::shape::{PathShape, ShapeArena};
use std::f64::consts::TAU;
use std::sync::Arc;

const EXACT_TOLERANCE: f64 = 1e-9;

fn reference_coverage(path: &PathShape) -> PixelCoverage {
    PixelCoverage::new(
        vec![CoverageRegion::path(path, ClipSide::Inside)],
        None,
        None,
        None,
        Placement::ROOT,
        &ShapeArena::default(),
    )
}

fn polygon_segments(points: &[[f64; 2]]) -> Result<Vec<FlatSegment>, DrawError> {
    let mut segments = Vec::with_capacity(points.len());
    for index in 0..points.len() {
        let start = points[index];
        let end = points[(index + 1) % points.len()];
        segments.push(FlatSegment::new(start, end)?);
    }
    Ok(segments)
}

fn assert_matches_reference(
    name: &str,
    segments: &[FlatSegment],
    width: u32,
    height: u32,
) -> Result<(), DrawError> {
    for rule in FillRule::ALL {
        let Some(shape) = PathShape::of_segments(Arc::from(segments), rule)? else {
            continue;
        };
        let reference = reference_coverage(&shape);
        let mut max_diff = 0.0_f64;
        let mut row_index = 0_u32;
        rasterize_path_rows(&shape, width, height, |actual_row| {
            let expected_row = reference.row(row_index);
            assert_eq!(actual_row.len(), usize::try_from(width).unwrap_or(0));
            for (column, &actual) in actual_row.iter().enumerate() {
                let x = u32::try_from(column).map_err(|_overflow| DrawError::GeometryOverflow)?;
                let expected = expected_row.at(x);
                let diff = (actual - expected).abs();
                max_diff = max_diff.max(diff);
                assert!(
                    diff <= EXACT_TOLERANCE,
                    "{name} ({rule:?}) at ({x}, {row_index}): actual={actual} expected={expected} diff={diff}"
                );
            }
            row_index += 1;
            Ok(())
        })?;
        assert_eq!(row_index, height);
        assert!(max_diff <= EXACT_TOLERANCE);
    }
    Ok(())
}

fn glyph_like_outline() -> Result<PathData, DrawError> {
    let pt = |x: f64, y: f64| VectorPoint::new(x, y);
    let outer = PathContour::new(vec![
        PathCommand::MoveTo(pt(14.3, 1.2)?),
        PathCommand::CubicTo(pt(24.8, 1.2)?, pt(29.4, 8.7)?, pt(29.4, 17.5)?),
        PathCommand::CubicTo(pt(29.4, 26.8)?, pt(23.1, 33.6)?, pt(14.3, 33.6)?),
        PathCommand::CubicTo(pt(5.2, 33.6)?, pt(0.6, 26.1)?, pt(0.6, 17.5)?),
        PathCommand::CubicTo(pt(0.6, 8.2)?, pt(6.1, 1.2)?, pt(14.3, 1.2)?),
        PathCommand::Close,
    ]);
    let inner = PathContour::new(vec![
        PathCommand::MoveTo(pt(14.3, 7.4)?),
        PathCommand::QuadTo(pt(6.8, 7.4)?, pt(6.8, 17.5)?),
        PathCommand::QuadTo(pt(6.8, 27.1)?, pt(14.3, 27.1)?),
        PathCommand::QuadTo(pt(22.2, 27.1)?, pt(22.2, 17.5)?),
        PathCommand::QuadTo(pt(22.2, 7.4)?, pt(14.3, 7.4)?),
        PathCommand::Close,
    ]);
    Ok(PathData::from_contours(vec![outer, inner]))
}

#[test]
fn bowtie_and_pentagram_match_reference_for_both_fill_rules() -> Result<(), DrawError> {
    let bowtie = polygon_segments(&[[1.25, 1.5], [15.75, 14.25], [15.75, 1.5], [1.25, 14.25]])?;
    assert_matches_reference("bowtie", &bowtie, 18, 16)?;

    let star_points: Vec<[f64; 2]> = (0..5_u32)
        .map(|index| {
            let angle = TAU * f64::from((index * 2) % 5) / 5.0 - TAU / 4.0;
            [16.3 + 14.2 * angle.cos(), 16.7 + 14.2 * angle.sin()]
        })
        .collect();
    let pentagram = polygon_segments(&star_points)?;
    assert_matches_reference("pentagram", &pentagram, 34, 34)?;
    Ok(())
}

#[test]
fn concentric_rings_same_and_opposite_winding_match_reference() -> Result<(), DrawError> {
    let outer = polygon_segments(&[[2.3, 2.1], [22.7, 2.1], [22.7, 22.9], [2.3, 22.9]])?;
    let inner_same = polygon_segments(&[[7.4, 7.6], [17.8, 7.6], [17.8, 17.2], [7.4, 17.2]])?;
    let inner_rev = polygon_segments(&[[7.4, 7.6], [7.4, 17.2], [17.8, 17.2], [17.8, 7.6]])?;

    let mut same_winding = outer.clone();
    same_winding.extend_from_slice(&inner_same);
    assert_matches_reference("concentric_same", &same_winding, 26, 26)?;

    let mut opposite_winding = outer;
    opposite_winding.extend_from_slice(&inner_rev);
    assert_matches_reference("concentric_opposite", &opposite_winding, 26, 26)?;
    Ok(())
}

#[test]
fn slivers_shared_vertices_coincident_and_clipped_edges_match_reference() -> Result<(), DrawError> {
    let thin_vertical_sliver = polygon_segments(&[[4.31, 0.2], [4.38, 0.2], [4.35, 15.8]])?;
    assert_matches_reference("thin_vertical_sliver", &thin_vertical_sliver, 10, 16)?;

    let thin_horizontal_sliver =
        polygon_segments(&[[0.15, 3.42], [19.85, 3.48], [19.85, 3.49], [0.15, 3.43]])?;
    assert_matches_reference("thin_horizontal_sliver", &thin_horizontal_sliver, 20, 8)?;

    let integer_and_shared = [
        polygon_segments(&[[2.0, 2.0], [8.0, 2.0], [8.0, 8.0], [2.0, 8.0]])?,
        polygon_segments(&[[8.0, 2.0], [14.0, 2.0], [14.0, 8.0], [8.0, 8.0]])?,
        polygon_segments(&[[5.0, 5.0], [11.0, 5.0], [11.0, 11.0], [5.0, 11.0]])?,
    ]
    .concat();
    assert_matches_reference("integer_and_shared", &integer_and_shared, 16, 14)?;

    let out_of_bounds =
        polygon_segments(&[[-4.5, -2.5], [14.25, 3.75], [8.5, 15.5], [-3.25, 11.0]])?;
    assert_matches_reference("clipped_outside", &out_of_bounds, 12, 12)?;
    Ok(())
}

fn segments_crossing_row(segments: &[FlatSegment], sample_y: f64) -> usize {
    segments
        .iter()
        .filter(|segment| {
            let (top, bottom) = segment.y_range();
            top < sample_y && sample_y < bottom
        })
        .count()
}

fn reference_mask_pixels(
    outline: &PathData,
    rule: FillRule,
    kind: GlyphMaskKind,
    left: i32,
    top: i32,
    extent: PixelExtent,
) -> Result<GlyphMaskPixels, DrawError> {
    let columns = match kind {
        GlyphMaskKind::Aliased | GlyphMaskKind::Grayscale => 1_u32,
        GlyphMaskKind::SubpixelRgb | GlyphMaskKind::SubpixelBgr => 3_u32,
    };
    let widening = f64::from(columns);
    let widened = flatten_path(outline, AffineTransform::scale(widening, 1.0)?)?;
    let shift = [f64::from(left) * widening, f64::from(top)];
    let local: Arc<[FlatSegment]> = widened
        .iter()
        .map(|segment| {
            let [start, end] =
                [segment.start(), segment.end()].map(|[x, y]| [x - shift[0], y - shift[1]]);
            FlatSegment::new(start, end)
        })
        .collect::<Result<_, _>>()?;
    let Some(shape) = PathShape::of_segments(local, rule)? else {
        return Err(DrawError::GeometryOverflow);
    };
    if kind == GlyphMaskKind::Aliased {
        let mut pixels = Vec::with_capacity(extent.pixel_count());
        for y in 0..extent.height() {
            let spans = inside_spans(shape.segments(), rule, f64::from(y) + 0.5);
            for x in 0..extent.width() {
                let centre = f64::from(x) + 0.5;
                let inside = spans
                    .iter()
                    .any(|&(span_left, span_right)| span_left < centre && centre <= span_right);
                pixels.push(if inside { u8::MAX } else { 0 });
            }
        }
        return Ok(GlyphMaskPixels::R8(pixels));
    }
    let coverage = reference_coverage(&shape);
    match kind {
        GlyphMaskKind::Aliased => Err(DrawError::GeometryOverflow),
        GlyphMaskKind::Grayscale => {
            let mut pixels = Vec::with_capacity(extent.pixel_count());
            for y in 0..extent.height() {
                let row = coverage.row(y);
                for x in 0..extent.width() {
                    pixels.push(coverage_byte(row.at(x))?);
                }
            }
            Ok(GlyphMaskPixels::R8(pixels))
        }
        GlyphMaskKind::SubpixelRgb | GlyphMaskKind::SubpixelBgr => {
            let mut pixels = Vec::with_capacity(extent.pixel_count());
            for y in 0..extent.height() {
                let row = coverage.row(y);
                for x in 0..extent.width() {
                    let thirds = [0, 1, 2].map(|third| row.at(columns * x + third));
                    let ordered = match kind {
                        GlyphMaskKind::SubpixelRgb => thirds,
                        GlyphMaskKind::SubpixelBgr => [thirds[2], thirds[1], thirds[0]],
                        GlyphMaskKind::Aliased | GlyphMaskKind::Grayscale => {
                            return Err(DrawError::GeometryOverflow);
                        }
                    };
                    let [red, green, blue] = ordered.map(coverage_byte);
                    let whole = coverage_byte(thirds.iter().sum::<f64>() / widening);
                    pixels.push([red?, green?, blue?, whole?]);
                }
            }
            Ok(GlyphMaskPixels::Rgba8(pixels))
        }
    }
}

#[test]
fn glyph_curves_and_widened_subpixel_outline_match_reference() -> Result<(), DrawError> {
    let outline = glyph_like_outline()?;
    let flat = flatten_path(&outline, AffineTransform::IDENTITY)?;
    assert_matches_reference("glyph_grayscale", &flat, 32, 36)?;

    let widened = flatten_path(&outline, AffineTransform::scale(3.0, 1.0)?)?;
    assert_matches_reference("glyph_subpixel_3x", &widened, 96, 36)?;

    for kind in GlyphMaskKind::ALL {
        let Some(mask) = GlyphMask::of_outline(&outline, FillRule::NonZero, kind)? else {
            return Err(DrawError::GeometryOverflow);
        };
        let expected = reference_mask_pixels(
            &outline,
            FillRule::NonZero,
            kind,
            mask.left(),
            mask.top(),
            mask.extent(),
        )?;
        assert_eq!(mask.pixels(), &expected, "{kind:?}");
        match mask.pixels() {
            GlyphMaskPixels::R8(bytes) => {
                assert!(bytes.contains(&u8::MAX), "{kind:?}");
                assert!(bytes.contains(&0), "{kind:?}");
            }
            GlyphMaskPixels::Rgba8(pixels) => {
                assert!(pixels.contains(&[u8::MAX; 4]), "{kind:?}");
                assert!(pixels.iter().any(|pixel| pixel[0] != pixel[2]), "{kind:?}");
            }
            GlyphMaskPixels::Rgba8Srgb(_)
            | GlyphMaskPixels::R16F(_)
            | GlyphMaskPixels::Rgba16F(_) => {
                return Err(DrawError::GeometryOverflow);
            }
        }
    }
    Ok(())
}

#[test]
fn many_segments_on_one_row_wave_and_rosette_match_reference() -> Result<(), DrawError> {
    let teeth = 20_u32;
    let mut wave_points = Vec::with_capacity(usize::try_from(teeth * 2 + 2).unwrap_or(0));
    wave_points.push([1.3, 15.6]);
    for tooth in 0..teeth {
        let base_x = 1.3 + 2.0 * f64::from(tooth);
        wave_points.push([base_x, 14.4]);
        wave_points.push([base_x + 1.0, 1.4]);
    }
    wave_points.push([1.3 + 2.0 * f64::from(teeth), 15.6]);
    let wave = polygon_segments(&wave_points)?;
    assert!(segments_crossing_row(&wave, 7.5) > 30);
    assert_matches_reference("multi_peak_wave", &wave, 44, 18)?;

    let mut wave_with_bar = wave;
    wave_with_bar.extend(polygon_segments(&[
        [0.5, 4.2],
        [42.5, 11.8],
        [42.5, 12.6],
        [0.5, 5.0],
    ])?);
    assert!(segments_crossing_row(&wave_with_bar, 7.5) > 30);
    assert_matches_reference("multi_peak_wave_with_crossings", &wave_with_bar, 44, 18)?;

    let points = 45_u32;
    let step = 17_u32;
    let rosette_points: Vec<[f64; 2]> = (0..points)
        .map(|index| {
            let vertex = (index * step) % points;
            let angle = TAU * f64::from(vertex) / f64::from(points);
            [32.3 + 29.4 * angle.cos(), 32.7 + 29.4 * angle.sin()]
        })
        .collect();
    let rosette = polygon_segments(&rosette_points)?;
    assert!(segments_crossing_row(&rosette, 32.5) > 30);
    assert_matches_reference("star_rosette_45_17", &rosette, 66, 66)?;
    Ok(())
}

#[test]
fn large_multi_contour_path_matches_reference() -> Result<(), DrawError> {
    let mut segments = Vec::new();
    for ring in 0..4_u32 {
        let radius = 92.0 - f64::from(ring) * 19.0;
        let sides = 48_u32;
        let points: Vec<[f64; 2]> = (0..sides)
            .map(|step| {
                let index = if ring % 2 == 0 {
                    step
                } else {
                    sides - 1 - step
                };
                let angle = TAU * f64::from(index) / f64::from(sides);
                [100.3 + radius * angle.cos(), 100.7 + radius * angle.sin()]
            })
            .collect();
        segments.extend(polygon_segments(&points)?);
    }
    assert_matches_reference("large_200x200", &segments, 200, 200)?;
    Ok(())
}
