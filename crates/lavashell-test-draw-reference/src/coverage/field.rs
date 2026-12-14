// SPDX-License-Identifier: GPL-3.0-only
use super::pixel::CoverageRegion;
use lavashell_draw::{
    ClipSide, ExactField, ExactMemberArea, FieldArea, FieldShape, PixelRect, ShapeArena,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(super) enum FieldResolution {
    Clear,
    Member(usize),
    Blended,
}

fn exact_area_holds_somewhere(exact: &ExactMemberArea) -> bool {
    match exact {
        ExactMemberArea::Rings(rings) => !rings.is_empty(),
        ExactMemberArea::Polygon(_) => true,
    }
}

pub(super) fn resolve_field_at(shape: &FieldShape, pixel: [f64; 2]) -> FieldResolution {
    let mut reaching = (shape.members().iter().enumerate())
        .filter(|(_, member)| member.reach().reaches_pixel(pixel));
    match (reaching.next(), reaching.next()) {
        (None, _) => FieldResolution::Clear,
        (Some((index, member)), None) => match member.exact() {
            Some(exact) if exact_area_holds_somewhere(exact) => FieldResolution::Member(index),
            Some(_) => FieldResolution::Clear,
            None => FieldResolution::Blended,
        },
        (Some(_), Some(_)) => FieldResolution::Blended,
    }
}

#[derive(Clone, Debug)]
pub(super) struct FieldRegion {
    shape: FieldShape,
    side: ClipSide,
    to_local: [f64; 2],
    member_regions: Vec<Option<CoverageRegion>>,
}

impl FieldRegion {
    pub(super) fn new(
        shape: &FieldShape,
        side: ClipSide,
        to_local: [f64; 2],
        shapes: &ShapeArena,
    ) -> Result<Self, lavashell_draw::DrawError> {
        let member_regions = (shape.members().iter())
            .map(|member| {
                let Some(exact) = member.exact() else {
                    return Ok(None);
                };
                let region = match exact {
                    ExactMemberArea::Rings(rings) => {
                        let rings: Vec<_> = rings
                            .iter()
                            .map(|ring| {
                                shapes
                                    .shape(*ring)
                                    .ok_or(lavashell_draw::DrawError::MissingShape)
                            })
                            .collect::<Result<_, _>>()?;
                        let Some(region) = CoverageRegion::rings(&rings, side) else {
                            return Ok(None);
                        };
                        region
                    }
                    ExactMemberArea::Polygon(polygon) => CoverageRegion::path(polygon, side),
                };
                Ok(Some(region.moved_to_local(to_local)))
            })
            .collect::<Result<_, lavashell_draw::DrawError>>()?;
        Ok(Self {
            shape: shape.clone(),
            side,
            to_local,
            member_regions,
        })
    }

    pub(super) const fn side(&self) -> ClipSide {
        self.side
    }

    pub(super) fn bounds(&self) -> Option<PixelRect> {
        (self.side == ClipSide::Inside).then(|| self.shape.bounds().translated(self.to_local))
    }

    pub(super) fn reached(&self) -> PixelRect {
        self.shape.reached().translated(self.to_local)
    }

    fn own_pixel(&self, [x, y]: [f64; 2]) -> [f64; 2] {
        [x - self.to_local[0], y - self.to_local[1]]
    }

    pub(super) fn resolution_at(&self, pixel: [f64; 2]) -> FieldResolution {
        resolve_field_at(&self.shape, self.own_pixel(pixel))
    }

    pub(super) fn member_region(&self, member: usize) -> Option<&CoverageRegion> {
        self.member_regions.get(member)?.as_ref()
    }

    pub(super) fn share_at(&self, pixel: [f64; 2]) -> f64 {
        let inside = inside_share(&self.shape, self.own_pixel(pixel));
        match self.side {
            ClipSide::Inside => inside,
            ClipSide::Outside => 1.0 - inside,
        }
    }
}

#[must_use]
fn inside_share(shape: &FieldShape, pixel: [f64; 2]) -> f64 {
    let transform = shape.local_from_device();
    let (x, y) = transform.apply(pixel[0] + 0.5, pixel[1] + 0.5);
    let reaching = |member: usize| {
        (shape.members().get(member)).is_some_and(|member| member.reach().reaches_pixel(pixel))
    };
    let Some(field) = shape.field().exact_among([x, y], reaching) else {
        return 0.0;
    };
    let [m0, m1, m2, m3, ..] = transform.matrix();
    let [along_x, along_y] = field.gradient;
    let gradient = [along_x * m0 + along_y * m1, along_x * m2 + along_y * m3];
    match shape.area() {
        FieldArea::Below(level) => tangent_share_below(level.get(), field, gradient),
        FieldArea::Between(band) => {
            tangent_share_below(band.outer().get(), field, gradient)
                - tangent_share_below(band.inner().get(), field, gradient)
        }
    }
}

#[must_use]
fn tangent_share_below(level: f64, field: ExactField, gradient: [f64; 2]) -> f64 {
    let length = libm::hypot(gradient[0], gradient[1]);
    if length <= 0.0 {
        return if level > field.distance { 1.0 } else { 0.0 };
    }
    let reach = (level - field.distance) / length;
    let [across, along] = gradient.map(|axis| axis.abs() / length);
    let (steep, shallow) = (across.max(along), across.min(along));
    let half_width = f64::midpoint(steep, shallow);
    if reach >= half_width {
        1.0
    } else if reach <= -half_width {
        0.0
    } else if reach.abs() <= (steep - shallow) / 2.0 {
        0.5 + reach / steep
    } else {
        let left = half_width - reach.abs();
        let corner = left / shallow * left / (2.0 * steep);
        if reach > 0.0 { 1.0 - corner } else { corner }
    }
}

#[cfg(test)]
mod tests;
