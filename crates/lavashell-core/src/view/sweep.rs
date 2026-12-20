// SPDX-License-Identifier: GPL-3.0-only
use crate::geometry::Axis;
use crate::scene::Affine;
use crate::scene::tree::{Slot, TransformMotion};
use crate::units::Dp;

#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct Sweep {
    pub low: Dp,
    pub high: Dp,
}

impl Sweep {
    pub fn at(translation: Dp) -> Self {
        Self {
            low: translation,
            high: translation,
        }
    }

    pub fn of(slot: &Slot<Affine>, axis: Axis) -> Option<Self> {
        match slot {
            Slot::Value(shown) => Some(Self::at(axis.coordinate(shown.translation))),
            Slot::Motion(motion) => match motion.as_ref() {
                TransformMotion::Clamp { offset, clamp } => {
                    let reach = offset.reach();
                    let [first, last] = [reach.low, reach.high]
                        .map(|end| axis.coordinate(clamp.translation(Dp::new(end.get()))));
                    Some(Self {
                        low: first.min(last),
                        high: first.max(last),
                    })
                }
                TransformMotion::Affine(_)
                | TransformMotion::Presence { .. }
                | TransformMotion::Rotate { .. }
                | TransformMotion::Shrink { .. } => None,
            },
        }
    }

    pub fn within(self, outer: Self) -> bool {
        outer.low <= self.low && self.high <= outer.high
    }
}
