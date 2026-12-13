// SPDX-License-Identifier: GPL-3.0-only
use super::{
    BLACK, RED, card, drawn, drawn_commands, leaf, painted, panel, premultiplied, stripes, tree,
};
use crate::paint::tests::assert_near;
use crate::test_error::TestError;
use crate::test_surfaces::EFFECT_SURFACE;
use lavashell_core::prelude::*;
use lavashell_core::units::{NonNegative, NonNegativeDp};
use lavashell_draw::PassKind;

fn backdrop_passes(plan: &lavashell_draw::ExecutionPlan) -> Vec<&lavashell_draw::BackdropBlurPass> {
    plan.passes()
        .iter()
        .filter_map(|pass| match pass {
            PassKind::BackdropBlur(backdrop) => Some(backdrop),
            PassKind::Geometry(_) | PassKind::CompositeTarget(_) => None,
        })
        .collect()
}

#[test]
fn frosted_rounded_material_fuses_solid_fill_into_backdrop_blur_tint() -> Result<(), TestError> {
    let blur = Backdrop::blur(Dp::new(5.0))?;
    let tint = Color::rgba(0x0020_4080, 0x80);
    let material = Material::new(tint).backdrop(blur);
    let fused = drawn(move |d| {
        stripes(d);
        d.material(card(), &material);
    })?;
    let blurs = backdrop_passes(&fused.plan);
    assert_eq!(blurs.len(), 1);
    let expected_tint = crate::bridge::working_color(tint)?;
    assert_eq!(blurs[0].tint(), Some(expected_tint));
    assert!(matches!(
        fused.plan.passes().last(),
        Some(PassKind::BackdropBlur(_))
    ));

    let stripes_only = drawn(stripes)?;
    let blur_only = drawn(move |d| {
        stripes(d);
        d.backdrop(card(), blur);
    })?;
    let mask = drawn(move |d| {
        d.fill(card(), Color::WHITE);
    })?;
    let tint_pm = premultiplied(tint, 1.0)?;
    let interior_blurred = blur_only.pixel(40, 24);
    let expected = tint_pm + interior_blurred * (1.0 - tint_pm.alpha());
    assert_near(fused.pixel(40, 24), expected);
    assert_near(fused.pixel(2, 24), blur_only.pixel(2, 24));

    let mut fractional_edge_pixels = 0_u32;
    for y in 6..18 {
        for x in 8..20 {
            let coverage = mask.pixel(x, y).alpha();
            if coverage > 0.0 && coverage < 1.0 {
                fractional_edge_pixels += 1;
            }
            let background = stripes_only.pixel(x, y);
            let blurred_edge = blur_only.pixel(x, y);
            let expected_edge = tint_pm * coverage
                + blurred_edge * (1.0 - tint_pm.alpha())
                + background * (tint_pm.alpha() * (1.0 - coverage));
            assert_near(fused.pixel(x, y), expected_edge);
        }
    }
    assert!(fractional_edge_pixels > 0);

    let zero_blur = Backdrop::blur(Dp::ZERO)?;
    let unblurred_material = Material::new(RED).backdrop(zero_blur);
    let solid_only = drawn(move |d| {
        stripes(d);
        d.material(card(), &unblurred_material);
    })?;
    assert_near(solid_only.pixel(40, 24), premultiplied(RED, 1.0)?);
    Ok(())
}

#[test]
fn non_fusing_backdrop_and_fill_cases_preserve_separate_passes() -> Result<(), TestError> {
    let blur = Backdrop::blur(Dp::new(5.0))?;
    let tint = Color::rgba(0x0020_4080, 0x80);
    let tint_pm = premultiplied(tint, 1.0)?;
    let blur_only = drawn(move |d| {
        stripes(d);
        d.backdrop(card(), blur);
    })?;

    let different_shape = drawn(move |d| {
        stripes(d);
        d.backdrop(card(), blur);
        d.fill(panel(), tint);
    })?;
    assert_eq!(backdrop_passes(&different_shape.plan)[0].tint(), None);
    assert!(matches!(
        different_shape.plan.passes().last(),
        Some(PassKind::Geometry(_))
    ));
    assert_near(
        different_shape.pixel(40, 24),
        tint_pm + blur_only.pixel(40, 24) * (1.0 - tint_pm.alpha()),
    );

    let gradient = Gradient::linear(
        Point::new(8.dp(), 6.dp()),
        Point::new(88.dp(), 42.dp()),
        &[tint, BLACK],
    )?;
    let with_gradient = drawn(move |d| {
        stripes(d);
        d.backdrop(card(), blur);
        d.fill(card(), gradient.clone());
    })?;
    assert_eq!(backdrop_passes(&with_gradient.plan)[0].tint(), None);
    assert!(matches!(
        with_gradient.plan.passes().last(),
        Some(PassKind::Geometry(_))
    ));

    let glass = Backdrop::glass(
        Dp::new(5.0),
        Glass {
            refraction: NonNegativeDp::try_new(Dp::new(4.0))?,
            dispersion: NonNegativeDp::try_new(Dp::new(0.5))?,
            rim: NonNegative::try_new(0.15)?,
        },
    )?;
    let glass_material = Material::new(tint).backdrop(glass);
    let with_glass = drawn(move |d| {
        stripes(d);
        d.material(card(), &glass_material);
    })?;
    assert_eq!(backdrop_passes(&with_glass.plan).len(), 0);

    let fill_before = drawn(move |d| {
        stripes(d);
        d.fill(card(), tint);
        d.backdrop(card(), blur);
    })?;
    assert_eq!(backdrop_passes(&fill_before.plan)[0].tint(), None);

    let transformed = drawn(move |d| {
        stripes(d);
        d.backdrop(card(), blur);
        d.transformed(Affine::IDENTITY, |inside| inside.fill(card(), tint));
    })?;
    assert_eq!(backdrop_passes(&transformed.plan)[0].tint(), None);
    assert!(matches!(
        transformed.plan.passes().last(),
        Some(PassKind::Geometry(_))
    ));

    let clipped = drawn(move |d| {
        stripes(d);
        d.backdrop(card(), blur);
        d.save();
        d.clip(panel(), Corners::default());
        d.fill(card(), tint);
        d.restore();
    })?;
    assert_eq!(backdrop_passes(&clipped.plan)[0].tint(), None);
    assert!(matches!(
        clipped.plan.passes().last(),
        Some(PassKind::Geometry(_))
    ));

    let mut opacity_commands = drawn_commands(EFFECT_SURFACE.size(), stripes)?;
    opacity_commands.extend([
        DrawCommand::Backdrop {
            shape: card().into(),
            effect: blur,
        },
        DrawCommand::Opacity(0.5),
        DrawCommand::Fill {
            shape: card().into(),
            brush: tint.into(),
        },
        DrawCommand::Restore,
    ]);
    let with_opacity = painted(&tree([leaf(1, None, opacity_commands)?])?)?;
    assert_eq!(backdrop_passes(&with_opacity.plan)[0].tint(), None);
    assert!(matches!(
        with_opacity.plan.passes().last(),
        Some(PassKind::Geometry(_))
    ));
    Ok(())
}
