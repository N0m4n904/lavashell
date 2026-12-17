// SPDX-License-Identifier: GPL-3.0-only
use super::ViewActor;
use crate::layers::{LayerChanges, LayerOpening};
use crate::view_actor::ViewError;
use lavashell_platform::RenderedPlatform;

impl<P: RenderedPlatform> ViewActor<P> {
    pub(super) fn update_layers(&mut self) -> Result<(), ViewError> {
        let LayerChanges { closed, opening } = self.layers.changes();
        for surface in closed {
            self.close_surface(surface)?;
        }
        for LayerOpening { slot, layer } in opening {
            let surface = self.open_layer(&layer, slot.output())?;
            self.layers.opened(slot, surface);
        }
        Ok(())
    }
}
