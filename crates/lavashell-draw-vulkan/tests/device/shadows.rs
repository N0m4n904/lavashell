// SPDX-License-Identifier: GPL-3.0-only
use super::direct_srgb::{DIRECT_SRGB_OUTPUT, assert_parity, draw_sampled_pass_counts};
use super::{
    PARITY_SPACE, VulkanTestFailure, draw_planned, parity_of_drawn, parity_with_reference, rect,
    rounded, with_test_device,
};
use lavashell_draw::{
    AffineTransform, CornerRadii, CornerRadius, DrawError, ExecutionPlan, FramePlanner,
    FrameSceneRef, FrameSession, LeafDraft, MaskPrecision, OutputColorSpace, PassKind, PixelExtent,
    PositiveScalar, PrimitiveShape, RoundedRect, RoundedShadow, ShadowInterior, ShadowMaskPlan,
    ShadowParameters, WorkingColor,
};

const SIGMAS: [f64; 10] = [0.2, 0.5, 1.0, 1.09, 1.1, 2.0, 4.0, 8.0, 24.0, 48.0];
const SIGMAS_FINER_THAN_F32_RESOLVES: [f64; 2] = [1e-40, 1e-20];

#[derive(Clone, Copy)]
struct Backdrop {
    name: &'static str,
    clear: [u8; 3],
    shadow: [u8; 3],
}

const BACKDROPS: [Backdrop; 2] = [
    Backdrop {
        name: "bright shadow over a dark background",
        clear: [6, 7, 9],
        shadow: [255, 250, 240],
    },
    Backdrop {
        name: "black shadow over a bright background",
        clear: [250, 251, 253],
        shadow: [0, 0, 0],
    },
];

fn elliptical_corners(
    [top_left, top_right, bottom_right, bottom_left]: [(f64, f64); 4],
) -> Result<CornerRadii, DrawError> {
    let corner = |(x, y): (f64, f64)| CornerRadius::elliptical(x, y);
    Ok(CornerRadii::new(
        corner(top_left)?,
        corner(top_right)?,
        corner(bottom_right)?,
        corner(bottom_left)?,
    ))
}

fn casters() -> Result<[RoundedRect; 6], DrawError> {
    let sharp = rounded([10.3, 9.6, 50.0, 40.2], 0.0)?;
    let rounded_card = rounded([62.0, 8.5, 110.4, 44.0], 9.0)?;
    let pill = rounded([122.0, 14.0, 168.0, 34.0], 10.0)?;
    let circle = rounded([14.0, 64.0, 50.0, 100.0], 18.0)?;
    let overlapping_corner_bands = RoundedRect::new(
        rect(66.25, 58.5, 160.0, 118.0)?,
        elliptical_corners([(12.0, 40.0), (6.0, 10.0), (14.0, 42.0), (9.0, 15.0)])?,
    );
    let radii_beyond_its_sides = RoundedRect::new(
        rect(20.0, 106.0, 58.0, 124.0)?,
        elliptical_corners([(30.0, 12.0), (10.0, 20.0), (26.0, 8.0), (14.0, 16.0)])?,
    );
    Ok([
        sharp,
        rounded_card,
        pill,
        circle,
        overlapping_corner_bands,
        radii_beyond_its_sides,
    ])
}

fn draw_shadows(
    leaf: &mut LeafDraft,
    casters: &[RoundedRect],
    sigma: PositiveScalar,
    color: WorkingColor,
) {
    let interiors = ShadowInterior::ALL.into_iter().cycle();
    for (caster, interior) in casters.iter().zip(interiors) {
        leaf.rounded_shadow(RoundedShadow {
            caster: *caster,
            sigma,
            color,
            interior,
        });
    }
}

fn shadow_scene(
    session: &mut FrameSession,
    backdrop: Backdrop,
    build: impl FnOnce(&mut LeafDraft, WorkingColor),
) -> Result<FrameSceneRef<'_>, DrawError> {
    let [r, g, b] = backdrop.clear;
    let [shadow_r, shadow_g, shadow_b] = backdrop.shadow;
    let mut draft = session.begin(PixelExtent::new(176, 128)?);
    draft.clear(WorkingColor::from_srgb_u8(r, g, b, 255));
    draft.draw(|leaf| {
        build(
            leaf,
            WorkingColor::from_srgb_u8(shadow_r, shadow_g, shadow_b, 255),
        );
    });
    Ok(draft.finish_borrowed())
}

