// SPDX-License-Identifier: GPL-3.0-only
use super::ViewActor;
use crate::keyed_windows::{KeyedWindowChanges, WindowOpening};
use crate::view_actor::ViewError;
use lavashell_platform::RenderedPlatform;

impl<P: RenderedPlatform> ViewActor<P> {
    pub(super) fn update_keyed_windows(&mut self) -> Result<(), ViewError> {
        let KeyedWindowChanges { closed, opening } = self.keyed_windows.changes();
        for surface in closed {
            self.close_surface(surface)?;
        }
        for WindowOpening {
            ticket,
            window,
            view,
        } in opening
        {
            if let Err(refusal) = window.check_sizes() {
                log::warn!("the window {:?} is not opened: {refusal}", window.title);
                self.keyed_windows.refused(ticket);
                continue;
            }
            let surface = self.open_window(window, view.view(self.platform.clone()))?;
            self.keyed_windows.opened(ticket, surface);
        }
        Ok(())
    }
}
