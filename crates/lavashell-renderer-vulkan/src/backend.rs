// SPDX-License-Identifier: GPL-3.0-only
use crate::vulkan::{HeadlessPresentation, PresentationBackend};
use crate::{DmaBufStreams, NoStreams, RendererState, RendererStreams, SceneSetup, StartError};
use lavashell_platform::{Backend, RendererBackend, RendererSetup, RendererStart, SurfaceControl};
use lavashell_renderer::StreamBackend;
use lavashell_store::Store;
use lavashell_vulkan::Window;
use std::sync::Arc;

type StreamSetup<S> = Box<
    dyn Fn(&<S as StreamBackend>::Gpu, &RendererSetup) -> Result<S, <S as StreamBackend>::Error>
        + Send,
>;

pub type VulkanWindow = Arc<dyn Window>;

pub struct VulkanBackend<P, S: StreamBackend = NoStreams> {
    presentation: P,
    registered: Arc<Store>,
    streams: StreamSetup<S>,
    scene: Option<SceneSetup>,
}

impl<P, S: StreamBackend> VulkanBackend<P, S> {
    pub fn new(
        presentation: P,
        registered: Arc<Store>,
        streams: impl Fn(&S::Gpu) -> Result<S, S::Error> + Send + 'static,
    ) -> Self {
        Self::with_stream_setup(presentation, registered, move |gpu, _| streams(gpu))
    }

    fn with_stream_setup(
        presentation: P,
        registered: Arc<Store>,
        streams: impl Fn(&S::Gpu, &RendererSetup) -> Result<S, S::Error> + Send + 'static,
    ) -> Self {
        Self {
            presentation,
            registered,
            streams: Box::new(streams),
            scene: None,
        }
    }

    #[must_use]
    pub fn with_scene(self, scene: SceneSetup) -> Self {
        Self {
            scene: Some(scene),
            ..self
        }
    }
}

impl<P> VulkanBackend<P> {
    pub fn without_streams(presentation: P, registered: Arc<Store>) -> Self {
        Self::new(presentation, registered, |_| Ok(NoStreams::default()))
    }
}

impl<P> VulkanBackend<P, DmaBufStreams> {
    pub fn with_exported_surfaces(presentation: P, registered: Arc<Store>) -> Self {
        Self::with_stream_setup(presentation, registered, |gpu, setup| {
            Ok(DmaBufStreams::new(gpu, setup.exported_surfaces.clone()))
        })
    }
}

pub type HeadlessBackend = VulkanBackend<HeadlessPresentation>;

impl HeadlessBackend {
    #[must_use]
    pub fn with_surfaces(registered: Arc<Store>) -> Self {
        Self::without_streams(HeadlessPresentation::with_surfaces(), registered)
    }

    #[must_use]
    pub fn without_surfaces(registered: Arc<Store>) -> Self {
        Self::without_streams(HeadlessPresentation::without_surfaces(), registered)
    }
}

impl<P: PresentationBackend + Send + 'static, S: StreamBackend + 'static> Backend
    for VulkanBackend<P, S>
{
    type Surface = VulkanWindow;
    type Streams = S;

    fn shows_scene(&self) -> bool {
        self.scene.is_some()
    }
}

impl<C: SurfaceControl, P: PresentationBackend + Send + 'static, S: RendererStreams>
    RendererBackend<C> for VulkanBackend<P, S>
{
    type Renderer = RendererState<C, S>;
    type StartError = StartError<S::Error>;

    fn start(
        &self,
        setup: &RendererSetup,
        start: RendererStart,
    ) -> Result<RendererState<C, S>, StartError<S::Error>> {
        RendererState::with_streams(
            &self.presentation,
            &self.registered,
            setup,
            start,
            self.scene.as_ref(),
            |gpu| (self.streams)(gpu, setup),
        )
    }

    fn start_error_is_device_lost(&self, error: &StartError<S::Error>) -> bool {
        error.is_device_lost()
    }
}

#[cfg(test)]
mod tests;