fn assert_shadows_match_reference(
    casters: &[RoundedRect],
    sigma: f64,
    scene_name: &str,
) -> Result<(), VulkanTestFailure> {
    let sigma_value = PositiveScalar::new(sigma)?;
    for backdrop in BACKDROPS {
        let mut session = FrameSession::default();
        let scene = shadow_scene(&mut session, backdrop, |leaf, color| {
            draw_shadows(leaf, casters, sigma_value, color);
        })?;
        parity_with_reference(scene)?
            .assert_within_bounds(&format!("{scene_name}, sigma {sigma}, {}", backdrop.name));
    }
    Ok(())
}

fn first_shadow_parameters(plan: &ExecutionPlan) -> Option<&ShadowParameters> {
    plan.passes().iter().find_map(|pass| {
        let PassKind::Geometry(geometry) = pass else {
            return None;
        };
        plan.batches_of(geometry).iter().find_map(|batch| {
            plan.ops_of(batch).iter().find_map(|op| match op.shape() {
                PrimitiveShape::Shadow { params, .. } => Some(params),
                _ => None,
            })
        })
    })
}

#[test]
fn vulkan_matches_reference_on_shadows_of_every_corner_shape_at_every_sigma()
-> Result<(), VulkanTestFailure> {
    let casters = casters()?;
    for sigma in SIGMAS {
        assert_shadows_match_reference(&casters, sigma, "untransformed")?;
    }
    Ok(())
}

#[test]
fn vulkan_matches_reference_on_shadows_whose_sigma_is_finer_than_f32_resolves()
-> Result<(), VulkanTestFailure> {
    let casters = casters()?;
    for sigma in SIGMAS_FINER_THAN_F32_RESOLVES {
        assert_shadows_match_reference(&casters, sigma, "sharp caster")?;
    }
    Ok(())
}

#[test]
fn vulkan_matches_reference_on_shadows_under_scale_rotation_and_skew()
-> Result<(), VulkanTestFailure> {
    let casters = casters()?;
    let transforms = [
        ("shrunk", AffineTransform::scale(0.45, 0.45)?),
        (
            "magnified",
            AffineTransform::translation(-40.0, -10.0)?
                .concat(AffineTransform::scale(2.5, 2.5)?)?,
        ),
        (
            "rotated",
            AffineTransform::translation(70.0, -30.0)?.concat(AffineTransform::rotation(0.6)?)?,
        ),
        (
            "skewed",
            AffineTransform::new([0.8, 0.15, -0.3, 0.8, 30.0, 4.0])?,
        ),
    ];
    for sigma in [SIGMAS_FINER_THAN_F32_RESOLVES[0], 1.0, 6.0] {
        let sigma_value = PositiveScalar::new(sigma)?;
        for (transform_name, transform) in transforms {
            for backdrop in BACKDROPS {
                let mut session = FrameSession::default();
                let scene = shadow_scene(&mut session, backdrop, |leaf, color| {
                    leaf.transformed(transform, |transformed| {
                        draw_shadows(transformed, &casters, sigma_value, color);
                    });
                })?;
                parity_with_reference(scene)?.assert_within_bounds(&format!(
                    "{transform_name}, sigma {sigma}, {}",
                    backdrop.name
                ));
            }
        }
    }
    Ok(())
}

