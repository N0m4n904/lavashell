// SPDX-License-Identifier: GPL-3.0-only
use crate::native_api::NativeApi;
use crate::native_window::NativeWindow;
use lavashell_core::frame::{FrameDemand, FrameDueTimes, FrameTimer};
use lavashell_renderer_vulkan::SwapchainImageAccess;

pub(crate) struct HostWindow<P: NativeApi> {
    pub(super) native: NativeWindow<P>,
    app_timing: Option<AppTiming>,
}

struct AppTiming {
    due_times: FrameDueTimes,
    on_frame_demand: Box<dyn Fn(FrameDemand) + Send>,
}

impl<P: NativeApi> HostWindow<P> {
    pub(crate) fn display_timed(native: NativeWindow<P>) -> Self {
        Self {
            native,
            app_timing: None,
        }
    }

    pub(crate) fn app_timed(
        native: NativeWindow<P>,
        due_times: FrameDueTimes,
        on_frame_demand: impl Fn(FrameDemand) + Send + 'static,
    ) -> Self {
        let app_timing = AppTiming {
            due_times,
            on_frame_demand: Box::new(on_frame_demand),
        };
        Self {
            native,
            app_timing: Some(app_timing),
        }
    }

    pub(super) fn timer(&self) -> FrameTimer {
        (self.app_timing.as_ref()).map_or(FrameTimer::Display, |timing| {
            FrameTimer::App(timing.due_times)
        })
    }

    pub(super) fn swapchain_image_access(&self) -> SwapchainImageAccess {
        if self.app_timing.is_some() {
            SwapchainImageAccess::WriteOnly
        } else {
            SwapchainImageAccess::SampledSrgb
        }
    }

    pub(super) fn report_demand(&self, demand: FrameDemand) {
        if let Some(timing) = &self.app_timing {
            (timing.on_frame_demand)(demand);
        }
    }
}
