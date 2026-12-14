// SPDX-License-Identifier: GPL-3.0-only
mod fast_paths;
mod overwrite;
mod smooth_gradients;

use super::*;
use crate::frame_inputs::{BoundExternalImages, ProgramSupport, RootInputs, SampledExternal};
use crate::instance_space::InstanceSpace;
use crate::packing::test_support::{assert_pairwise_disjoint, pack_specialized, quad_rect};
use crate::packing::{FrameData, FrameShading, PathTileCache, PieceRouting, SurfacePacking};
use crate::staged_bytes::{MaskStaging, TexelStaging};
use crate::steps::RootStart;
use lavashell_draw::{
    AffineTransform, AtlasFormat, Clip, ClipOutline, ClipShape, ClipSide, CornerRadii,
    CornerRadius, DrawError, ExternalImageId, FramePlanner, FrameSession, FramesInFlight,
    GlyphAtlas, GlyphAtlasHost, GradientExtend, GradientKind, GradientSpec, GradientStop,
    GradientStops, InterpolationSpace, LinearRec2020, LoweringScope, OutputColorSpace, Paint,
    PathCache, PixelExtent, PositiveScalar, PrimitiveCommand, ProgramId, RetainedLeaf, RoundedRect,
    RoundedRectShape, RoundedShadow, ShadowInterior, ShapeArena, UnitInterval, VectorPoint,
    WorkingColor,
};
use lavashell_draw_shaders::shader_codes::BrushKind;
use lavashell_draw_shaders::{DualSource, MenuGroup, Partition};
use lavashell_test_draw_gpu::StandInSampling;
use std::num::NonZeroUsize;
use std::sync::Arc;

const CORNER_QUADRANTS: [(f64, f64); 4] = [(-1.0, -1.0), (1.0, -1.0), (1.0, 1.0), (-1.0, 1.0)];

fn shape(
    edges: [f64; 4],
    radii: CornerRadii,
    transform: AffineTransform,
) -> Result<RoundedRectShape, DrawError> {
    let [min_x, min_y, max_x, max_y] = edges;
    RoundedRectShape::new(
        RoundedRect::new(PixelRect::from_edges(min_x, min_y, max_x, max_y)?, radii),
        transform,
    )
}

fn lies_inside(shape: &RoundedRectShape, (x, y): (f64, f64)) -> bool {
    let [m0, _zero_shear_y, _zero_shear_x, m3, m4, m5] = shape.transform().matrix();
    let (x, y) = ((x - m4) / m0, (y - m5) / m3);
    let rect = shape.rect();
    let center = (
        f64::midpoint(rect.min_x(), rect.max_x()),
        f64::midpoint(rect.min_y(), rect.max_y()),
    );
    let corners = shape.radii().clockwise_from_top_left();
    let inside_rect =
        (rect.min_x()..=rect.max_x()).contains(&x) && (rect.min_y()..=rect.max_y()).contains(&y);
    inside_rect
        && (corners.into_iter().zip(CORNER_QUADRANTS)).all(|(radii, (toward_x, toward_y))| {
            let corner_x = center.0 + toward_x * (rect.width() / 2.0 - radii.x());
            let corner_y = center.1 + toward_y * (rect.height() / 2.0 - radii.y());
            let in_corner_square =
                (x - corner_x) * toward_x > 0.0 && (y - corner_y) * toward_y > 0.0;
            !in_corner_square
                || ((x - corner_x) / radii.x()).powi(2) + ((y - corner_y) / radii.y()).powi(2)
                    <= 1.0
        })
}

#[test]
fn every_corner_of_the_hole_left_out_of_a_band_lies_inside_its_inner_shape()
-> Result<(), GpuDrawError> {
    let mixed = CornerRadii::new(
        CornerRadius::elliptical(12.0, 30.0)?,
        CornerRadius::elliptical(40.0, 8.0)?,
        CornerRadius::elliptical(0.0, 0.0)?,
        CornerRadius::elliptical(25.0, 25.0)?,
    );
    let mirrored = AffineTransform::new([-2.5, 0.0, 0.0, 3.25, 400.0, 7.0])?;
    let shapes = [
        (
            [468.75, 948.75, 971.25, 1451.25],
            CornerRadii::uniform(251.25)?,
            AffineTransform::IDENTITY,
        ),
        (
            [127.0, 2867.0, 1313.0, 3053.0],
            CornerRadii::uniform(93.0)?,
            AffineTransform::IDENTITY,
        ),
        (
            [10.5, 20.25, 300.0, 140.0],
            mixed,
            AffineTransform::IDENTITY,
        ),
        (
            [10.0, 10.0, 90.0, 50.0],
            CornerRadii::uniform(18.0)?,
            mirrored,
        ),
        (
            [4.0, 4.0, 60.0, 60.0],
            CornerRadii::uniform(0.001)?,
            AffineTransform::IDENTITY,
        ),
    ];
    for (edges, radii, transform) in shapes {
        let inner = shape(edges, radii, transform)?;
        let hole = covered_hole(&inner);
        assert!(
            hole.is_some_and(|hole| hole.corners().into_iter().all(|at| lies_inside(&inner, at))),
            "{hole:?} reaches outside {inner:?}"
        );
    }
    Ok(())
}

