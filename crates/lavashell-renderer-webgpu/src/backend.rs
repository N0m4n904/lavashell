// SPDX-License-Identifier: GPL-3.0-only
use crate::state::{CanvasDrawing, select_canvas_drawing};
use crate::{StateError, WebGpuRendererState};
use lavashell_actor::{Closed, Merge, MergeEffect, Receiver, mailbox};
use lavashell_platform::{Backend, RendererBackend, RendererSetup, RendererStart};
use lavashell_store::Store;
use lavashell_web::{WebCanvas, WebControl};
use lavashell_webgpu::WebGpuDevice;
use std::sync::Arc;

struct InitialDrawing(Box<CanvasDrawing>);

impl Merge for InitialDrawing {
    type Key = ();

    fn effect(&self) -> MergeEffect<()> {
        MergeEffect::Appends
    }
}

pub struct WebGpuBackend {
    device: Arc<WebGpuDevice>,
    registered: Arc<Store>,
    offered: Arc<Store>,
    initial_drawing: Receiver<InitialDrawing>,
}

impl WebGpuBackend {
    #[must_use]
    pub(crate) fn new(
        device: Arc<WebGpuDevice>,
        registered: Arc<Store>,
        offered: Arc<Store>,
        drawing: Box<CanvasDrawing>,
    ) -> Self {
        let (sender, initial_drawing) = mailbox();
        if let Err(Closed) = sender.deliver(InitialDrawing(drawing)) {}
        drop(sender);
        Self {
            device,
            registered,
            offered,
            initial_drawing,
        }
    }
}

impl Backend for WebGpuBackend {
    type Surface = WebCanvas;
    type Streams = ();

    fn shows_scene(&self) -> bool {
        false
    }
}

impl RendererBackend<WebControl> for WebGpuBackend {
    type Renderer = WebGpuRendererState;
    type StartError = StateError;

    fn start(
        &self,
        setup: &RendererSetup,
        start: RendererStart,
    ) -> Result<WebGpuRendererState, StateError> {
        match start {
            RendererStart::ReplacingALostDevice => {
                return Err(self
                    .device
                    .lost()
                    .map_or(StateError::DeviceLostWithoutReason, StateError::DeviceLost));
            }
            RendererStart::Initial => {
                if let Some(lost) = self.device.lost() {
                    return Err(StateError::DeviceLost(lost));
                }
            }
        }
        let drawing = match self
            .initial_drawing
            .take_arrived()
            .ok()
            .and_then(|mut drawings| drawings.pop())
            .map(|InitialDrawing(drawing)| drawing)
        {
            Some(drawing) => drawing,
            None => select_canvas_drawing(&self.device, &self.registered, &self.offered)?,
        };
        WebGpuRendererState::new(Arc::clone(&self.device), &self.registered, drawing, setup)
    }

    fn start_error_is_device_lost(&self, error: &StateError) -> bool {
        matches!(
            error,
            StateError::DeviceLost(_) | StateError::DeviceLostWithoutReason
        )
    }
}
