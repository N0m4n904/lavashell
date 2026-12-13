// SPDX-License-Identifier: GPL-3.0-only
use super::{OutlinePackTestFailure, glyph_run_of_size, gradient, pack_scene, rounded_rect, solid};
use crate::error::GpuDrawError;
use crate::packing::test_support::pack_settled_specialized;
use lavashell_draw::{
    AtlasFormat, DrawError, FillRule, PathCommand, PathContour, PathData, PixelRect, RetainedLeaf,
    RoundedRect, VectorPoint,
};
use lavashell_draw_shaders::MenuGroup;
use lavashell_draw_shaders::shader_codes::{MaskSampling, ShaderCode, ShapeKind};
use std::sync::Arc;

fn diamond_in(bounds: [f64; 4]) -> Result<Arc<PathData>, DrawError> {
    let [left, top, right, bottom] = bounds;
    let mid_x = f64::midpoint(left, right);
    let mid_y = f64::midpoint(top, bottom);
    Ok(Arc::new(PathData::from_contours(vec![PathContour::new(
        vec![
            PathCommand::MoveTo(VectorPoint::new(mid_x, top)?),
            PathCommand::LineTo(VectorPoint::new(right, mid_y)?),
            PathCommand::LineTo(VectorPoint::new(mid_x, bottom)?),
            PathCommand::LineTo(VectorPoint::new(left, mid_y)?),
            PathCommand::Close,
        ],
    )])))
}

#[test]
fn icon_inside_rounded_tile_outside_inscribed_bands_strips_clip_and_uses_path_mask()
-> Result<(), GpuDrawError> {
    let tile = rounded_rect([10.0, 10.0, 66.0, 66.0], 16.0)?;
    let icon = diamond_in([25.0, 25.0, 51.0, 51.0])?;

    let local_packed = pack_settled_specialized(256, |leaf| {
        leaf.clipped(tile, |inside| {
            inside.fill_path(Arc::clone(&icon), FillRule::NonZero, solid());
        });
        Ok(())
    })?;
    assert_eq!(local_packed.groups(), [MenuGroup::Rects.group()]);
    assert_eq!(local_packed.mask_upload_formats, [AtlasFormat::R16F]);
    assert_eq!(local_packed.clips, [[0; 4]]);
    assert_eq!(local_packed.runs[0].1[0].shape[0], ShapeKind::Glyph.code());
    assert_eq!(
        local_packed.runs[0].1[0].shape[3],
        MaskSampling::SingleChannel.code()
    );

    let retained = RetainedLeaf::record(|leaf| {
        leaf.fill_path(icon, FillRule::NonZero, solid());
    })?;
    let placed_packed = pack_settled_specialized(256, |leaf| {
        leaf.clipped(tile, |inside| inside.place_retained(&retained));
        Ok(())
    })?;
    assert_eq!(placed_packed.groups(), [MenuGroup::Rects.group()]);
    assert_eq!(placed_packed.mask_upload_formats, [AtlasFormat::R16F]);
    assert_eq!(placed_packed.runs[0].1[0].shape[0], ShapeKind::Glyph.code());
    Ok(())
}

#[test]
fn glyphs_inside_small_rounded_pill_outside_inscribed_bands_strip_clip_and_route_to_rects()
-> Result<(), OutlinePackTestFailure> {
    let pill = rounded_rect([10.0, 10.0, 70.0, 30.0], 8.0)?;
    let text = glyph_run_of_size(17.0, 13.0, 46, 14)?;

    let local_packed = pack_scene(|leaf| {
        leaf.clipped(pill, |inside| {
            inside.draw_glyphs(Arc::clone(&text), solid());
        });
        Ok(())
    })?;
    assert_eq!(local_packed.groups(), [MenuGroup::Rects.group()]);
    assert_eq!(local_packed.clips, [[0; 4]]);

    let retained = RetainedLeaf::record(|leaf| {
        leaf.draw_glyphs(text, solid());
    })?;
    let placed_packed = pack_scene(|leaf| {
        leaf.clipped(pill, |inside| inside.place_retained(&retained));
        Ok(())
    })?;
    assert_eq!(placed_packed.groups(), [MenuGroup::Rects.group()]);
    Ok(())
}

