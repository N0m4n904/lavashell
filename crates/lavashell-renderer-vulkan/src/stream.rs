// SPDX-License-Identifier: GPL-3.0-only
use crate::vulkan::{ForeignImport, VulkanRenderer};
use lavashell_core::prelude::Presented;
use lavashell_error_chain::next_step::NamesNextStep;
use lavashell_platform::ExportedSurfaceService;
use lavashell_renderer::{FrameDevice, Painter, StreamBackend, StreamFrames};
use std::convert::Infallible;

pub trait RendererStreams:
    StreamBackend<Gpu = VulkanRenderer, Import = ForeignImport, Error: NamesNextStep + Send> + 'static
{
    type Carried;

    fn take_streams(&mut self) -> Self::Carried;

    fn adopt_streams(&mut self, carried: Self::Carried);

    fn service_exported_surfaces(&mut self) -> ExportedSurfaceService {
        ExportedSurfaceService::Unsupported
    }
}

#[derive(Default)]
pub struct NoStreams {
    frames: StreamFrames,
}

impl StreamBackend for NoStreams {
    type Gpu = VulkanRenderer;
    type Import = ForeignImport;
    type Error = Infallible;

    fn draw<T>(
        &mut self,
        gpu: &mut Self::Gpu,
        painter: &mut Painter,
        _: Presented<'_>,
        draw: impl FnOnce(FrameDevice<'_, Self::Gpu, Self::Import>) -> T,
    ) -> (T, Result<(), Infallible>) {
        let device = FrameDevice {
            gpu,
            painter,
            streams: &self.frames,
            imports: Vec::new(),
        };
        (draw(device), Ok(()))
    }
}

impl RendererStreams for NoStreams {
    type Carried = ();

    fn take_streams(&mut self) {}

    fn adopt_streams(&mut self, (): ()) {}
}
