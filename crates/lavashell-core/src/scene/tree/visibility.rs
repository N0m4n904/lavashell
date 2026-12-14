// SPDX-License-Identifier: GPL-3.0-only
use super::{GroupScope, LeafContent};
use crate::geometry::Rect;
use crate::retained::Extent;
use crate::scene::Affine;
use crate::shape::RoundedRect;
use crate::units::Dp;

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct VisibleArea {
    contributing: Option<Rect>,
    visible: Option<Rect>,
    reach: Dp,
}

impl VisibleArea {
    #[must_use]
    pub const fn new(area: Rect) -> Self {
        Self {
            contributing: Some(area),
            visible: Some(area),
            reach: Dp::ZERO,
        }
    }

    #[must_use]
    pub fn enter_group(
        self,
        clip: Option<RoundedRect>,
        scope: Option<&GroupScope>,
        world: Affine,
    ) -> Self {
        self.clip(clip, world).scope(scope, world)
    }

    #[must_use]
    pub fn show_extent(self, extent: Extent, world: Affine, pixel: Dp) -> Option<Rect> {
        self.show(extent.mapped(world).outset(pixel))
    }

    #[must_use]
    pub(super) fn clip(self, clip: Option<RoundedRect>, world: Affine) -> Self {
        clip.map_or(self, |clip| self.within(clip.rect, Dp::ZERO, world))
    }

    #[must_use]
    pub(super) fn scope(self, scope: Option<&GroupScope>, world: Affine) -> Self {
        scope.map_or(self, |scope| {
            self.within(scope.visible_area(), scope.spread(), world)
        })
    }

    #[must_use]
    pub(super) fn filtered_output(
        self,
        scope: &GroupScope,
        world: Affine,
        pixel: Dp,
    ) -> Option<Rect> {
        let bounds = scope.filtered_bounds()?;
        let spread = scope.spread() * world.stretch();
        self.show(Extent::from(bounds).mapped(world).outset(spread + pixel))
    }

    fn within(self, area: Rect, spread: Dp, world: Affine) -> Self {
        let area = Extent::from(area).mapped(world);
        let spread = spread * world.stretch();
        let reach = self.reach + spread;
        Self {
            contributing: (self.contributing)
                .and_then(|contributing| area.within(contributing.outset(spread))),
            visible: (self.visible).and_then(|visible| area.outset(reach).within(visible)),
            reach,
        }
    }

    fn show(self, painted: Extent) -> Option<Rect> {
        let contributed = painted.within(self.contributing?)?;
        contributed.outset(self.reach).intersection(self.visible?)
    }
}

impl LeafContent<'_> {
    #[must_use]
    pub fn painted_extent(self) -> Option<Extent> {
        match self {
            Self::Packet(packet) => packet.footprint().output,
            Self::Image(image) => Some(image.destination().into()),
            Self::Stream(stream) => Some(stream.destination().into()),
        }
    }
}