#[test]
fn identical_and_concentric_rounded_rects_and_bands_strip_local_and_placement_clips()
-> Result<(), GpuDrawError> {
    let pill = rounded_rect([16.0, 16.0, 136.0, 56.0], 14.0)?;
    let band_inner = rounded_rect([20.0, 20.0, 132.0, 52.0], 10.0)?;
    let grad_chip = rounded_rect([16.0, 72.0, 136.0, 112.0], 14.0)?;
    let shaded = gradient()?;

    let local_packed = pack_scene(|leaf| {
        leaf.clipped(pill, |inside| {
            inside.fill_rounded_rect(pill, solid());
            inside.fill_band(pill, band_inner, solid());
        });
        leaf.clipped(grad_chip, |inside| {
            inside.fill_rounded_rect(grad_chip, shaded.clone());
        });
        Ok(())
    })?;
    assert_eq!(
        local_packed.groups(),
        [
            MenuGroup::Rects.group(),
            MenuGroup::AxisRounded.group(),
            MenuGroup::Rects.group(),
            MenuGroup::AxisRounded.group(),
        ]
    );
    let local_shapes: Vec<u32> = local_packed
        .runs
        .iter()
        .flat_map(|run| run.1.iter().map(|instance| instance.shape[0]))
        .collect();
    assert!(local_shapes.contains(&ShapeKind::AxisRoundedRect.code()));
    assert!(local_shapes.contains(&ShapeKind::AxisBand.code()));
    assert!(local_packed.clips.iter().all(|words| *words == [0; 4]));

    let retained_pill = RetainedLeaf::record(|leaf| {
        leaf.fill_rounded_rect(pill, solid());
        leaf.fill_band(pill, band_inner, solid());
    })?;
    let retained_grad = RetainedLeaf::record(|leaf| {
        leaf.fill_rounded_rect(grad_chip, shaded);
    })?;
    let placed_packed = pack_scene(|leaf| {
        leaf.clipped(pill, |inside| inside.place_retained(&retained_pill));
        leaf.clipped(grad_chip, |inside| inside.place_retained(&retained_grad));
        Ok(())
    })?;
    assert_eq!(
        placed_packed.groups(),
        [
            MenuGroup::Rects.group(),
            MenuGroup::AxisRounded.group(),
            MenuGroup::Rects.group(),
            MenuGroup::AxisRounded.group(),
        ]
    );
    let placed_shapes: Vec<u32> = placed_packed
        .runs
        .iter()
        .flat_map(|run| run.1.iter().map(|instance| instance.shape[0]))
        .collect();
    assert!(placed_shapes.contains(&ShapeKind::AxisRoundedRect.code()));
    assert!(placed_shapes.contains(&ShapeKind::AxisBand.code()));
    Ok(())
}

#[test]
fn protruding_corner_box_promotes_clip_corner_while_icon_and_smaller_radius_rrect_keep_curved_clip()
-> Result<(), GpuDrawError> {
    let tile = rounded_rect([10.0, 10.0, 66.0, 66.0], 16.0)?;
    let protruding_icon = diamond_in([13.0, 13.0, 63.0, 63.0])?;
    let icon_packed = pack_scene(|leaf| {
        leaf.clipped(tile, |inside| {
            inside.fill_path(protruding_icon, FillRule::NonZero, solid());
        });
        Ok(())
    })?;
    assert_eq!(icon_packed.groups(), [MenuGroup::Paths.group()]);
    assert_eq!(icon_packed.runs[0].1[0].shape[0], ShapeKind::Path.code());

    let pill = rounded_rect([10.0, 10.0, 70.0, 30.0], 8.0)?;
    let one_corner_out = RoundedRect::sharp(PixelRect::from_edges(12.0, 12.0, 50.0, 26.0)?);
    let box_packed = pack_scene(|leaf| {
        leaf.clipped(pill, |inside| {
            inside.fill_rounded_rect(one_corner_out, solid());
        });
        Ok(())
    })?;
    assert_eq!(
        box_packed.groups(),
        [MenuGroup::Rects.group(), MenuGroup::AxisRounded.group()]
    );
    let promoted_clip_bounds = box_packed.runs[1]
        .1
        .iter()
        .find(|instance| instance.shape[0] == ShapeKind::AxisRoundedRect.code())
        .map(|instance| instance.shape[1]);
    assert_eq!(
        promoted_clip_bounds
            .and_then(|at| box_packed.word_at(at))
            .map(bytemuck::cast::<lavashell_draw_shaders::records::Words, [f32; 4]>),
        Some([10.0, 10.0, 70.0, 30.0])
    );

    let tighter_corners = rounded_rect([10.0, 10.0, 66.0, 66.0], 8.0)?;
    let rrect_packed = pack_scene(|leaf| {
        leaf.clipped(tile, |inside| {
            inside.fill_rounded_rect(tighter_corners, solid());
        });
        Ok(())
    })?;
    assert!(rrect_packed.groups().contains(&MenuGroup::Clipped.group()));
    assert!(
        rrect_packed
            .runs
            .iter()
            .filter(|(group, _)| *group == MenuGroup::Clipped.group())
            .flat_map(|(_, instances)| instances.iter())
            .all(|instance| instance.shape[0] == ShapeKind::RoundedRect.code())
    );
    Ok(())
}
