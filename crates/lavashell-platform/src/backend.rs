// SPDX-License-Identifier: GPL-3.0-only
use crate::{CacheOutlets, CacheStorage, ExportedSurfaceQueue, SurfaceControl, SurfaceRenderer};
use lavashell_actor::Outlet;
use lavashell_renderer::text::TextConfiguration;
use lavashell_renderer::{DamageMode, Fonts, FrameTiming, PacketCaching, Painter};
use lavashell_store::Store;

pub trait Backend: Send + 'static {
    type Surface: Send + 'static;
    type Streams: 'static;

    fn shows_scene(&self) -> bool;
}

pub trait RendererBackend<C: SurfaceControl>: Backend {
    type Renderer: SurfaceRenderer<C, Self::Surface, Self::Streams>;
    type StartError: std::error::Error + Send + 'static;

    fn start(
        &self,
        setup: &RendererSetup,
        start: RendererStart,
    ) -> Result<Self::Renderer, Self::StartError>;

    fn start_error_is_device_lost(&self, error: &Self::StartError) -> bool;
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RendererStart {
    Initial,
    ReplacingALostDevice,
}

pub trait HeadlessRendererBackend: Backend + Sized {
    fn create(registered: Store) -> Option<Self>;

    fn create_surface() -> Self::Surface;
}

pub struct RendererSetup {
    pub fonts: Fonts,
    pub text: TextConfiguration,
    pub frame_timing: FrameTiming,
    pub damage: DamageMode,
    pub packet_caching: PacketCaching,
    pub cache_store: Option<CacheStorage>,
    pub cache_writers: CacheOutlets,
    pub exported_surfaces: Option<ExportedSurfaceQueue>,
    pub gpu_progress: Option<Outlet<()>>,
}

impl RendererSetup {
    pub fn painter(&self, registered: &Store) -> Result<Painter, lavashell_renderer::Error> {
        let mut painter = Painter::new(registered, &self.fonts, self.text)?;
        painter.time_gpu_frames(self.frame_timing);
        painter.set_packet_caching(self.packet_caching);
        Ok(painter)
    }
}
