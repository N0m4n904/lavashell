// SPDX-License-Identifier: GPL-3.0-only
mod animation;
mod cutout_rim;
mod overhang;
mod precision;

use crate::WorkingSpace;
use crate::error::GpuDrawError;
use crate::packing::geometry::{covered_hole, rect_area};
use crate::packing::test_support::{
    assert_pairwise_disjoint, pack_specialized, pack_specialized_in_space,
    pack_specialized_with_atlas_side, quad_rect,
};
use lavashell_draw::{
    AffineTransform, AtlasFormat, BlendMode, Clip, ClipShape, ClipSide, CornerRadii,
    NonNegativeScalar, PixelRect, PositiveScalar, RoundedRect, RoundedRectShape, RoundedShadow,
    ShadowInterior, WorkingColor,
};
use lavashell_draw_shaders::MenuGroup;
use lavashell_draw_shaders::shader_codes::{MaskSampling, ShaderCode, ShapeKind};

fn shadow_quad(shadow: RoundedShadow, bounds: PixelRect) -> Result<PixelRect, GpuDrawError> {
    let grown = shadow
        .caster
        .rect
        .grown(NonNegativeScalar::new(shadow.reach(BlendMode::SrcOver))?)?
        .covered_pixels();
    Ok(grown.intersect(bounds).unwrap_or(grown))
}

#[test]
fn sharp_cut_shadow_routes_outer_strips_to_pure_shadows_and_rim_strips_to_shadows()
-> Result<(), GpuDrawError> {
    let caster_rect = PixelRect::from_edges(100.0, 100.0, 300.0, 220.0)?;
    let caster = RoundedRect::new(caster_rect, CornerRadii::uniform(16.0)?);
    let shadow = RoundedShadow {
        caster,
        sigma: PositiveScalar::new(2.0)?,
        color: WorkingColor::from_srgb_u8(0, 0, 0, 140),
        interior: ShadowInterior::Cut,
    };
    let packed = pack_specialized_with_atlas_side(512, 64, WorkingSpace::LinearRec2020, |leaf| {
        leaf.rounded_shadow(shadow);
        Ok(())
    })?;
    assert_eq!(
        packed.groups(),
        [MenuGroup::PureShadows.group(), MenuGroup::Shadows.group()]
    );
    let caster_box = caster_rect.covered_pixels();
    let hole = covered_hole(&RoundedRectShape::new(caster, AffineTransform::IDENTITY)?);
    let mut all_rects = Vec::new();
    for instance in &packed.runs[0].1 {
        assert_eq!(instance.shape[0], ShapeKind::Shadow.code());
        assert_eq!(instance.shape[3], ShadowInterior::Drawn.code());
        let rect = quad_rect(instance.quad)?;
        assert!(!rect.overlaps(caster_box));
        all_rects.push(rect);
    }
    for instance in &packed.runs[1].1 {
        assert_eq!(instance.shape[0], ShapeKind::Shadow.code());
        assert_eq!(instance.shape[3], ShadowInterior::Cut.code());
        let rect = quad_rect(instance.quad)?;
        assert_eq!(rect.intersect(caster_box), Some(rect));
        assert!(hole.is_some_and(|hole| !rect.overlaps(hole)));
        all_rects.push(rect);
    }
    assert_pairwise_disjoint(&all_rects);
    let full_quad = shadow_quad(shadow, PixelRect::from_edges(0.0, 0.0, 512.0, 512.0)?)?;
    let total_area: f64 = all_rects.iter().copied().map(rect_area).sum();
    let expected_area = rect_area(full_quad) - hole.map_or(0.0, rect_area);
    assert_eq!(total_area, expected_area);
    Ok(())
}

