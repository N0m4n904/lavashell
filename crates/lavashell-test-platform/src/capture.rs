// SPDX-License-Identifier: GPL-3.0-only
use crate::host_renderer::HostFrameControl;
use crate::{Error, RecordedFrame, RenderCpuTime};
use lavashell_actor::{Merge, MergeEffect, Sender};
use lavashell_core::frame::{FrameTime, ThreadCpuClockError, ThreadCpuStamp};
use lavashell_core::surface::SurfaceId;
use lavashell_draw::OutputColorSpace;
use lavashell_platform::{FrameOutcome, PresentFrame, SurfaceControl};
use lavashell_test_draw_reference::{HostTarget, PngPixels};
use std::sync::Arc;
use std::time::Duration;

pub struct FrameCapture {
    surface: SurfaceId,
    color_space: OutputColorSpace,
    mode: CaptureMode,
    shown: Sender<ShownFrame>,
    painted: Option<PaintedFrame>,
    presented: Option<PaintedFrame>,
}

struct PaintedFrame {
    time: FrameTime,
    pixels: Option<Arc<PngPixels>>,
    readback_cpu: Duration,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CaptureMode {
    WithoutPixels,
    WithPixels,
}

pub(crate) struct ShownFrame {
    pub(crate) surface: SurfaceId,
    pub(crate) color_space: OutputColorSpace,
    pub(crate) time: FrameTime,
    pub(crate) pixels: Option<Arc<PngPixels>>,
    pub(crate) render_cpu: Result<Duration, ThreadCpuClockError>,
    pub(crate) readback_cpu: Duration,
}

impl FrameCapture {
    pub(crate) fn new(
        surface: SurfaceId,
        color_space: OutputColorSpace,
        mode: CaptureMode,
        shown: Sender<ShownFrame>,
    ) -> Self {
        Self {
            surface,
            color_space,
            mode,
            shown,
            painted: None,
            presented: None,
        }
    }
}

impl ShownFrame {
    pub(crate) fn recorded(&self) -> Result<Option<RecordedFrame>, Error> {
        let Some(pixels) = &self.pixels else {
            return Ok(None);
        };
        let surface = self.surface;
        let png = (pixels.encode()).map_err(|source| Error::EncodeFrame { surface, source })?;
        Ok(Some(RecordedFrame {
            surface,
            time: self.time,
            png,
            color_space: self.color_space,
            render_cpu: RenderCpuTime {
                total: (self.render_cpu)
                    .map_err(|source| Error::ReadRenderCpuClock { surface, source })?,
                readback: self.readback_cpu,
            },
        }))
    }
}

impl SurfaceControl for FrameCapture {
    type Error = Error;
    type Message = CaptureMode;

    fn receive(&mut self, mode: CaptureMode) {
        self.mode = mode;
    }

    fn after_present(&mut self, outcome: FrameOutcome) {
        self.presented = (self.painted.take()).filter(|_| outcome == FrameOutcome::Shown);
    }

    fn measured(&mut self, render_cpu: Result<Duration, ThreadCpuClockError>) {
        if let Some(frame) = self.presented.take() {
            let _script_gone_after_the_run = self.shown.deliver(ShownFrame {
                surface: self.surface,
                color_space: self.color_space,
                time: frame.time,
                pixels: frame.pixels,
                render_cpu,
                readback_cpu: frame.readback_cpu,
            });
        }
    }
}

impl HostFrameControl for FrameCapture {
    fn painted(&mut self, frame: &PresentFrame, target: &HostTarget) -> Result<(), Error> {
        let surface = self.surface;
        let readback = ThreadCpuStamp::now();
        let pixels = match self.mode {
            CaptureMode::WithoutPixels => None,
            CaptureMode::WithPixels => Some(Arc::new(
                (PngPixels::of_target(target, self.color_space))
                    .map_err(|source| Error::EncodeFrame { surface, source })?,
            )),
        };
        let readback_cpu = (readback.and_then(ThreadCpuStamp::elapsed))
            .map_err(|source| Error::ReadReadbackCpuClock { surface, source })?;
        self.painted = Some(PaintedFrame {
            time: frame.time,
            pixels,
            readback_cpu,
        });
        Ok(())
    }
}

impl Merge for ShownFrame {
    type Key = ();

    fn effect(&self) -> MergeEffect<()> {
        MergeEffect::Appends
    }
}
