// SPDX-License-Identifier: GPL-3.0-only
use crate::{SurfaceTarget, VulkanWindow};
use lavashell_core::surface::SurfaceId;
use lavashell_platform::{Attach, Reattach};
use lavashell_renderer::{DamageMode, SurfacePaint};

pub(super) struct AttachedSurface<C> {
    pub window: VulkanWindow,
    pub target: SurfaceTarget,
    pub control: C,
    pub paint: SurfacePaint,
    pub rejected_scene: bool,
}

impl<C> AttachedSurface<C> {
    pub fn new(
        window: VulkanWindow,
        target: SurfaceTarget,
        control: C,
        damage: DamageMode,
    ) -> Self {
        Self {
            window,
            target,
            control,
            paint: SurfacePaint::new(damage, None),
            rejected_scene: false,
        }
    }

    pub fn into_reattach(self, surface: SurfaceId) -> Reattach<C, VulkanWindow> {
        let attach = Attach {
            surface,
            alpha: self.target.alpha(),
            output: self.target.output_request(),
            hdr_metadata: self.target.metadata(),
            window: self.window,
            control: self.control,
        };
        Reattach {
            attach,
            outline: self.paint.into_outline(),
        }
    }
}
