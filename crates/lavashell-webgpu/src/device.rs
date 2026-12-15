// SPDX-License-Identifier: GPL-3.0-only
use crate::loss::publish_loss;
use crate::uncaptured::{UncapturedErrorHandler, uncaptured_error_handler};
use crate::{
    CanvasFormat, CommandBuffer, DeviceFeature, DeviceFeatures, DeviceLimits, DeviceLost,
    UncapturedError,
};
use lavashell_actor::Latest;
use lavashell_enum_values::FlagSet;
use send_wrapper::SendWrapper;
use std::sync::Arc;
use wasm_bindgen::JsCast;
use wasm_bindgen_futures::{JsFuture, spawn_local};
use web_sys::{GpuCommandBuffer, GpuDevice, GpuQueue};

#[derive(Clone, Copy, PartialEq, Eq)]
enum FrameCompletion {
    FirstFrameSignaled,
    Verified,
}

impl FrameCompletion {
    const fn advance(current: Option<Self>) -> Self {
        match current {
            None => Self::FirstFrameSignaled,
            Some(Self::FirstFrameSignaled | Self::Verified) => Self::Verified,
        }
    }
}

pub struct WebGpuDevice {
    device: SendWrapper<GpuDevice>,
    queue: SendWrapper<GpuQueue>,
    limits: DeviceLimits,
    features: DeviceFeatures,
    preferred_canvas_format: CanvasFormat,
    loss: Arc<Latest<DeviceLost>>,
    frame_completion: Arc<Latest<FrameCompletion>>,
    uncaptured_error_handler: Latest<SendWrapper<UncapturedErrorHandler>>,
}

#[derive(Clone, Copy)]
pub(crate) struct DeviceCapabilities {
    pub(crate) limits: DeviceLimits,
    pub(crate) features: DeviceFeatures,
    pub(crate) preferred_canvas_format: CanvasFormat,
}

impl WebGpuDevice {
    pub(crate) fn new(device: GpuDevice, capabilities: DeviceCapabilities) -> Self {
        let loss = Arc::new(Latest::new());
        publish_loss(&device, Arc::clone(&loss));
        let frame_completion = Arc::new(Latest::new());
        Self {
            queue: SendWrapper::new(device.queue()),
            device: SendWrapper::new(device),
            limits: capabilities.limits,
            features: capabilities.features,
            preferred_canvas_format: capabilities.preferred_canvas_format,
            loss,
            frame_completion,
            uncaptured_error_handler: Latest::new(),
        }
    }

    #[must_use]
    pub fn limits(&self) -> &DeviceLimits {
        &self.limits
    }

    #[must_use]
    pub fn features(&self) -> DeviceFeatures {
        self.features
    }

    #[must_use]
    pub fn dual_source_blending(&self) -> bool {
        self.features.contains(DeviceFeature::DualSourceBlending)
    }

    #[must_use]
    pub fn preferred_canvas_format(&self) -> CanvasFormat {
        self.preferred_canvas_format
    }

    #[must_use]
    pub fn lost(&self) -> Option<Arc<DeviceLost>> {
        self.loss.read()
    }

    pub fn note_frame_submitted(&self) {
        if self.has_finished_a_frame() || self.loss.read().is_some() {
            return;
        }
        let done = JsFuture::from(self.queue.on_submitted_work_done());
        let frame_completion = Arc::clone(&self.frame_completion);
        let loss = Arc::clone(&self.loss);
        spawn_local(async move {
            if done.await.is_ok() && loss.read().is_none() {
                let next = FrameCompletion::advance(frame_completion.read().as_deref().copied());
                frame_completion.publish(next);
            }
        });
    }

    #[must_use]
    pub fn has_finished_a_frame(&self) -> bool {
        matches!(
            self.frame_completion.read().as_deref(),
            Some(FrameCompletion::Verified)
        )
    }

    pub fn replace_uncaptured_error_reporter(&self, report: impl FnMut(UncapturedError) + 'static) {
        let handler = uncaptured_error_handler(report);
        self.device
            .set_onuncapturederror(Some(handler.as_ref().unchecked_ref()));
        self.uncaptured_error_handler
            .publish(SendWrapper::new(handler));
    }

    pub fn submit(&self, commands: impl IntoIterator<Item = CommandBuffer>) {
        let buffers: Vec<GpuCommandBuffer> =
            commands.into_iter().map(CommandBuffer::into_raw).collect();
        self.queue.submit(&buffers);
    }

    pub(crate) fn raw(&self) -> &GpuDevice {
        &self.device
    }

    pub(crate) fn queue(&self) -> &GpuQueue {
        &self.queue
    }
}

impl Drop for WebGpuDevice {
    fn drop(&mut self) {
        self.device.set_onuncapturederror(None);
    }
}
