// SPDX-License-Identifier: GPL-3.0-only
use crate::coverage::{CoverageRegion, PixelCoverage};
use half::f16;
use lavashell_draw::{
    AffineTransform, ClipSide, DrawError, FillRule, FlatSegment, GlyphMask, GlyphMaskKind,
    GlyphMaskPixels, LoweringScope, MaskPrecision, Paint, PathCache, PathCommand, PathContour,
    PathData, PathMaskSpec, PathShape, PixelExtent, Placement, PrimitiveCommand, PrimitiveOp,
    PrimitiveShape, ShapeArena, VectorPoint, WorkingColor, whole_number_at_or_below,
};
use std::f64::consts::TAU;
use std::sync::Arc;

fn coverage_byte(value: f64) -> Result<u8, DrawError> {
    let clamped = value.clamp(0.0, 1.0);
    let rounded = (clamped * f64::from(u8::MAX)).round();
    let whole =
        whole_number_at_or_below(rounded, u32::from(u8::MAX)).ok_or(DrawError::GeometryOverflow)?;
    u8::try_from(whole).map_err(|_overflow| DrawError::GeometryOverflow)
}

fn polygon_contour(points: &[[f64; 2]]) -> Result<PathContour, DrawError> {
    let mut commands = Vec::with_capacity(points.len() + 1);
    for (index, &[x, y]) in points.iter().enumerate() {
        let point = VectorPoint::new(x, y)?;
        commands.push(if index == 0 {
            PathCommand::MoveTo(point)
        } else {
            PathCommand::LineTo(point)
        });
    }
    commands.push(PathCommand::Close);
    Ok(PathContour::new(commands))
}

fn lower_path(
    path: &Arc<PathData>,
    rule: FillRule,
    transform: AffineTransform,
) -> Result<Option<PathShape>, DrawError> {
    let command = PrimitiveCommand::FillPath {
        path: Arc::clone(path),
        rule,
        paint: Paint::solid(WorkingColor::TRANSPARENT),
    };
    let scope = LoweringScope {
        transform,
        ..LoweringScope::ROOT
    };
    let mut shapes = ShapeArena::default();
    let Some(op) = PrimitiveOp::lower(&command, scope, &mut shapes, &mut PathCache::default())?
    else {
        return Ok(None);
    };
    match op.shape() {
        PrimitiveShape::Path(shape) => Ok(Some(shape.clone())),
        _ => Err(DrawError::GeometryOverflow),
    }
}

fn reference_coverage(path: &PathShape, offset: [i32; 2]) -> Result<PixelCoverage, DrawError> {
    PixelCoverage::new(
        vec![CoverageRegion::path(path, ClipSide::Inside).moved_to_local(offset.map(f64::from))],
        None,
        None,
        None,
        Placement::ROOT,
        &ShapeArena::default(),
    )
}