#[test]
fn clipped_sharp_cut_shadow_strips_enclosing_clips_on_inner_outer_strips_without_losing_coverage()
-> Result<(), GpuDrawError> {
    let clip_rect = PixelRect::from_edges(40.0, 40.0, 460.0, 460.0)?;
    let clip = RoundedRect::new(clip_rect, CornerRadii::uniform(48.0)?);
    let caster_rect = PixelRect::from_edges(60.0, 60.0, 260.0, 260.0)?;
    let caster = RoundedRect::new(caster_rect, CornerRadii::uniform(16.0)?);
    let shadow = RoundedShadow {
        caster,
        sigma: PositiveScalar::new(2.0)?,
        color: WorkingColor::from_srgb_u8(0, 0, 0, 140),
        interior: ShadowInterior::Cut,
    };
    let packed = pack_specialized_with_atlas_side(512, 64, WorkingSpace::LinearRec2020, |leaf| {
        leaf.clipped(clip, |inside| inside.rounded_shadow(shadow));
        Ok(())
    })?;
    let groups = packed.groups();
    assert!(groups.contains(&MenuGroup::PureShadows.group()));
    assert!(groups.contains(&MenuGroup::Full.group()));
    let hole = covered_hole(&RoundedRectShape::new(caster, AffineTransform::IDENTITY)?);
    let mut all_rects = Vec::new();
    for (_group, instances) in &packed.runs {
        for instance in instances {
            all_rects.push(quad_rect(instance.quad)?);
        }
    }
    assert_pairwise_disjoint(&all_rects);
    let visible_quad = shadow_quad(shadow, clip_rect)?;
    let total_area: f64 = all_rects.iter().copied().map(rect_area).sum();
    let expected_area = rect_area(visible_quad) - hole.map_or(0.0, rect_area);
    assert_eq!(total_area, expected_area);
    Ok(())
}

#[test]
fn sharp_cut_shadow_whose_caster_lies_outside_the_clip_emits_only_pure_shadows()
-> Result<(), GpuDrawError> {
    let caster_rect = PixelRect::from_edges(100.0, 100.0, 200.0, 200.0)?;
    let caster = RoundedRect::new(caster_rect, CornerRadii::uniform(16.0)?);
    let clip_rect = PixelRect::from_edges(201.0, 100.0, 205.0, 200.0)?;
    let clip = RoundedRect::sharp(clip_rect);
    let shadow = RoundedShadow {
        caster,
        sigma: PositiveScalar::new(2.0)?,
        color: WorkingColor::from_srgb_u8(0, 0, 0, 140),
        interior: ShadowInterior::Cut,
    };
    let packed = pack_specialized_with_atlas_side(512, 64, WorkingSpace::LinearRec2020, |leaf| {
        leaf.clipped(clip, |inside| inside.rounded_shadow(shadow));
        Ok(())
    })?;
    assert_eq!(packed.groups(), [MenuGroup::PureShadows.group()]);
    assert_eq!(packed.runs[0].1.len(), 1);
    let instance = packed.runs[0].1[0];
    assert_eq!(instance.shape[0], ShapeKind::Shadow.code());
    assert_eq!(instance.shape[3], ShadowInterior::Drawn.code());
    assert_eq!(quad_rect(instance.quad)?, clip_rect);
    Ok(())
}