#[test]
fn gpu_rendered_shadow_masks_match_reference_across_formats_steps_shapes_and_interiors()
-> Result<(), VulkanTestFailure> {
    let sharp = rounded([16.0, 14.0, 72.0, 56.0], 0.0)?;
    let elliptical = RoundedRect::new(
        rect(96.25, 18.5, 158.25, 62.5)?,
        elliptical_corners([(14.0, 8.0), (8.0, 14.0), (16.0, 10.0), (6.0, 12.0)])?,
    );
    let rounded_card = rounded([32.0, 74.0, 144.0, 114.0], 14.0)?;
    let cases = [
        (sharp, 2.0, ShadowInterior::Drawn, false, false),
        (elliptical, 6.0, ShadowInterior::Cut, false, false),
        (sharp, 24.0, ShadowInterior::Cut, true, false),
        (rounded_card, 48.0, ShadowInterior::Drawn, true, true),
    ];
    for (caster, sigma, interior, expect_r8_coarsened, expect_r16f_coarsened) in cases {
        let dark = RoundedShadow {
            caster,
            sigma: PositiveScalar::new(sigma)?,
            color: WorkingColor::from_srgb_u8(0, 0, 0, 170),
            interior,
        };
        let mut session = FrameSession::default();
        let dark_scene = shadow_scene(&mut session, BACKDROPS[1], |leaf, _color| {
            leaf.rounded_shadow(dark);
        })?;
        let dark_plan = FramePlanner::default().plan(dark_scene)?;
        let params = first_shadow_parameters(&dark_plan).ok_or(DrawError::GeometryOverflow)?;
        let r8_plan = ShadowMaskPlan::of(params, 4096, MaskPrecision::Unorm8)
            .ok_or(DrawError::GeometryOverflow)?;
        let r16f_plan = ShadowMaskPlan::of(params, 4096, MaskPrecision::Float16)
            .ok_or(DrawError::GeometryOverflow)?;
        if expect_r8_coarsened {
            assert!(r8_plan.step()[0] > 1 && r8_plan.step()[1] > 1);
        } else {
            assert_eq!(r8_plan.step(), [1, 1]);
        }
        if expect_r16f_coarsened {
            assert!(r16f_plan.step()[0] > 1 && r16f_plan.step()[1] > 1);
        } else {
            assert_eq!(r16f_plan.step(), [1, 1]);
        }

        let (srgb_passes, srgb_pixels) =
            draw_sampled_pass_counts(DIRECT_SRGB_OUTPUT, &dark_plan, 2)?;
        assert_eq!(srgb_passes, [2, 1]);
        assert_parity(
            &srgb_pixels,
            dark_scene,
            OutputColorSpace::SrgbRgba8EncodedOnWrite,
            1,
            &format!("R8 GPU shadow mask sigma={sigma} interior={interior:?}"),
        )?;

        let (r16f_plan_drawn, r16f_drawn) =
            with_test_device(|test_device| draw_planned(test_device, dark_scene, PARITY_SPACE))?;
        assert_eq!(r16f_drawn.completed.metrics.pass_count, 3);
        parity_of_drawn(dark_scene, &r16f_plan_drawn, &r16f_drawn)?.assert_within_bounds(&format!(
            "R16F GPU shadow mask sigma={sigma} interior={interior:?}"
        ));
    }
    Ok(())
}

#[test]
fn gpu_rendered_shadow_mask_stays_resident_on_second_frame_with_parity()
-> Result<(), VulkanTestFailure> {
    let rounded_card = rounded([32.0, 74.0, 144.0, 114.0], 14.0)?;
    let sigma_24 = PositiveScalar::new(24.0)?;
    let mut session = FrameSession::default();
    let multi_frame_scene = shadow_scene(&mut session, BACKDROPS[1], |leaf, _color| {
        leaf.rounded_shadow(RoundedShadow {
            caster: rounded_card,
            sigma: sigma_24,
            color: WorkingColor::from_srgb_u8(0, 0, 0, 170),
            interior: ShadowInterior::Cut,
        });
    })?;
    let plan = FramePlanner::default().plan(multi_frame_scene)?;
    let (passes, warm_pixels) = draw_sampled_pass_counts(DIRECT_SRGB_OUTPUT, &plan, 2)?;
    assert_eq!(passes, [2, 1]);
    assert_parity(
        &warm_pixels,
        multi_frame_scene,
        OutputColorSpace::SrgbRgba8EncodedOnWrite,
        1,
        "warm resident R8 GPU shadow mask",
    )?;
    Ok(())
}
