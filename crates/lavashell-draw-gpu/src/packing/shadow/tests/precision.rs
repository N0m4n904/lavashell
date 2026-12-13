// SPDX-License-Identifier: GPL-3.0-only
use crate::WorkingSpace;
use crate::error::GpuDrawError;
use crate::packing::test_support::{NoExternalImages, SurfacePacker, pack_specialized_in_space};
use lavashell_draw::{
    AtlasFormat, CornerRadii, FramePlanner, FrameSession, OutputColorSpace, PixelExtent, PixelRect,
    PositiveScalar, RoundedRect, RoundedShadow, ShadowInterior, WorkingColor,
};
use lavashell_draw_shaders::{MenuGroup, Partition};

#[test]
fn linear_srgb_packs_cached_shadows_as_r8_and_separates_keys_from_linear_rec2020()
-> Result<(), GpuDrawError> {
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
    let packed = pack_specialized_in_space(512, WorkingSpace::LinearSrgb, |leaf| {
        leaf.rounded_shadow(shadow);
        Ok(())
    })?;
    assert_eq!(
        packed.groups(),
        [MenuGroup::Rects.group(), MenuGroup::AxisRounded.group()]
    );
    assert_eq!(packed.mask_upload_formats, []);
    assert_eq!(packed.shadow_mask_render_formats, [AtlasFormat::R8]);

    let mut session = FrameSession::default();
    let mut draft = session.begin(PixelExtent::new(512, 512)?);
    draft.draw(|leaf| leaf.rounded_shadow(shadow));
    let plan = FramePlanner::default().plan(draft.finish_borrowed())?;
    let mut surface = SurfacePacker::with_partition(512, Partition::specialized())?;
    let headroom = OutputColorSpace::SrgbRgba8EncodedOnWrite.headroom();
    surface.pack_plan_in_space(
        &plan,
        &NoExternalImages,
        headroom,
        WorkingSpace::LinearSrgb,
        true,
    )?;
    assert_eq!(surface.frame.mask_uploads.len(), 0);
    assert_eq!(surface.frame.shadow_mask_renders.len(), 1);
    assert_eq!(
        surface.frame.shadow_mask_renders[0].slot.format,
        AtlasFormat::R8
    );

    surface.pack_plan_in_space(
        &plan,
        &NoExternalImages,
        headroom,
        WorkingSpace::LinearSrgb,
        true,
    )?;
    assert_eq!(surface.frame.shadow_mask_renders.len(), 0);

    surface.pack_plan_in_space(
        &plan,
        &NoExternalImages,
        headroom,
        WorkingSpace::LinearRec2020,
        true,
    )?;
    assert_eq!(surface.frame.mask_uploads.len(), 0);
    assert_eq!(surface.frame.shadow_mask_renders.len(), 1);
    assert_eq!(
        surface.frame.shadow_mask_renders[0].slot.format,
        AtlasFormat::R16F
    );

    let bright_glow = RoundedShadow {
        color: WorkingColor::from_srgb_u8(255, 255, 255, 200),
        ..shadow
    };
    let glow_packed = pack_specialized_in_space(512, WorkingSpace::LinearSrgb, |leaf| {
        leaf.rounded_shadow(bright_glow);
        Ok(())
    })?;
    assert_eq!(glow_packed.mask_upload_formats, []);
    assert_eq!(glow_packed.shadow_mask_render_formats, [AtlasFormat::R16F]);
    Ok(())
}
