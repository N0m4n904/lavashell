// SPDX-License-Identifier: GPL-3.0-only
use crate::DrawError;
use crate::geometry::{AffineTransform, LARGEST_PIXEL_COORDINATE, PixelRect, pixel_at_or_below};
use crate::shape::ClipStack;

const COORDINATE_BITS: u32 = LARGEST_PIXEL_COORDINATE.bit_width();
const LEAF_SUBPIXEL_HALF_BITS: u32 = (f64::MANTISSA_DIGITS - 1 - COORDINATE_BITS - 1) / 2;

fn split_leaf_coordinate(value: f64) -> Result<(i32, f64), DrawError> {
    let base = pixel_at_or_below(value)?;
    let half = f64::from(1_u32 << LEAF_SUBPIXEL_HALF_BITS);
    let scale = half * half;
    let frac = ((value - f64::from(base)) * scale).round() / scale;
    if frac >= 1.0 {
        let next = pixel_at_or_below(f64::from(base) + 1.0)?;
        Ok((next, 0.0))
    } else {
        Ok((base, frac))
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Placement {
    offset: [i32; 2],
    clip: Option<ClipStack>,
}

impl Placement {
    pub const ROOT: Self = Self {
        offset: [0, 0],
        clip: None,
    };

    pub(crate) fn of_leaf(
        transform: AffineTransform,
        clip: Option<ClipStack>,
    ) -> Result<(Self, AffineTransform), DrawError> {
        let [m0, m1, m2, m3, x, y] = transform.matrix();
        let (left, local_x) = split_leaf_coordinate(x)?;
        let (top, local_y) = split_leaf_coordinate(y)?;
        let local = AffineTransform::new([m0, m1, m2, m3, local_x, local_y])?;
        Ok((
            Self {
                offset: [left, top],
                clip,
            },
            local,
        ))
    }

    #[must_use]
    pub const fn offset(self) -> [i32; 2] {
        self.offset
    }

    #[must_use]
    pub const fn clip(self) -> Option<ClipStack> {
        self.clip
    }

    pub(crate) const fn without_clip(self) -> Self {
        Self { clip: None, ..self }
    }

    #[must_use]
    pub fn device_rect(self, local: PixelRect) -> PixelRect {
        local.translated(self.offset.map(f64::from))
    }

    #[must_use]
    pub fn local_rect(self, device: PixelRect) -> PixelRect {
        device.translated(self.offset.map(|offset| -f64::from(offset)))
    }

    pub fn device_pixel(self, [x, y]: [i32; 2]) -> Result<[i32; 2], DrawError> {
        let [left, top] = self.offset;
        (x.checked_add(left))
            .zip(y.checked_add(top))
            .map(|(x, y)| [x, y])
            .ok_or(DrawError::GeometryOverflow)
    }

    pub fn device_from_local(self) -> Result<AffineTransform, DrawError> {
        let [x, y] = self.offset.map(f64::from);
        AffineTransform::translation(x, y)
    }

    #[must_use]
    pub fn visible(self, local: PixelRect) -> Option<PixelRect> {
        let placed = self.device_rect(local);
        match self.clip.and_then(|clip| clip.bounds()) {
            Some(bounds) => placed.intersect(bounds),
            None => Some(placed),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        FramePlanner, FrameSession, Paint, PixelExtent, RetainedLeaf, RoundedRect, WorkingColor,
    };

    #[derive(Debug, thiserror::Error)]
    enum PlacementTestFailure {
        #[error(transparent)]
        Draw(#[from] DrawError),
        #[error("expected 1 planned op, got {0}")]
        UnexpectedOpCount(usize),
    }

    #[test]
    fn a_leaf_scrolled_past_the_framebuffer_extent_plans_visible_children_at_exact_coordinates()
    -> Result<(), PlacementTestFailure> {
        let paint = Paint::solid(WorkingColor::from_srgb_u8(60, 140, 220, 255));
        let offscreen = RoundedRect::sharp(PixelRect::from_origin_size(0.0, 0.0, 200.0, 80.0)?);
        let visible = RoundedRect::sharp(PixelRect::from_origin_size(0.0, 25_200.0, 200.0, 80.0)?);
        let leaf = RetainedLeaf::record(|draft| {
            draft.fill_rounded_rect(offscreen, paint.clone());
            draft.fill_rounded_rect(visible, paint.clone());
        })?;
        let extent = PixelExtent::new(1080, 2400)?;
        let clip = RoundedRect::sharp(PixelRect::from_extent(extent));
        let scroll = AffineTransform::translation(0.0, -25_000.0)?;
        let mut session = FrameSession::default();
        let mut draft = session.begin(extent);
        draft.draw(|frame| {
            frame.clipped(clip, |inside| {
                inside.transformed(scroll, |moved| moved.place_retained(&leaf));
            });
        });
        let plan = FramePlanner::default().plan(draft.finish_borrowed())?;
        let [op] = plan.ops() else {
            return Err(PlacementTestFailure::UnexpectedOpCount(plan.ops().len()));
        };
        assert_eq!(op.placement().offset(), [0, -25_000]);
        assert_eq!(
            op.placement().device_rect(op.bounds()),
            PixelRect::from_origin_size(0.0, 200.0, 200.0, 80.0)?
        );
        Ok(())
    }

    #[test]
    fn leaf_placement_splits_fractional_offsets_past_the_framebuffer_extent()
    -> Result<(), DrawError> {
        let (placement, local) =
            Placement::of_leaf(AffineTransform::translation(0.0, -25_000.25)?, None)?;
        assert_eq!(placement.offset(), [0, -25_001]);
        assert_eq!(local, AffineTransform::translation(0.0, 0.75)?);
        assert_eq!(
            placement.device_rect(PixelRect::from_origin_size(0.0, 25_200.75, 100.0, 40.0)?),
            PixelRect::from_origin_size(0.0, 199.75, 100.0, 40.0)?
        );
        Ok(())
    }
}