#[test]
fn clipped_cached_cut_shadow_strips_enclosing_clips_without_losing_coverage()
-> Result<(), GpuDrawError> {
    let clip_rect = PixelRect::from_edges(40.0, 40.0, 460.0, 460.0)?;
    let clip = RoundedRect::new(clip_rect, CornerRadii::uniform(48.0)?);
    let caster_rect = PixelRect::from_edges(100.0, 100.0, 300.0, 260.0)?;
    let caster = RoundedRect::new(caster_rect, CornerRadii::uniform(16.0)?);
    let shadow = RoundedShadow {
        caster,
        sigma: PositiveScalar::new(24.0)?,
        color: WorkingColor::from_srgb_u8(0, 0, 0, 140),
        interior: ShadowInterior::Cut,
    };
    let packed = pack_specialized(512, |leaf| {
        leaf.clipped(clip, |inside| inside.rounded_shadow(shadow));
        Ok(())
    })?;
    let groups = packed.groups();
    assert!(groups.contains(&MenuGroup::Rects.group()));
    assert!(groups.contains(&MenuGroup::Clipped.group()));
    assert!(groups.contains(&MenuGroup::AxisRounded.group()));
    assert_eq!(packed.mask_upload_formats, []);
    assert_eq!(packed.shadow_mask_render_formats, [AtlasFormat::R16F]);
    let caster_box = caster_rect.covered_pixels();
    let hole = covered_hole(&RoundedRectShape::new(caster, AffineTransform::IDENTITY)?);
    let mut all_rects = Vec::new();
    let mut outer_rects = Vec::new();
    let mut rim_rects = Vec::new();
    for run in &packed.runs {
        for instance in &run.1 {
            let rect = quad_rect(instance.quad)?;
            all_rects.push(rect);
            if instance.shape[0] == ShapeKind::AxisCutout.code() {
                rim_rects.push(rect);
            } else {
                outer_rects.push(rect);
            }
        }
    }
    assert_pairwise_disjoint(&all_rects);
    let visible_quad = shadow_quad(shadow, clip_rect)?;
    let outer_area: f64 = outer_rects.iter().copied().map(rect_area).sum();
    assert_eq!(outer_area, rect_area(visible_quad) - rect_area(caster_box));
    let rim_area: f64 = rim_rects.iter().copied().map(rect_area).sum();
    assert_eq!(
        rim_area,
        cutout_rim::expected_corner_rim_area(caster_rect, 16.0, hole)?
    );
    cutout_rim::assert_cutout_covers_every_non_enclosed_pixel(caster, &rim_rects, &[])?;
    Ok(())
}

#[test]
fn identical_soft_shadows_at_different_positions_share_one_gpu_shadow_mask_render()
-> Result<(), GpuDrawError> {
    let first = RoundedShadow {
        caster: RoundedRect::new(
            PixelRect::from_edges(60.25, 60.5, 160.25, 140.5)?,
            CornerRadii::uniform(12.0)?,
        ),
        sigma: PositiveScalar::new(24.0)?,
        color: WorkingColor::from_srgb_u8(0, 0, 0, 140),
        interior: ShadowInterior::Drawn,
    };
    let shifted_integer = RoundedShadow {
        caster: RoundedRect::new(
            PixelRect::from_edges(240.25, 210.5, 340.25, 290.5)?,
            CornerRadii::uniform(12.0)?,
        ),
        ..first
    };
    let r16f = pack_specialized(512, |leaf| {
        leaf.rounded_shadow(first);
        leaf.rounded_shadow(shifted_integer);
        Ok(())
    })?;
    assert_eq!(r16f.groups(), [MenuGroup::Rects.group()]);
    assert_eq!(r16f.mask_upload_formats, []);
    assert_eq!(r16f.shadow_mask_render_formats, [AtlasFormat::R16F]);

    let shifted_subpixel = RoundedShadow {
        caster: RoundedRect::new(
            PixelRect::from_edges(240.75, 210.125, 340.75, 290.125)?,
            CornerRadii::uniform(12.0)?,
        ),
        ..first
    };
    let r8 = pack_specialized_in_space(512, WorkingSpace::LinearSrgb, |leaf| {
        leaf.rounded_shadow(first);
        leaf.rounded_shadow(shifted_subpixel);
        Ok(())
    })?;
    assert_eq!(r8.groups(), [MenuGroup::Rects.group()]);
    assert_eq!(r8.mask_upload_formats, []);
    assert_eq!(r8.shadow_mask_render_formats, [AtlasFormat::R8]);

    let sharp_cached = RoundedShadow {
        sigma: PositiveScalar::new(2.0)?,
        ..first
    };
    let small_sigma = pack_specialized(512, |leaf| {
        leaf.rounded_shadow(sharp_cached);
        Ok(())
    })?;
    assert_eq!(small_sigma.groups(), [MenuGroup::Rects.group()]);
    assert_eq!(small_sigma.shadow_mask_render_formats, [AtlasFormat::R16F]);
    Ok(())
}