fn assert_path_mask_matches_reference(
    name: &str,
    path: &Arc<PathData>,
    transform: AffineTransform,
    max_side: u32,
) -> Result<(), DrawError> {
    for rule in FillRule::ALL {
        let Some(shape) = lower_path(path, rule, transform)? else {
            continue;
        };
        let Some(spec) = PathMaskSpec::of(&shape, max_side, MaskPrecision::Float16) else {
            return Err(DrawError::GeometryOverflow);
        };
        let Some(mask) = spec.rasterize()? else {
            return Err(DrawError::GeometryOverflow);
        };
        let GlyphMaskPixels::R16F(actual_bits) = mask.pixels() else {
            return Err(DrawError::GeometryOverflow);
        };
        let [origin_x, origin_y] = spec.origin();
        let reference = reference_coverage(&shape, [-origin_x, -origin_y])?;
        let width = mask.extent().width();
        let height = mask.extent().height();
        let mut index = 0_usize;
        for y in 0..height {
            let expected_row = reference.row(y);
            for x in 0..width {
                let actual = f64::from(f16::from_bits(actual_bits[index]));
                let expected = expected_row.at(x);
                let expected_f16 = f64::from(f16::from_f64(expected));
                let diff = (actual - expected_f16).abs();
                assert!(
                    diff <= f64::from(f16::EPSILON),
                    "{name} ({rule:?}) at ({x}, {y}): actual={actual} expected={expected} expected_f16={expected_f16} diff={diff}"
                );
                index += 1;
            }
        }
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
    let bowtie = Arc::new(PathData::from_contours(vec![polygon_contour(&[
        [1.25, 1.5],
        [15.75, 14.25],
        [15.75, 1.5],
        [1.25, 14.25],
    ])?]));
    assert_path_mask_matches_reference("bowtie", &bowtie, AffineTransform::IDENTITY, 64)?;

    let star_points: Vec<[f64; 2]> = (0..5_u32)
        .map(|index| {
            let angle = TAU * f64::from((index * 2) % 5) / 5.0 - TAU / 4.0;
            [16.3 + 14.2 * angle.cos(), 16.7 + 14.2 * angle.sin()]
        })
        .collect();
    let pentagram = Arc::new(PathData::from_contours(vec![polygon_contour(
        &star_points,
    )?]));
    assert_path_mask_matches_reference("pentagram", &pentagram, AffineTransform::IDENTITY, 64)?;
    Ok(())
}

#[test]
fn concentric_rings_same_and_opposite_winding_match_reference() -> Result<(), DrawError> {
    let outer = polygon_contour(&[[2.3, 2.1], [22.7, 2.1], [22.7, 22.9], [2.3, 22.9]])?;
    let inner_same = polygon_contour(&[[7.4, 7.6], [17.8, 7.6], [17.8, 17.2], [7.4, 17.2]])?;
    let inner_rev = polygon_contour(&[[7.4, 7.6], [7.4, 17.2], [17.8, 17.2], [17.8, 7.6]])?;

    let same_winding = Arc::new(PathData::from_contours(vec![outer.clone(), inner_same]));
    assert_path_mask_matches_reference(
        "concentric_same",
        &same_winding,
        AffineTransform::IDENTITY,
        64,
    )?;

    let opposite_winding = Arc::new(PathData::from_contours(vec![outer, inner_rev]));
    assert_path_mask_matches_reference(
        "concentric_opposite",
        &opposite_winding,
        AffineTransform::IDENTITY,
        64,
    )?;
    Ok(())
}

#[test]
fn slivers_shared_vertices_coincident_and_negative_origin_match_reference() -> Result<(), DrawError>
{
    let thin_vertical_sliver = Arc::new(PathData::from_contours(vec![polygon_contour(&[
        [4.31, 0.2],
        [4.38, 0.2],
        [4.35, 15.8],
    ])?]));
    assert_path_mask_matches_reference(
        "thin_vertical_sliver",
        &thin_vertical_sliver,
        AffineTransform::IDENTITY,
        64,
    )?;

    let thin_horizontal_sliver = Arc::new(PathData::from_contours(vec![polygon_contour(&[
        [0.15, 3.42],
        [19.85, 3.48],
        [19.85, 3.49],
        [0.15, 3.43],
    ])?]));
    assert_path_mask_matches_reference(
        "thin_horizontal_sliver",
        &thin_horizontal_sliver,
        AffineTransform::IDENTITY,
        64,
    )?;

    let integer_and_shared = Arc::new(PathData::from_contours(vec![
        polygon_contour(&[[2.0, 2.0], [8.0, 2.0], [8.0, 8.0], [2.0, 8.0]])?,
        polygon_contour(&[[8.0, 2.0], [14.0, 2.0], [14.0, 8.0], [8.0, 8.0]])?,
        polygon_contour(&[[5.0, 5.0], [11.0, 5.0], [11.0, 11.0], [5.0, 11.0]])?,
    ]));
    assert_path_mask_matches_reference(
        "integer_and_shared",
        &integer_and_shared,
        AffineTransform::IDENTITY,
        64,
    )?;

    let negative_origin = Arc::new(PathData::from_contours(vec![polygon_contour(&[
        [-4.5, -2.5],
        [14.25, 3.75],
        [8.5, 15.5],
        [-3.25, 11.0],
    ])?]));
    assert_path_mask_matches_reference(
        "negative_origin",
        &negative_origin,
        AffineTransform::IDENTITY,
        64,
    )?;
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

fn inside_spans(segments: &[FlatSegment], rule: FillRule, y: f64) -> Vec<(f64, f64)> {
    let mut crossings: Vec<(f64, i32)> = (segments.iter())
        .filter_map(|segment| {
            let (low, high) = segment.y_range();
            if low <= y && y < high {
                let ([x0, y0], [x1, y1]) = (segment.start(), segment.end());
                let x = x0 + (y - y0) * ((x1 - x0) / (y1 - y0));
                Some((x, segment.winding()))
            } else {
                None
            }
        })
        .collect();
    crossings.sort_by(|a, b| a.0.total_cmp(&b.0));
    let mut winding = 0;
    crossings
        .windows(2)
        .filter_map(|pair| {
            winding += pair[0].1;
            rule.is_inside(winding).then_some((pair[0].0, pair[1].0))
        })
        .collect()
}

fn reference_mask_pixels(
    outline: &Arc<PathData>,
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
    let Some(shape) = lower_path(outline, rule, AffineTransform::scale(widening, 1.0)?)? else {
        return Err(DrawError::GeometryOverflow);
    };
    let offset_x = left
        .checked_mul(i32::try_from(columns).map_err(|_overflow| DrawError::GeometryOverflow)?)
        .ok_or(DrawError::GeometryOverflow)?;
    if kind == GlyphMaskKind::Aliased {
        let mut pixels = Vec::with_capacity(extent.pixel_count());
        for y in 0..extent.height() {
            let sample_y = f64::from(top) + f64::from(y) + 0.5;
            let spans = inside_spans(shape.segments(), rule, sample_y);
            for x in 0..extent.width() {
                let centre = f64::from(left) + f64::from(x) + 0.5;
                let inside = spans
                    .iter()
                    .any(|&(span_left, span_right)| span_left < centre && centre <= span_right);
                pixels.push(if inside { u8::MAX } else { 0 });
            }
        }
        return Ok(GlyphMaskPixels::R8(pixels));
    }
    let coverage = reference_coverage(&shape, [-offset_x, -top])?;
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
    let outline = Arc::new(glyph_like_outline()?);
    assert_path_mask_matches_reference("glyph_grayscale", &outline, AffineTransform::IDENTITY, 64)?;
    assert_path_mask_matches_reference(
        "glyph_subpixel_3x",
        &outline,
        AffineTransform::scale(3.0, 1.0)?,
        128,
    )?;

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
    let wave_contour = polygon_contour(&wave_points)?;
    let wave = Arc::new(PathData::from_contours(vec![wave_contour.clone()]));
    let Some(wave_shape) = lower_path(&wave, FillRule::NonZero, AffineTransform::IDENTITY)? else {
        return Err(DrawError::GeometryOverflow);
    };
    assert!(segments_crossing_row(wave_shape.segments(), 7.5) > 30);
    assert_path_mask_matches_reference("multi_peak_wave", &wave, AffineTransform::IDENTITY, 64)?;

    let wave_with_bar = Arc::new(PathData::from_contours(vec![
        wave_contour,
        polygon_contour(&[[0.5, 4.2], [42.5, 11.8], [42.5, 12.6], [0.5, 5.0]])?,
    ]));
    let Some(bar_shape) = lower_path(&wave_with_bar, FillRule::NonZero, AffineTransform::IDENTITY)?
    else {
        return Err(DrawError::GeometryOverflow);
    };
    assert!(segments_crossing_row(bar_shape.segments(), 7.5) > 30);
    assert_path_mask_matches_reference(
        "multi_peak_wave_with_crossings",
        &wave_with_bar,
        AffineTransform::IDENTITY,
        64,
    )?;

    let points = 45_u32;
    let step = 17_u32;
    let rosette_points: Vec<[f64; 2]> = (0..points)
        .map(|index| {
            let vertex = (index * step) % points;
            let angle = TAU * f64::from(vertex) / f64::from(points);
            [32.3 + 29.4 * angle.cos(), 32.7 + 29.4 * angle.sin()]
        })
        .collect();
    let rosette = Arc::new(PathData::from_contours(vec![polygon_contour(
        &rosette_points,
    )?]));
    let Some(rosette_shape) = lower_path(&rosette, FillRule::NonZero, AffineTransform::IDENTITY)?
    else {
        return Err(DrawError::GeometryOverflow);
    };
    assert!(segments_crossing_row(rosette_shape.segments(), 32.5) > 30);
    assert_path_mask_matches_reference(
        "star_rosette_45_17",
        &rosette,
        AffineTransform::IDENTITY,
        128,
    )?;
    Ok(())
}

#[test]
fn large_multi_contour_path_matches_reference() -> Result<(), DrawError> {
    let mut contours = Vec::new();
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
        contours.push(polygon_contour(&points)?);
    }
    let rings = Arc::new(PathData::from_contours(contours));
    assert_path_mask_matches_reference("large_200x200", &rings, AffineTransform::IDENTITY, 256)?;
    Ok(())
}
