// SPDX-License-Identifier: GPL-3.0-only
use crate::display_frame_requests::DisplayFrameRequest;
use crate::native_api::NativeApi;
use lavashell_actor::Outlet;
use lavashell_core::prelude::{FrameTime, PixelSize};
use lavashell_core::surface::SurfaceId;
use lavashell_platform::{PresentFrame, PresentationFeedback, SurfaceControl, TimingEvent};
use std::convert::Infallible;
use std::time::Duration;

#[derive(Clone)]
pub(crate) struct PresentationReporting {
    surface: SurfaceId,
    scheduler: Outlet<TimingEvent>,
}

impl PresentationReporting {
    pub(crate) fn new(surface: SurfaceId, scheduler: Outlet<TimingEvent>) -> Self {
        Self { surface, scheduler }
    }

    fn report(&self, feedback: PresentationFeedback) {
        if self
            .scheduler
            .push(TimingEvent::Presented {
                surface: self.surface,
                frame: feedback.frame,
                time: Some(feedback.time),
                refresh: feedback.refresh,
                flags: feedback.flags,
            })
            .is_err()
        {
            log::debug!("the ended run did not read presentation feedback");
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Presentation {
    AtOnce,
    AtFrameTime,
}

impl Presentation {
    fn time(self, frame: &FrameTime) -> Option<Duration> {
        match self {
            Self::AtOnce => None,
            Self::AtFrameTime => Some(frame.presentation),
        }
    }
}

#[derive(Debug, thiserror::Error)]
#[error("the native window reports {width} × {height} pixels, which is a failure status of AOSP")]
pub struct WindowSizeStatus {
    width: i32,
    height: i32,
}

pub struct NativeWindow<P: NativeApi> {
    pub(crate) window: P::Window,
    presentation: Presentation,
    display_frame: Option<DisplayFrameRequest>,
    presentation_reporting: Option<PresentationReporting>,
}

impl<P: NativeApi> Clone for NativeWindow<P> {
    fn clone(&self) -> Self {
        self.presenting(
            self.presentation,
            self.display_frame.clone(),
            self.presentation_reporting.clone(),
        )
    }
}

impl<P: NativeApi> NativeWindow<P> {
    #[must_use]
    pub fn new(window: P::Window) -> Self {
        Self {
            window,
            presentation: Presentation::AtOnce,
            display_frame: None,
            presentation_reporting: None,
        }
    }

    pub(crate) fn presenting(
        &self,
        presentation: Presentation,
        display_frame: Option<DisplayFrameRequest>,
        presentation_reporting: Option<PresentationReporting>,
    ) -> Self {
        Self {
            window: self.window.clone(),
            presentation,
            display_frame,
            presentation_reporting,
        }
    }

    pub(crate) fn size(&self) -> Result<PixelSize, WindowSizeStatus> {
        let (width, height) = P::window_lengths(&self.window);
        match (u32::try_from(width), u32::try_from(height)) {
            (Ok(width), Ok(height)) => Ok(PixelSize::new(width, height)),
            _ => Err(WindowSizeStatus { width, height }),
        }
    }
}

impl<P: NativeApi> SurfaceControl for NativeWindow<P> {
    type Error = Infallible;
    type Message = Infallible;

    fn receive(&mut self, message: Infallible) {
        match message {}
    }

    fn presentation_time(&self, frame: &FrameTime) -> Option<Duration> {
        self.presentation.time(frame)
    }

    fn tracks_presentation(&self) -> bool {
        self.presentation_reporting.is_some()
    }

    fn presented(&mut self, feedback: PresentationFeedback) {
        if let Some(reporting) = &self.presentation_reporting {
            reporting.report(feedback);
        }
    }

    fn prepare(&mut self, frame: &PresentFrame) -> Result<(), Self::Error> {
        if let Some(display_frame) = &self.display_frame
            && frame
                .scaled_viewport
                .buffer_size()
                .is_ok_and(|size| size.width > 0 && size.height > 0)
        {
            display_frame.request();
        }
        Ok(())
    }
}