#[test]
fn curved_clipped_cached_cut_shadow_falls_back_to_cutout_on_the_rim() -> Result<(), GpuDrawError> {
    let clip = RoundedRect::new(
        PixelRect::from_edges(120.0, 120.0, 320.0, 240.0)?,
        CornerRadii::uniform(32.0)?,
    );
    let caster = RoundedRect::new(
        PixelRect::from_edges(120.0, 120.0, 320.0, 240.0)?,
        CornerRadii::uniform(16.0)?,
    );
    let shadow = RoundedShadow {
        caster,
        sigma: PositiveScalar::new(24.0)?,
        color: WorkingColor::from_srgb_u8(0, 0, 0, 140),
        interior: ShadowInterior::Cut,
    };
    let packed = pack_specialized(512, |leaf| {
        leaf.clipped(clip, |clipped| clipped.rounded_shadow(shadow));
        Ok(())
    })?;
    assert_eq!(packed.groups(), [MenuGroup::Clipped.group()]);
    assert_eq!(packed.mask_upload_formats, []);
    assert_eq!(packed.shadow_mask_render_formats, [AtlasFormat::R16F]);
    assert!(packed.runs[0].1.iter().all(|instance| {
        instance.shape[0] == ShapeKind::Cutout.code()
            && instance.shape[3] == MaskSampling::Bilinear.code()
    }));
    Ok(())
}

#[test]
fn outside_clipped_uncached_drop_shadow_routes_outer_to_pure_shadows_and_rim_to_shadows()
-> Result<(), GpuDrawError> {
    let card_rect = PixelRect::from_edges(100.0, 100.0, 300.0, 220.0)?;
    let card = RoundedRect::new(card_rect, CornerRadii::uniform(16.0)?);
    let caster_rect = PixelRect::from_edges(100.0, 104.0, 300.0, 224.0)?;
    let shadow = RoundedShadow {
        caster: RoundedRect::new(caster_rect, CornerRadii::uniform(16.0)?),
        sigma: PositiveScalar::new(2.0)?,
        color: WorkingColor::from_srgb_u8(0, 0, 0, 140),
        interior: ShadowInterior::Drawn,
    };
    let outside = Clip {
        shape: ClipShape::RoundedRect(card),
        side: ClipSide::Outside,
    };
    let packed = pack_specialized_with_atlas_side(512, 64, WorkingSpace::LinearRec2020, |leaf| {
        leaf.clipped(outside, |clipped| clipped.rounded_shadow(shadow));
        Ok(())
    })?;
    assert_eq!(
        packed.groups(),
        [MenuGroup::PureShadows.group(), MenuGroup::Shadows.group()]
    );
    for instance in &packed.runs[0].1 {
        assert_eq!(instance.clips, [0; 4]);
        assert_eq!(instance.shape[0], ShapeKind::Shadow.code());
        assert_eq!(instance.shape[3], ShadowInterior::Drawn.code());
    }
    for instance in &packed.runs[1].1 {
        assert_eq!(instance.clips, [0; 4]);
        assert_eq!(instance.shape[0], ShapeKind::Shadow.code());
        assert_eq!(instance.shape[3], ShadowInterior::Cut.code());
    }
    Ok(())
}

