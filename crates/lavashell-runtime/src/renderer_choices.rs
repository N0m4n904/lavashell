// SPDX-License-Identifier: GPL-3.0-only
use lavashell_platform::{CacheOutlets, CacheStorage, ExportedSurfaceQueue, RendererSetup};
use lavashell_renderer::text::TextConfiguration;
use lavashell_renderer::{
    DamageMode, FontRegistrationError, Fonts, FrameTiming, PacketCaching, SystemFonts,
    create_unregistered_fonts,
};

pub(crate) type FontRegistration =
    Box<dyn FnOnce(Fonts) -> Result<Fonts, FontRegistrationError> + Send>;

pub(crate) struct RendererChoices {
    pub text: TextConfiguration,
    pub frame_timing: FrameTiming,
    pub damage: DamageMode,
    pub packet_caching: PacketCaching,
    pub cache_store: Option<CacheStorage>,
    pub register_fonts: FontRegistration,
}

impl RendererChoices {
    pub fn new() -> Self {
        Self {
            text: TextConfiguration::QUARTER_PIXEL,
            frame_timing: FrameTiming::Off,
            damage: DamageMode::Tracked,
            packet_caching: PacketCaching::Enabled,
            cache_store: None,
            register_fonts: Box::new(Ok),
        }
    }

    pub fn into_setup(
        self,
        system_fonts: SystemFonts,
        exported_surfaces: Option<ExportedSurfaceQueue>,
    ) -> Result<RendererSetup, FontRegistrationError> {
        Ok(RendererSetup {
            fonts: (self.register_fonts)(create_unregistered_fonts(system_fonts))?,
            text: self.text,
            frame_timing: self.frame_timing,
            damage: self.damage,
            packet_caching: self.packet_caching,
            cache_store: self.cache_store,
            cache_writers: CacheOutlets::default(),
            exported_surfaces,
            gpu_progress: None,
        })
    }
}
