// SPDX-License-Identifier: GPL-3.0-only
use super::{RoundedShadow, SHADOW_REACH_SIGMAS, ShadowInterior};
use crate::DrawError;
use crate::blend::BlendMode;
use crate::color::{LinearRec2020, WorkingColor, linear_to_srgb};
use crate::geometry::{CornerRadii, PixelExtent, PixelRect, RoundedRect};
use crate::planner::FramePlanner;
use crate::primitive::PrimitiveShape;
use crate::scalar::{PositiveScalar, UnitInterval};
use crate::scene::{FrameSession, Group};
use std::f64::consts::SQRT_2;

#[test]
fn derived_shadow_reach_stays_within_a_quarter_srgb_step_and_keeps_hdr_at_full_reach()
-> Result<(), DrawError> {
    let caster = RoundedRect::new(
        PixelRect::from_edges(0.0, 0.0, 200.0, 100.0)?,
        CornerRadii::uniform(12.0)?,
    );
    let sigma = PositiveScalar::new(56.0)?;
    let transparent = RoundedShadow {
        caster,
        sigma,
        color: WorkingColor::TRANSPARENT,
        interior: ShadowInterior::Drawn,
    };
    assert_eq!(transparent.reach(BlendMode::SrcOver), 0.0);

    let dark_ui = RoundedShadow {
        caster,
        sigma,
        color: WorkingColor::new(LinearRec2020::BLACK, UnitInterval::new(0.36)?),
        interior: ShadowInterior::Cut,
    };
    let dark_sigmas = dark_ui.reach(BlendMode::SrcOver) / sigma.get();
    assert!(
        dark_sigmas > 2.5 && dark_sigmas < 3.0,
        "dark sigmas {dark_sigmas}"
    );

    let bright_glow = RoundedShadow {
        caster,
        sigma,
        color: WorkingColor::from_srgb_u8(255, 255, 255, 255),
        interior: ShadowInterior::Drawn,
    };
    let glow_sigmas = bright_glow.reach(BlendMode::SrcOver) / sigma.get();
    assert!(
        glow_sigmas > 3.7 && glow_sigmas < 3.9,
        "glow sigmas {glow_sigmas}"
    );

    let hdr = RoundedShadow {
        caster,
        sigma,
        color: WorkingColor::new(LinearRec2020::new(2.0, 1.0, 0.5)?, UnitInterval::ONE),
        interior: ShadowInterior::Drawn,
    };
    assert_eq!(
        hdr.reach(BlendMode::SrcOver),
        sigma.get() * SHADOW_REACH_SIGMAS
    );

    let quarter_lsb = 0.25 / f64::from(u8::MAX);
    for shadow in [dark_ui, bright_glow] {
        let [red, green, blue, alpha] = shadow
            .color
            .to_srgb_premultiplied()
            .ok_or(DrawError::GeometryOverflow)?;
        let tail_density =
            0.5 * libm::erfc((shadow.reach(BlendMode::SrcOver) / sigma.get()) / SQRT_2);
        assert!(alpha * tail_density <= quarter_lsb + 1e-12);
        for background in [0.0, 0.003_130_8, 0.2, 0.5, 1.0] {
            for channel in [red, green, blue] {
                let blended = channel * tail_density + background * (1.0 - alpha * tail_density);
                let delta = (linear_to_srgb(blended) - linear_to_srgb(background)).abs();
                assert!(
                    delta <= quarter_lsb + 1e-12,
                    "delta {delta} exceeded quarter lsb {quarter_lsb} over background {background}"
                );
            }
        }
    }
    Ok(())
}

#[test]
fn non_src_over_blends_and_groups_keep_full_shadow_reach() -> Result<(), DrawError> {
    let caster = RoundedRect::new(
        PixelRect::from_edges(40.0, 40.0, 160.0, 120.0)?,
        CornerRadii::uniform(12.0)?,
    );
    let sigma = PositiveScalar::new(12.0)?;
    let shadow = RoundedShadow {
        caster,
        sigma,
        color: WorkingColor::new(LinearRec2020::BLACK, UnitInterval::ONE),
        interior: ShadowInterior::Drawn,
    };
    let full_reach = sigma.get() * SHADOW_REACH_SIGMAS;
    assert!(shadow.reach(BlendMode::SrcOver) < full_reach);
    assert_eq!(shadow.reach(BlendMode::DstOut), full_reach);
    assert_eq!(shadow.reach(BlendMode::Color), full_reach);

    let mut session = FrameSession::default();
    let mut draft = session.begin(PixelExtent::new(320, 320)?);
    let dst_out = Group {
        blend: BlendMode::DstOut,
        ..Group::with_opacity(UnitInterval::ONE)
    };
    let nested_src_over = Group::with_opacity(UnitInterval::new(0.8)?);
    draft.draw(|leaf| {
        leaf.rounded_shadow(shadow);
        leaf.grouped(dst_out.clone(), |cut| {
            cut.rounded_shadow(shadow);
            cut.grouped(nested_src_over, |nested| {
                nested.rounded_shadow(shadow);
            });
        });
    });
    let plan = FramePlanner::default().plan(draft.finish_borrowed())?;
    let reaches: Vec<f64> = plan
        .ops()
        .iter()
        .filter_map(|op| match op.shape() {
            PrimitiveShape::Shadow { params, .. } => Some(params.reach()),
            _ => None,
        })
        .collect();
    assert_eq!(
        reaches,
        [shadow.reach(BlendMode::SrcOver), full_reach, full_reach]
    );
    Ok(())
}