#[test]
fn the_hole_left_out_of_a_ring_spans_the_square_inscribed_in_its_inner_circle_less_a_pixel_on_each_side()
-> Result<(), GpuDrawError> {
    let radius = 251.25;
    let inner = shape(
        [
            720.0 - radius,
            1200.0 - radius,
            720.0 + radius,
            1200.0 + radius,
        ],
        CornerRadii::uniform(radius)?,
        AffineTransform::IDENTITY,
    )?;
    let inscribed_side = radius * std::f64::consts::SQRT_2;
    let hole = covered_hole(&inner);
    assert!(
        hole.is_some_and(|hole| hole.width().min(hole.height()) >= inscribed_side - 2.0),
        "{hole:?} leaves out less than the square of side {inscribed_side} inscribed in the ring"
    );
    Ok(())
}

fn lowered_shadow(
    caster: RoundedRect,
    interior: ShadowInterior,
    clips: &[Clip],
) -> Result<Option<(PrimitiveOp, ShapeArena)>, DrawError> {
    let mut shapes = ShapeArena::default();
    let mut paths = PathCache::default();
    let mut scope = LoweringScope::ROOT;
    for clip in clips {
        let Some(clipped) = scope.clipped_by(clip, &mut shapes, &mut paths)? else {
            return Ok(None);
        };
        scope = clipped;
    }
    let command = PrimitiveCommand::RoundedShadow(RoundedShadow {
        caster,
        sigma: PositiveScalar::new(8.0)?,
        color: WorkingColor::new(LinearRec2020::BLACK, UnitInterval::ONE),
        interior,
    });
    let Some(op) = PrimitiveOp::lower(&command, scope, &mut shapes, &mut paths)? else {
        return Ok(None);
    };
    Ok(Some((op, shapes)))
}

fn cutout_holes_of(op: &PrimitiveOp, shapes: &ShapeArena) -> Vec<PixelRect> {
    let clips = op.clip().map_or(&[][..], |clip| shapes.outline_clips(clip));
    (clips.iter())
        .filter_map(|clip| match (clip.side(), clip.outline()) {
            (ClipSide::Outside, ClipOutline::RoundedRect(id)) => {
                shapes.shape(*id).and_then(covered_hole)
            }
            _ => None,
        })
        .collect()
}

fn quads_of(op: &PrimitiveOp, shapes: &ShapeArena) -> Vec<PixelRect> {
    let Some(quad) = op.visible_local_bounds().map(PixelRect::covered_pixels) else {
        return Vec::new();
    };
    let shape_hole =
        shape_hole_id(op.shape()).and_then(|id| shapes.shape(id).and_then(covered_hole));
    let clip_holes = cutout_holes_of(op, shapes);
    instance_quads(quad, shape_hole, &clip_holes).to_vec()
}

