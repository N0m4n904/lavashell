// SPDX-License-Identifier: GPL-3.0-only
use super::shadow_quad;
use crate::WorkingSpace;
use crate::error::GpuDrawError;
use crate::packing::axis_rrect::AxisRrectGeometry;
use crate::packing::geometry::{covered_hole, instance_quads, rect_area};
use crate::packing::test_support::{
    PackedSpecialized, assert_pairwise_disjoint, pack_specialized,
    pack_specialized_with_atlas_side, quad_rect,
};
use lavashell_draw::{
    AffineTransform, AtlasFormat, Clip, ClipShape, ClipSide, CornerRadii, CornerRadius, DrawError,
    PixelRect, PositiveScalar, RoundedRect, RoundedRectShape, RoundedShadow, ShadowInterior,
    WorkingColor,
};
use lavashell_draw_shaders::MenuGroup;
use lavashell_draw_shaders::shader_codes::{MaskSampling, ShaderCode, ShapeKind};

#[derive(Debug, thiserror::Error)]
enum CutoutRimTestError {
    #[error(transparent)]
    Gpu(#[from] GpuDrawError),
    #[error(transparent)]
    Draw(#[from] DrawError),
    #[error("axis-aligned rounded rectangle failed to produce axis geometry or record")]
    MissingAxisGeometry,
}

fn normalized_corner_radii(rect: PixelRect, radii: CornerRadii) -> [[f64; 2]; 4] {
    let mut corners = radii.corners().map(|corner| {
        let (rx, ry) = (corner.x().get(), corner.y().get());
        if rx > 0.0 && ry > 0.0 {
            [rx, ry]
        } else {
            [0.0, 0.0]
        }
    });
    let width = rect.width();
    let height = rect.height();
    let mut scale = 1.0_f64;
    for sum in [corners[0][0] + corners[1][0], corners[3][0] + corners[2][0]] {
        if sum > width {
            scale = scale.min(width / sum);
        }
    }
    for sum in [corners[0][1] + corners[3][1], corners[1][1] + corners[2][1]] {
        if sum > height {
            scale = scale.min(height / sum);
        }
    }
    if scale < 1.0 {
        for corner in &mut corners {
            corner[0] *= scale;
            corner[1] *= scale;
        }
    }
    corners
}

fn point_inside_rounded_rect(x: f64, y: f64, bounds: [f64; 4], corners: [[f64; 2]; 4]) -> bool {
    let [bx0, by0, bx1, by1] = bounds;
    if x < bx0 || x > bx1 || y < by0 || y > by1 {
        return false;
    }
    let [tl, tr, br, bl] = corners;
    let corner_checks = [
        (tl, (bx0 + tl[0]) - x, (by0 + tl[1]) - y),
        (tr, x - (bx1 - tr[0]), (by0 + tr[1]) - y),
        (br, x - (bx1 - br[0]), y - (by1 - br[1])),
        (bl, (bx0 + bl[0]) - x, y - (by1 - bl[1])),
    ];
    corner_checks.into_iter().all(|([rx, ry], dx, dy)| {
        if rx <= 0.0 || ry <= 0.0 || dx <= 0.0 || dy <= 0.0 {
            return true;
        }
        let u = dx / rx;
        let v = dy / ry;
        u * u + v * v <= 1.0
    })
}

fn pixel_enclosed_by_rounded_rect(
    pixel: PixelRect,
    bounds: [f64; 4],
    corners: [[f64; 2]; 4],
) -> bool {
    pixel
        .corners()
        .into_iter()
        .all(|(x, y)| point_inside_rounded_rect(x, y, bounds, corners))
}

fn assert_cutout_covers_every_non_enclosed_pixel_in(
    domain: PixelRect,
    cutout: RoundedRect,
    rim_rects: &[PixelRect],
    excluded: &[PixelRect],
) -> Result<(), DrawError> {
    let bounds = [
        cutout.rect.min_x(),
        cutout.rect.min_y(),
        cutout.rect.max_x(),
        cutout.rect.max_y(),
    ];
    let corners = normalized_corner_radii(cutout.rect, cutout.radii);
    let mut y = domain.min_y();
    while y < domain.max_y() {
        let mut x = domain.min_x();
        while x < domain.max_x() {
            let pixel = PixelRect::from_edges(x, y, x + 1.0, y + 1.0)?;
            let skip = excluded
                .iter()
                .any(|hole| hole.intersect(pixel) == Some(pixel));
            if !skip && !pixel_enclosed_by_rounded_rect(pixel, bounds, corners) {
                assert!(
                    rim_rects
                        .iter()
                        .any(|rect| rect.intersect(pixel) == Some(pixel)),
                    "uncovered cutout pixel {pixel:?}"
                );
            }
            x += 1.0;
        }
        y += 1.0;
    }
    Ok(())
}

pub(super) fn assert_cutout_covers_every_non_enclosed_pixel(
    cutout: RoundedRect,
    rim_rects: &[PixelRect],
    excluded: &[PixelRect],
) -> Result<(), DrawError> {
    assert_cutout_covers_every_non_enclosed_pixel_in(
        cutout.rect.covered_pixels(),
        cutout,
        rim_rects,
        excluded,
    )
}

fn corner_boxes(rect: PixelRect, radius: f64) -> Result<[PixelRect; 4], GpuDrawError> {
    let (x0, y0, x1, y1) = (rect.min_x(), rect.min_y(), rect.max_x(), rect.max_y());
    Ok([
        PixelRect::from_edges(x0, y0, x0 + radius, y0 + radius)?,
        PixelRect::from_edges(x1 - radius, y0, x1, y0 + radius)?,
        PixelRect::from_edges(x0, y1 - radius, x0 + radius, y1)?,
        PixelRect::from_edges(x1 - radius, y1 - radius, x1, y1)?,
    ])
}

pub(super) fn expected_corner_rim_area(
    rect: PixelRect,
    radius: f64,
    hole: Option<PixelRect>,
) -> Result<f64, GpuDrawError> {
    let corners = corner_boxes(rect, radius)?;
    Ok(corners
        .into_iter()
        .map(|corner| {
            let overlap = hole
                .and_then(|hole| corner.intersect(hole))
                .map_or(0.0, rect_area);
            rect_area(corner) - overlap
        })
        .sum())
}

fn cut_shadow(caster: RoundedRect) -> Result<RoundedShadow, GpuDrawError> {
    Ok(RoundedShadow {
        caster,
        sigma: PositiveScalar::new(24.0)?,
        color: WorkingColor::from_srgb_u8(0, 0, 0, 140),
        interior: ShadowInterior::Cut,
    })
}

fn packed_cut_shadow_rims(caster: RoundedRect) -> Result<Vec<PixelRect>, GpuDrawError> {
    let shadow = cut_shadow(caster)?;
    let packed =
        pack_specialized_with_atlas_side(512, 1024, WorkingSpace::LinearRec2020, |leaf| {
            leaf.rounded_shadow(shadow);
            Ok(())
        })?;
    assert_eq!(
        packed.groups(),
        [MenuGroup::Rects.group(), MenuGroup::AxisRounded.group()]
    );
    Ok(packed.runs[1]
        .1
        .iter()
        .map(|instance| quad_rect(instance.quad))
        .collect::<Result<_, _>>()?)
}

fn assert_cached_cut_shadow_runs(
    packed: &PackedSpecialized,
    shadow: RoundedShadow,
    cutout: RoundedRect,
    radius: f64,
) -> Result<(), GpuDrawError> {
    assert_eq!(
        packed.groups(),
        [MenuGroup::Rects.group(), MenuGroup::AxisRounded.group()]
    );
    assert_eq!(packed.mask_upload_formats, []);
    assert_eq!(packed.shadow_mask_render_formats, [AtlasFormat::R16F]);
    let cutout_box = cutout.rect.covered_pixels();
    let hole = covered_hole(&RoundedRectShape::new(cutout, AffineTransform::IDENTITY)?);
    let corners = corner_boxes(cutout.rect, radius)?;
    let mut all_rects = Vec::new();
    let mut rim_rects = Vec::new();
    for instance in &packed.runs[0].1 {
        assert_eq!(instance.clips, [0; 4]);
        assert_eq!(instance.shape[0], ShapeKind::Glyph.code());
        assert_eq!(instance.shape[3], MaskSampling::Bilinear.code());
        let rect = quad_rect(instance.quad)?;
        assert!(!rect.overlaps(cutout_box));
        all_rects.push(rect);
    }
    for instance in &packed.runs[1].1 {
        assert_eq!(instance.clips, [0; 4]);
        assert_eq!(instance.shape[0], ShapeKind::AxisCutout.code());
        assert_eq!(instance.shape[3], MaskSampling::Bilinear.code());
        let rect = quad_rect(instance.quad)?;
        assert_eq!(rect.intersect(cutout_box), Some(rect));
        assert!(hole.is_some_and(|hole| !rect.overlaps(hole)));
        assert!(
            corners
                .iter()
                .any(|corner| corner.intersect(rect) == Some(rect))
        );
        all_rects.push(rect);
        rim_rects.push(rect);
    }
    assert_ne!(packed.runs[0].1.len(), 0);
    assert_ne!(packed.runs[1].1.len(), 0);
    assert_pairwise_disjoint(&all_rects);
    let full_quad = shadow_quad(shadow, PixelRect::from_edges(0.0, 0.0, 512.0, 512.0)?)?;
    let outer_area: f64 = packed.runs[0]
        .1
        .iter()
        .map(|instance| quad_rect(instance.quad).map(rect_area))
        .sum::<Result<_, _>>()?;
    assert_eq!(outer_area, rect_area(full_quad) - rect_area(cutout_box));
    let rim_area: f64 = rim_rects.iter().copied().map(rect_area).sum();
    assert_eq!(
        rim_area,
        expected_corner_rim_area(cutout.rect, radius, hole)?
    );
    assert_cutout_covers_every_non_enclosed_pixel(cutout, &rim_rects, &[])?;
    Ok(())
}

#[test]
fn cached_cut_shadow_routes_outer_to_rects_and_axis_cutout_rim_to_axis_rounded()
-> Result<(), GpuDrawError> {
    let caster_rect = PixelRect::from_edges(120.0, 120.0, 320.0, 240.0)?;
    let caster = RoundedRect::new(caster_rect, CornerRadii::uniform(16.0)?);
    let shadow = cut_shadow(caster)?;
    let packed = pack_specialized(512, |leaf| {
        leaf.rounded_shadow(shadow);
        Ok(())
    })?;
    assert_cached_cut_shadow_runs(&packed, shadow, caster, 16.0)
}

#[test]
fn outside_clipped_cached_drop_shadow_routes_outer_to_rects_and_axis_cutout_rim_to_axis_rounded()
-> Result<(), GpuDrawError> {
    let card_rect = PixelRect::from_edges(120.0, 120.0, 320.0, 240.0)?;
    let card = RoundedRect::new(card_rect, CornerRadii::uniform(16.0)?);
    let caster_rect = PixelRect::from_edges(120.0, 128.0, 320.0, 248.0)?;
    let shadow = RoundedShadow {
        caster: RoundedRect::new(caster_rect, CornerRadii::uniform(16.0)?),
        sigma: PositiveScalar::new(24.0)?,
        color: WorkingColor::from_srgb_u8(0, 0, 0, 140),
        interior: ShadowInterior::Drawn,
    };
    let outside = Clip {
        shape: ClipShape::RoundedRect(card),
        side: ClipSide::Outside,
    };
    let packed = pack_specialized(512, |leaf| {
        leaf.clipped(outside, |clipped| clipped.rounded_shadow(shadow));
        Ok(())
    })?;
    assert_cached_cut_shadow_runs(&packed, shadow, card, 16.0)
}

#[test]
fn rounded_card_and_pill_cut_shadows_emit_only_corner_rims_and_sharp_card_emits_no_rim()
-> Result<(), GpuDrawError> {
    let card_rect = PixelRect::from_edges(40.0, 80.0, 440.0, 320.0)?;
    let card = RoundedRect::new(card_rect, CornerRadii::uniform(16.0)?);
    let card_corners = corner_boxes(card_rect, 16.0)?;
    let card_rims = packed_cut_shadow_rims(card)?;
    for &rect in &card_rims {
        assert!(
            card_corners
                .iter()
                .any(|corner| corner.intersect(rect) == Some(rect)),
            "straight interior strip leaked into AxisCutout: {rect:?}"
        );
    }
    let card_hole = covered_hole(&RoundedRectShape::new(card, AffineTransform::IDENTITY)?);
    let new_card_rim: f64 = card_rims.iter().copied().map(rect_area).sum();
    assert_eq!(
        new_card_rim,
        expected_corner_rim_area(card_rect, 16.0, card_hole)?
    );
    assert_cutout_covers_every_non_enclosed_pixel(card, &card_rims, &[])?;

    let pill_rect = PixelRect::from_edges(40.0, 160.0, 440.0, 200.0)?;
    let pill = RoundedRect::new(pill_rect, CornerRadii::uniform(20.0)?);
    let pill_rims = packed_cut_shadow_rims(pill)?;
    let pill_middle = PixelRect::from_edges(60.0, 160.0, 420.0, 200.0)?;
    assert!(pill_rims.iter().all(|rect| !rect.overlaps(pill_middle)));
    assert_cutout_covers_every_non_enclosed_pixel(pill, &pill_rims, &[])?;

    let sharp_shadow = cut_shadow(RoundedRect::sharp(card_rect))?;
    let packed_sharp =
        pack_specialized_with_atlas_side(512, 1024, WorkingSpace::LinearRec2020, |leaf| {
            leaf.rounded_shadow(sharp_shadow);
            Ok(())
        })?;
    assert_eq!(packed_sharp.groups(), [MenuGroup::Rects.group()]);
    Ok(())
}

#[test]
fn cutout_rim_preserves_fractional_bounds_and_uneven_elliptical_corners() -> Result<(), GpuDrawError>
{
    let fractional = RoundedRect::new(
        PixelRect::from_edges(100.25, 90.5, 320.75, 230.25)?,
        CornerRadii::uniform(16.25)?,
    );
    let fractional_rims = packed_cut_shadow_rims(fractional)?;
    assert_pairwise_disjoint(&fractional_rims);
    assert_cutout_covers_every_non_enclosed_pixel(fractional, &fractional_rims, &[])?;

    let uneven = RoundedRect::new(
        PixelRect::from_edges(80.0, 100.0, 360.0, 260.0)?,
        CornerRadii::new(
            CornerRadius::elliptical(28.0, 14.0)?,
            CornerRadius::ZERO,
            CornerRadius::elliptical(12.0, 30.0)?,
            CornerRadius::circular(20.0)?,
        ),
    );
    let uneven_rims = packed_cut_shadow_rims(uneven)?;
    assert_pairwise_disjoint(&uneven_rims);
    let sharp_corner = PixelRect::from_edges(330.0, 100.0, 360.0, 130.0)?;
    assert!(uneven_rims.iter().all(|rect| !rect.overlaps(sharp_corner)));
    assert_cutout_covers_every_non_enclosed_pixel(uneven, &uneven_rims, &[])?;
    Ok(())
}

#[test]
fn cutout_rim_handles_clip_holes_no_band_ellipse_and_large_f32_coordinates()
-> Result<(), CutoutRimTestError> {
    let caster = RoundedRect::new(
        PixelRect::from_edges(100.0, 100.0, 340.0, 260.0)?,
        CornerRadii::uniform(18.0)?,
    );
    let hole_rect = PixelRect::from_edges(90.0, 90.0, 350.0, 245.0)?;
    let hole_clip = Clip {
        shape: ClipShape::RoundedRect(RoundedRect::sharp(hole_rect)),
        side: ClipSide::Outside,
    };
    let shape = RoundedRectShape::new(caster, AffineTransform::IDENTITY)?;
    let caster_box = caster.rect.covered_pixels();
    let rim_input = instance_quads(caster_box, covered_hole(&shape), &[hole_rect]);
    let geometry = AxisRrectGeometry::of(&shape).ok_or(CutoutRimTestError::MissingAxisGeometry)?;
    let (record, is_sharp) = geometry
        .record()?
        .ok_or(CutoutRimTestError::MissingAxisGeometry)?;
    assert!(!is_sharp);
    let trimmed = geometry.cutout_rim_quads(record, &rim_input)?;
    assert_pairwise_disjoint(&trimmed);
    assert!(trimmed.iter().all(|rect| !rect.overlaps(hole_rect)));
    assert_cutout_covers_every_non_enclosed_pixel(caster, &trimmed, &[hole_rect])?;

    let clipped_shadow = cut_shadow(caster)?;
    let packed_hole = pack_specialized(512, |leaf| {
        leaf.clipped(hole_clip, |clipped| clipped.rounded_shadow(clipped_shadow));
        Ok(())
    })?;
    let hole_rects: Vec<PixelRect> = packed_hole
        .runs
        .iter()
        .flat_map(|run| run.1.iter())
        .map(|instance| quad_rect(instance.quad))
        .collect::<Result<_, _>>()?;
    let clip_hole = covered_hole(&RoundedRectShape::new(
        RoundedRect::sharp(hole_rect),
        AffineTransform::IDENTITY,
    )?);
    assert_pairwise_disjoint(&hole_rects);
    assert!(clip_hole.is_some_and(|hole| hole_rects.iter().all(|rect| !rect.overlaps(hole))));
    assert_cutout_covers_every_non_enclosed_pixel(caster, &hole_rects, &[hole_rect])?;

    let ellipse = RoundedRect::new(
        PixelRect::from_edges(180.0, 180.0, 228.0, 216.0)?,
        CornerRadii::all(CornerRadius::elliptical(24.0, 18.0)?),
    );
    let ellipse_rims = packed_cut_shadow_rims(ellipse)?;
    assert_pairwise_disjoint(&ellipse_rims);
    assert_cutout_covers_every_non_enclosed_pixel(ellipse, &ellipse_rims, &[])?;

    let base = f64::from(1_u32 << f32::MANTISSA_DIGITS);
    let large = RoundedRect::new(
        PixelRect::from_edges(base + 1.0, base + 1.0, base + 121.0, base + 81.0)?,
        CornerRadii::uniform(16.0)?,
    );
    let large_shape = RoundedRectShape::new(large, AffineTransform::IDENTITY)?;
    let large_box = large.rect.covered_pixels();
    let large_geometry =
        AxisRrectGeometry::of(&large_shape).ok_or(CutoutRimTestError::MissingAxisGeometry)?;
    let (large_record, large_sharp) = large_geometry
        .record()?
        .ok_or(CutoutRimTestError::MissingAxisGeometry)?;
    assert!(!large_sharp);
    let large_rims = large_geometry.cutout_rim_quads(large_record, &[large_box])?;
    assert_pairwise_disjoint(&large_rims);
    assert_cutout_covers_every_non_enclosed_pixel(large, &large_rims, &[])?;
    let narrowed_large = RoundedRect::new(
        PixelRect::from_edges(
            f64::from(large_record.bounds[0]),
            f64::from(large_record.bounds[1]),
            f64::from(large_record.bounds[2]),
            f64::from(large_record.bounds[3]),
        )?,
        CornerRadii::uniform(16.0)?,
    );
    assert_cutout_covers_every_non_enclosed_pixel_in(large_box, narrowed_large, &large_rims, &[])?;
    Ok(())
}

#[test]
fn clip_hole_covering_every_non_enclosed_rim_pixel_drops_axis_cutout_rim()
-> Result<(), GpuDrawError> {
    let caster = RoundedRect::new(
        PixelRect::from_edges(100.0, 100.0, 300.0, 220.0)?,
        CornerRadii::new(
            CornerRadius::circular(16.0)?,
            CornerRadius::circular(16.0)?,
            CornerRadius::ZERO,
            CornerRadius::ZERO,
        ),
    );
    let hole_rect = PixelRect::from_edges(90.0, 90.0, 310.0, 210.0)?;
    let hole_clip = Clip {
        shape: ClipShape::RoundedRect(RoundedRect::sharp(hole_rect)),
        side: ClipSide::Outside,
    };
    let shadow = cut_shadow(caster)?;
    let packed = pack_specialized(512, |leaf| {
        leaf.clipped(hole_clip, |clipped| clipped.rounded_shadow(shadow));
        Ok(())
    })?;
    assert_ne!(packed.runs, []);
    assert!(!packed.groups().contains(&MenuGroup::AxisRounded.group()));
    assert!(
        packed
            .runs
            .iter()
            .flat_map(|run| run.1.iter())
            .all(|instance| instance.shape[0] != ShapeKind::AxisCutout.code())
    );
    assert_cutout_covers_every_non_enclosed_pixel(caster, &[], &[hole_rect])?;
    Ok(())
}
