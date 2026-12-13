// SPDX-License-Identifier: GPL-3.0-only
use crate::error::GpuDrawError;
use crate::packing::test_support::{pack_specialized, quad_rect};
use lavashell_draw::{
    AffineTransform, AtlasFormat, CornerRadii, PixelRect, PositiveScalar, RetainedLeaf,
    RoundedRect, RoundedShadow, ShadowInterior, WorkingColor,
};
use lavashell_draw_shaders::MenuGroup;

#[test]
fn frame_shadow_clips_offscreen_overhang_while_resident_leaf_preserves_local_quads()
-> Result<(), GpuDrawError> {
    let local = RoundedShadow {
        caster: RoundedRect::new(
            PixelRect::from_edges(0.0, 0.0, 240.0, 100.0)?,
            CornerRadii::uniform(16.0)?,
        ),
        sigma: PositiveScalar::new(24.0)?,
        color: WorkingColor::from_srgb_u8(0, 0, 0, 140),
        interior: ShadowInterior::Cut,
    };
    let shift = AffineTransform::translation(120.0, 460.0)?;
    let viewport = PixelRect::from_edges(0.0, 0.0, 512.0, 512.0)?;
    let frame = pack_specialized(512, |draft| {
        draft.transformed(shift, |moved| moved.rounded_shadow(local));
        Ok(())
    })?;
    assert_eq!(frame.mask_upload_formats, []);
    assert_eq!(frame.shadow_mask_render_formats, [AtlasFormat::R16F]);
    assert!(frame.groups().contains(&MenuGroup::Rects.group()));
    for instance in frame.runs.iter().flat_map(|run| &run.1) {
        let rect = quad_rect(instance.quad)?;
        assert_eq!(rect.intersect(viewport), Some(rect));
    }
    let retained = RetainedLeaf::record(|leaf| leaf.rounded_shadow(local))?;
    let leaf = pack_specialized(512, |draft| {
        draft.transformed(shift, |moved| moved.place_retained(&retained));
        Ok(())
    })?;
    assert_eq!(leaf.mask_upload_formats, []);
    assert_eq!(leaf.shadow_mask_render_formats, [AtlasFormat::R16F]);
    assert!(leaf.groups().contains(&MenuGroup::Rects.group()));
    let max_local_y = (leaf.runs.iter().flat_map(|run| &run.1))
        .map(|instance| instance.quad[3])
        .fold(f32::NEG_INFINITY, f32::max);
    assert!(max_local_y > 140.0);
    Ok(())
}