#[test]
fn cut_shadow_emits_edge_quads_excluding_its_caster_interior() -> Result<(), GpuDrawError> {
    let caster_rect = PixelRect::from_edges(100.0, 100.0, 400.0, 260.0)?;
    let caster = RoundedRect::new(caster_rect, CornerRadii::uniform(16.0)?);
    let shadow = RoundedShadow {
        caster,
        sigma: PositiveScalar::new(8.0)?,
        color: WorkingColor::new(LinearRec2020::BLACK, UnitInterval::ONE),
        interior: ShadowInterior::Cut,
    };
    let expected_quad = caster_rect
        .grown(lavashell_draw::NonNegativeScalar::new(
            shadow.reach(lavashell_draw::BlendMode::SrcOver),
        )?)?
        .covered_pixels();
    let caster_box = caster_rect.covered_pixels();
    let caster_shape = RoundedRectShape::new(caster, AffineTransform::IDENTITY)?;
    let expected_hole = covered_hole(&caster_shape).and_then(|hole| hole.intersect(expected_quad));
    let packed = pack_specialized(512, |leaf| {
        leaf.rounded_shadow(shadow);
        Ok(())
    })?;
    let mut quads = Vec::new();
    let mut outer_quads = Vec::new();
    let mut rim_quads = Vec::new();
    for run in &packed.runs {
        for instance in &run.1 {
            let rect = quad_rect(instance.quad)?;
            assert_eq!(rect.intersect(expected_quad), Some(rect));
            quads.push(rect);
            if rect.overlaps(caster_box) {
                rim_quads.push(rect);
            } else {
                outer_quads.push(rect);
            }
        }
    }
    assert_eq!(outer_quads.len(), 4);
    assert_eq!(rim_quads.len(), 8);
    assert_pairwise_disjoint(&quads);
    assert!(expected_hole.is_some_and(|hole| quads.iter().all(|quad| !quad.overlaps(hole))));
    let outer_area: f64 = outer_quads.iter().copied().map(rect_area).sum();
    assert_eq!(outer_area, rect_area(expected_quad) - rect_area(caster_box));
    let corner_boxes = [
        PixelRect::from_edges(100.0, 100.0, 116.0, 116.0)?,
        PixelRect::from_edges(384.0, 100.0, 400.0, 116.0)?,
        PixelRect::from_edges(100.0, 244.0, 116.0, 260.0)?,
        PixelRect::from_edges(384.0, 244.0, 400.0, 260.0)?,
    ];
    let expected_rim_area: f64 = corner_boxes
        .into_iter()
        .map(|corner| {
            let overlap = expected_hole
                .and_then(|hole| corner.intersect(hole))
                .map_or(0.0, rect_area);
            rect_area(corner) - overlap
        })
        .sum();
    let rim_area: f64 = rim_quads.iter().copied().map(rect_area).sum();
    assert_eq!(rim_area, expected_rim_area);
    assert!(rim_quads.iter().all(|quad| {
        corner_boxes
            .iter()
            .any(|corner| corner.intersect(*quad) == Some(*quad))
    }));
    let mut y = caster_box.min_y();
    while y < caster_box.max_y() {
        let mut x = caster_box.min_x();
        while x < caster_box.max_x() {
            let pixel = PixelRect::from_edges(x, y, x + 1.0, y + 1.0)?;
            let enclosed = pixel
                .corners()
                .into_iter()
                .all(|corner| lies_inside(&caster_shape, corner));
            if !enclosed {
                assert!(
                    rim_quads
                        .iter()
                        .any(|quad| quad.intersect(pixel) == Some(pixel)),
                    "uncovered caster rim pixel {pixel:?}"
                );
            }
            x += 1.0;
        }
        y += 1.0;
    }
    Ok(())
}

#[test]
fn outer_clipped_drawn_shadow_emits_edge_quads_excluding_the_largest_cutout()
-> Result<(), GpuDrawError> {
    let caster = RoundedRect::new(
        PixelRect::from_edges(100.0, 104.0, 400.0, 264.0)?,
        CornerRadii::uniform(16.0)?,
    );
    let small_cutout = RoundedRect::new(
        PixelRect::from_edges(120.0, 120.0, 180.0, 180.0)?,
        CornerRadii::uniform(8.0)?,
    );
    let card_cutout = RoundedRect::new(
        PixelRect::from_edges(100.0, 100.0, 400.0, 260.0)?,
        CornerRadii::uniform(16.0)?,
    );
    let clips = [
        Clip {
            shape: ClipShape::RoundedRect(small_cutout),
            side: ClipSide::Outside,
        },
        Clip {
            shape: ClipShape::RoundedRect(card_cutout),
            side: ClipSide::Outside,
        },
    ];
    let lowered = lowered_shadow(caster, ShadowInterior::Drawn, &clips)?;
    assert!(lowered.is_some());
    if let Some((op, shapes)) = lowered {
        let expected_quad = op.visible_local_bounds().map(PixelRect::covered_pixels);
        let expected_hole = covered_hole(&RoundedRectShape::new(
            card_cutout,
            AffineTransform::IDENTITY,
        )?)
        .and_then(|hole| hole.intersect(expected_quad?));
        let quads = quads_of(&op, &shapes);
        assert_eq!(
            expected_quad
                .zip(expected_hole)
                .map(|(quad, hole)| edge_quads(quad, hole).to_vec()),
            Some(quads.clone())
        );
        assert_eq!(quads.len(), 4);
        assert!(expected_hole.is_some_and(|hole| quads.iter().all(|quad| !quad.overlaps(hole))));
    }

    let unclipped = lowered_shadow(caster, ShadowInterior::Drawn, &[])?;
    assert!(unclipped.is_some());
    if let Some((unclipped_op, unclipped_shapes)) = unclipped {
        let unclipped_quad = unclipped_op
            .visible_local_bounds()
            .map(PixelRect::covered_pixels);
        let unclipped_quads = quads_of(&unclipped_op, &unclipped_shapes);
        assert_eq!(unclipped_quad.map(|quad| vec![quad]), Some(unclipped_quads));
    }
    Ok(())
}

