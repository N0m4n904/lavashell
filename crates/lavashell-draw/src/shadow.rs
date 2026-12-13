// SPDX-License-Identifier: GPL-3.0-only
use crate::DrawError;
use crate::blend::BlendMode;
use crate::color::{SRGB_LINEAR_SLOPE, WorkingColor};
use crate::geometry::{AffineTransform, NormalizedCornerRadii, PixelRect, RoundedRect};
use crate::scalar::{NonNegativeScalar, PositiveScalar};
use crate::shape::RoundedRectShape;
use lavashell_enum_values::enum_with_values;
use std::f64::consts::SQRT_2;

pub const SHADOW_REACH_SIGMAS: f64 = 4.5;
pub(crate) const SHADOW_TAIL_SRGB_STEPS: f64 = 0.25;

enum_with_values! {
    #[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
    pub enum ShadowInterior {
        Drawn,
        Cut,
    }

    pub const ALL;
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct RoundedShadow {
    pub caster: RoundedRect,
    pub sigma: PositiveScalar,
    pub color: WorkingColor,
    pub interior: ShadowInterior,
}

impl RoundedShadow {
    #[must_use]
    pub fn reach(&self, blend: BlendMode) -> f64 {
        let sigmas = if blend == BlendMode::SrcOver {
            shadow_reach_sigmas(self.color)
        } else {
            SHADOW_REACH_SIGMAS
        };
        self.sigma.get() * sigmas
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ShadowParameters {
    rect: PixelRect,
    radii: NormalizedCornerRadii,
    sigma: PositiveScalar,
    reach: f64,
    interior: ShadowInterior,
    local_from_device: AffineTransform,
    bounds: PixelRect,
}

impl ShadowParameters {
    pub(crate) fn lowered(
        shadow: &RoundedShadow,
        transform: AffineTransform,
        blend: BlendMode,
    ) -> Result<(Self, RoundedRectShape), DrawError> {
        let caster = RoundedRectShape::new(shadow.caster, transform)?;
        let reach = shadow.reach(blend);
        let parameters = Self {
            rect: caster.rect(),
            radii: caster.radii(),
            sigma: shadow.sigma,
            reach,
            interior: shadow.interior,
            local_from_device: transform.inverse()?,
            bounds: transform
                .transform_rect_bounds(caster.rect().grown(NonNegativeScalar::new(reach)?)?)?,
        };
        Ok((parameters, caster))
    }

    #[must_use]
    pub const fn sigma(&self) -> PositiveScalar {
        self.sigma
    }

    #[must_use]
    pub const fn reach(&self) -> f64 {
        self.reach
    }

    #[must_use]
    pub const fn integration_reach(&self) -> f64 {
        self.sigma.get() * SHADOW_REACH_SIGMAS
    }

    #[must_use]
    pub const fn interior(&self) -> ShadowInterior {
        self.interior
    }

    #[must_use]
    pub const fn local_from_device(&self) -> AffineTransform {
        self.local_from_device
    }

    #[must_use]
    pub const fn bounds(&self) -> PixelRect {
        self.bounds
    }

    #[must_use]
    pub const fn rect(&self) -> PixelRect {
        self.rect
    }

    #[must_use]
    pub const fn radii(&self) -> NormalizedCornerRadii {
        self.radii
    }
}

fn shadow_reach_sigmas(color: WorkingColor) -> f64 {
    let Some([red, green, blue, alpha]) = color.to_srgb_premultiplied() else {
        return SHADOW_REACH_SIGMAS;
    };
    if alpha == 0.0 {
        return 0.0;
    }
    let max_channel = red.max(green).max(blue);
    let max_slope = (SRGB_LINEAR_SLOPE * max_channel).max(alpha);
    let quarter_lsb = SHADOW_TAIL_SRGB_STEPS / f64::from(u8::MAX);
    let density_threshold = quarter_lsb / max_slope;
    if density_threshold >= 0.5 {
        return 0.0;
    }
    let tail_at_max = 0.5 * libm::erfc(SHADOW_REACH_SIGMAS / SQRT_2);
    if density_threshold <= tail_at_max {
        return SHADOW_REACH_SIGMAS;
    }
    let mut low = 0.0;
    let mut high = SHADOW_REACH_SIGMAS;
    loop {
        let mid = f64::midpoint(low, high);
        if !(low < mid && mid < high) {
            return high;
        }
        if 0.5 * libm::erfc(mid / SQRT_2) > density_threshold {
            low = mid;
        } else {
            high = mid;
        }
    }
}

#[cfg(test)]
mod tests;