#[test]
fn outside_clipped_drop_shadow_preserves_sharp_clip_bounds_with_empty_outline_header()
-> Result<(), GpuDrawError> {
    let card = RoundedRect::new(
        PixelRect::from_edges(120.0, 120.0, 320.0, 240.0)?,
        CornerRadii::uniform(16.0)?,
    );
    let shadow = RoundedShadow {
        caster: RoundedRect::new(
            PixelRect::from_edges(120.0, 128.0, 320.0, 248.0)?,
            CornerRadii::uniform(16.0)?,
        ),
        sigma: PositiveScalar::new(24.0)?,
        color: WorkingColor::from_srgb_u8(0, 0, 0, 140),
        interior: ShadowInterior::Drawn,
    };
    let sharp = RoundedRect::sharp(PixelRect::from_edges(90.5, 90.25, 350.5, 290.75)?);
    let outside = Clip {
        shape: ClipShape::RoundedRect(card),
        side: ClipSide::Outside,
    };
    let packed = pack_specialized(512, |leaf| {
        leaf.clipped(sharp, |inside| {
            inside.clipped(outside, |clipped| clipped.rounded_shadow(shadow));
        });
        Ok(())
    })?;
    assert_eq!(
        packed.groups(),
        [
            MenuGroup::PartialRects.group(),
            MenuGroup::AxisRounded.group()
        ]
    );
    assert_ne!(packed.runs[0].1.len(), 0);
    assert_ne!(packed.runs[1].1.len(), 0);
    for instance in packed.runs.iter().flat_map(|run| &run.1) {
        assert_eq!(instance.clips[1], 0);
        assert_eq!(instance.clips[2], 1);
        assert_eq!(packed.word_at(instance.clips[3]), Some([0, 0, 0, 0]));
        assert_eq!(instance.clip_bounds, [90.5, 90.25, 350.5, 290.75]);
    }
    Ok(())
}

#[test]
fn outside_clipped_drop_shadow_handles_enclosing_unenclosed_and_rotated_clips()
-> Result<(), GpuDrawError> {
    let card = RoundedRect::new(
        PixelRect::from_edges(140.0, 140.0, 280.0, 240.0)?,
        CornerRadii::uniform(16.0)?,
    );
    let shadow = RoundedShadow {
        caster: RoundedRect::new(
            PixelRect::from_edges(140.0, 146.0, 280.0, 246.0)?,
            CornerRadii::uniform(16.0)?,
        ),
        sigma: PositiveScalar::new(24.0)?,
        color: WorkingColor::from_srgb_u8(0, 0, 0, 140),
        interior: ShadowInterior::Drawn,
    };
    let outside = Clip {
        shape: ClipShape::RoundedRect(card),
        side: ClipSide::Outside,
    };
    let enclosing_clip = RoundedRect::new(
        PixelRect::from_edges(10.0, 10.0, 500.0, 500.0)?,
        CornerRadii::uniform(20.0)?,
    );
    let enclosed = pack_specialized(512, |leaf| {
        leaf.clipped(enclosing_clip, |inside| {
            inside.clipped(outside.clone(), |clipped| clipped.rounded_shadow(shadow));
        });
        Ok(())
    })?;
    assert_eq!(
        enclosed.groups(),
        [MenuGroup::Rects.group(), MenuGroup::AxisRounded.group()]
    );

    let unenclosed_clip = RoundedRect::new(
        PixelRect::from_edges(110.0, 110.0, 310.0, 280.0)?,
        CornerRadii::uniform(40.0)?,
    );
    let fallback = pack_specialized(512, |leaf| {
        leaf.clipped(unenclosed_clip, |inside| {
            inside.clipped(outside.clone(), |clipped| clipped.rounded_shadow(shadow));
        });
        Ok(())
    })?;
    assert_eq!(fallback.groups(), [MenuGroup::Clipped.group()]);
    assert!(fallback.runs[0].1.iter().all(|instance| {
        instance.shape[0] == ShapeKind::Glyph.code() && instance.clips[2] == 1
    }));

    let rotated_cutout = pack_specialized(512, |leaf| {
        let turn = AffineTransform::translation(210.0, 190.0)?
            .concat(AffineTransform::rotation(0.25)?)?
            .concat(AffineTransform::translation(-210.0, -190.0)?)?;
        let unrotate = turn.inverse()?;
        leaf.transformed(turn, |turned| {
            turned.clipped(outside, |clipped| {
                clipped.transformed(unrotate, |upright| upright.rounded_shadow(shadow));
            });
        });
        Ok(())
    })?;
    assert_eq!(
        rotated_cutout.groups(),
        [MenuGroup::Rects.group(), MenuGroup::Curves.group()]
    );
    assert!(rotated_cutout.runs[1].1.iter().all(|instance| {
        instance.shape[0] == ShapeKind::Cutout.code()
            && instance.shape[3] == MaskSampling::Bilinear.code()
            && instance.clips == [0; 4]
    }));
    Ok(())
}