struct StubAtlasHost;

impl GlyphAtlasHost for StubAtlasHost {
    fn largest_image_side(&self) -> u32 {
        64
    }

    fn frames_in_flight(&self) -> FramesInFlight {
        FramesInFlight::default()
    }

    fn spare_memory_bytes(&self) -> Option<u64> {
        None
    }
}

struct NoPrograms;

impl ProgramSupport for NoPrograms {
    fn draws_program(&self, _: ProgramId) -> bool {
        false
    }
}

struct NoExternals;

impl BoundExternalImages for NoExternals {
    type Sampling = StandInSampling;

    fn sampled(&self, _: &ExternalImageId) -> Option<SampledExternal<StandInSampling>> {
        None
    }
}

#[test]
fn packing_a_retained_leaf_with_shared_outside_clips_cuts_each_shadow_and_reuses_the_leaf()
-> Result<(), GpuDrawError> {
    let card = RoundedRect::new(
        PixelRect::from_edges(100.0, 100.0, 400.0, 260.0)?,
        CornerRadii::uniform(16.0)?,
    );
    let shadow = RoundedShadow {
        caster: RoundedRect::new(
            PixelRect::from_edges(100.0, 104.0, 400.0, 264.0)?,
            CornerRadii::uniform(16.0)?,
        ),
        sigma: PositiveScalar::new(8.0)?,
        color: WorkingColor::new(LinearRec2020::BLACK, UnitInterval::ONE),
        interior: ShadowInterior::Drawn,
    };
    let outside = Clip {
        shape: ClipShape::RoundedRect(card),
        side: ClipSide::Outside,
    };
    let leaf = RetainedLeaf::record(|leaf| {
        leaf.clipped(outside, |outside| {
            outside.rounded_shadow(shadow);
            outside.rounded_shadow(shadow);
        });
    })?;
    let staging = MaskStaging::new(|format| {
        let texel_bytes = match format {
            AtlasFormat::R8 => NonZeroUsize::MIN,
            AtlasFormat::R16F => NonZeroUsize::MIN.saturating_add(1),
            AtlasFormat::Rgba8 | AtlasFormat::Rgba8Srgb => NonZeroUsize::MIN.saturating_add(3),
            AtlasFormat::Rgba16F => NonZeroUsize::MIN.saturating_add(7),
        };
        Ok::<_, GpuDrawError>(TexelStaging {
            texel_bytes: texel_bytes.get(),
            offset_alignment: texel_bytes,
        })
    })?;
    let mut frame = FrameData::new(staging);
    let partition = Partition::full();
    let mut atlas = GlyphAtlas::new(&StubAtlasHost);
    let mut space = InstanceSpace::new(());
    let mut path_tiles = PathTileCache::default();
    let extent = PixelExtent::new(512, 512)?;
    for frame_index in 0..2_u64 {
        let mut session = FrameSession::default();
        let mut draft = session.begin(extent);
        draft.draw(|draft| draft.place_retained(&leaf));
        let plan = FramePlanner::default().plan(draft.finish_borrowed())?;
        atlas.start_frame(&StubAtlasHost);
        space.start_frame();
        frame.pack_in_space(
            &plan,
            FrameShading {
                dual_source: DualSource::Supported,
                programs: &NoPrograms,
                routing: PieceRouting {
                    partition: &partition,
                    workload: None,
                },
            },
            RootInputs {
                external: &NoExternals,
                start: RootStart::Planned,
                output_headroom: OutputColorSpace::SrgbRgba8.headroom(),
            },
            SurfacePacking {
                atlas: &mut atlas,
                space: &mut space,
                path_tiles: &mut path_tiles,
            },
            FramesInFlight::new(frame_index, frame_index)?,
            crate::WorkingSpace::LinearRec2020,
        )?;
        atlas.commit_frame();
        space.commit_frame();
        assert_eq!(frame.instance_order.len(), 16);
        assert_eq!(frame.space_writes.is_empty(), frame_index == 1);
    }
    Ok(())
}
