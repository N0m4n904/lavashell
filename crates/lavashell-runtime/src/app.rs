// SPDX-License-Identifier: GPL-3.0-only
use crate::clipboard::{Clipboard, ClipboardTransfers};
use crate::drag::{DragGesture, DragRequest, Drags, DropEvent};
use crate::frame_report::FrameReport;
use crate::hosted_views::HostedViews;
use crate::keyed_windows::KeyedWindows;
use crate::layer_surface::LayerSurface;
use crate::layers::{Layer, LayersPerOutput};
use crate::observers::{HostKey, KeyboardFocus, Observers};
use crate::platform_facts::{FactsInbox, FactsSender};
use crate::renderer_choices::RendererChoices;
use crate::run::{RuntimeSetup, SurfaceSetup};
use crate::run_end::RunEnd;
use crate::session_lock::{LockConfiguration, SessionLock};
use crate::view_actions::{ActionQueue, ViewActions};
use crate::view_definition::ViewDefinition;
use crate::view_messages::{MessageSender, ViewMessages};
use crate::watches::Watches;
use crate::window::Window;
use lavashell_core::effects::{ShaderFillId, SourceFilterId};
use lavashell_core::frame::FrameTime;
use lavashell_core::geometry::Size;
use lavashell_core::geometry::Viewport;
use lavashell_core::output::{MonitorInfo, OutputInfo};
use lavashell_core::platform::PlatformFacts;
use lavashell_core::preferences::PreferenceOverrides;
use lavashell_core::reactive::State;
use lavashell_core::surface::SurfaceId;
use lavashell_core::transfer::{DragEvent, DropAcceptance};
use lavashell_core::ui::Ui;
use lavashell_core::view::{ComponentFailure, InputEvent, View};
use lavashell_draw::{Program, ProgramError, ReadsCoverage, ReadsLayer};
use lavashell_platform::{CacheStorage, CacheStore};
use lavashell_renderer::{
    DamageMode, FontRegistrationError, Fonts, FrameTiming, PacketCaching, Shaders,
};
use lavashell_store::Store;
use std::collections::BTreeSet;
use std::time::Duration;

mod error;

pub use error::SetupError;

pub struct App {
    setup: RuntimeSetup,
    shaders: Shaders,
}

impl Default for App {
    fn default() -> Self {
        Self::new()
    }
}

impl App {
    #[must_use]
    pub fn input_filter(
        mut self,
        filter: impl FnMut(SurfaceId, InputEvent) -> Option<InputEvent> + 'static,
    ) -> Self {
        self.setup.input_filter = Some(Box::new(filter));
        self
    }

    pub fn session_lock<C: FnMut(&mut Ui) + 'static>(
        &mut self,
        handle: SessionLock,
        per_output: impl FnMut(State<Option<MonitorInfo>>) -> C + 'static,
    ) -> Result<(), SetupError> {
        if self.setup.session_lock.is_some() {
            return Err(SetupError::SessionLockConfigured);
        }
        self.setup.session_lock = Some(LockConfiguration::new(handle, per_output));
        Ok(())
    }

    #[must_use]
    pub fn view_actions(&self) -> ViewActions {
        self.setup.action_queue.view_actions()
    }

    #[must_use]
    pub fn on_message<M: Send + 'static>(
        &mut self,
        handler: impl FnMut(M) + 'static,
    ) -> MessageSender<M> {
        self.setup.messages.add(handler)
    }

    #[must_use]
    pub fn facts_sender(&self) -> FactsSender {
        self.setup.facts.sender()
    }

    #[must_use]
    pub fn on_drag(
        mut self,
        callback: impl FnMut(DragEvent, &mut View) -> Option<DropAcceptance> + 'static,
    ) -> Self {
        self.setup.drags.on_drag(callback);
        self
    }

    #[must_use]
    pub fn on_drop(mut self, callback: impl FnMut(DropEvent, &mut View) -> bool + 'static) -> Self {
        self.setup.drags.on_drop(callback);
        self
    }

    #[must_use]
    pub fn on_drag_source(
        mut self,
        callback: impl FnMut(DragGesture, &mut View) -> Option<DragRequest> + 'static,
    ) -> Self {
        self.setup.drags.on_drag_source(callback);
        self
    }

    #[must_use]
    pub fn text_transfers(mut self) -> Self {
        self.setup.drags.enable_text_transfers();
        self
    }

    #[must_use]
    pub fn preference_overrides(mut self, overrides: PreferenceOverrides) -> Self {
        self.setup.preference_overrides = overrides;
        self
    }

    #[must_use]
    pub fn on_keyboard(mut self, callback: impl FnMut(HostKey) -> bool + 'static) -> Self {
        self.setup.observers.key = Some(Box::new(callback));
        self
    }

    #[must_use]
    pub fn on_keyboard_focus(mut self, callback: impl FnMut(KeyboardFocus) + 'static) -> Self {
        self.setup.observers.keyboard_focus = Some(Box::new(callback));
        self
    }

    #[must_use]
    pub fn view_observer(
        mut self,
        callback: impl FnMut(SurfaceId, FrameTime, Viewport, &View) + 'static,
    ) -> Self {
        self.setup.observers.view = Some(Box::new(callback));
        self
    }

    #[must_use]
    pub fn exit_when(mut self, predicate: impl FnMut() -> bool + 'static) -> Self {
        self.setup.run_end.exit_when(predicate);
        self
    }

    #[must_use]
    pub fn damage(mut self, mode: DamageMode) -> Self {
        self.setup.renderer.damage = mode;
        self
    }

    #[must_use]
    pub fn packet_caching(mut self, caching: PacketCaching) -> Self {
        self.setup.renderer.packet_caching = caching;
        self
    }

    #[must_use]
    pub fn cache_store(mut self, store: impl CacheStore + 'static) -> Self {
        self.setup.renderer.cache_store = Some(CacheStorage::new(store));
        self
    }

    #[must_use]
    pub fn new() -> Self {
        let watches = Watches::default();
        let renderer = RendererChoices::new();
        let (hosted, exported_surfaces) = HostedViews::new();
        let setup = RuntimeSetup {
            platform: PlatformFacts::default(),
            surfaces: Vec::new(),
            keyed_windows: KeyedWindows::default(),
            layers_per_output: None,
            session_lock: None,
            renderer,
            run_end: RunEnd::default(),
            preference_overrides: PreferenceOverrides::default(),
            input_filter: None,
            observers: Observers::default(),
            clipboard: ClipboardTransfers::new(&watches),
            action_queue: ActionQueue::new(&watches),
            messages: ViewMessages::default(),
            facts: FactsInbox::default(),
            drags: Drags::new(&watches),
            hosted,
            exported_surfaces: Some(exported_surfaces),
            watches,
        };
        Self {
            setup,
            shaders: Shaders::default(),
        }
    }

    #[must_use]
    pub fn facts(mut self, platform: PlatformFacts) -> Self {
        self.setup.provide_platform(platform);
        self
    }

    #[must_use]
    pub fn fonts(
        mut self,
        register: impl FnOnce(Fonts) -> Result<Fonts, FontRegistrationError> + Send + 'static,
    ) -> Self {
        self.setup.renderer.register_fonts = Box::new(register);
        self
    }

    #[must_use]
    pub fn shader_fill<P: Program<Reads = ReadsCoverage>>(
        mut self,
        id: ShaderFillId,
        wgsl: &'static str,
        decode: fn(&[f64], Size) -> Result<P::Parameters, ProgramError>,
    ) -> Self {
        self.shaders.add_fill::<P>(id, wgsl, decode);
        self
    }

    #[must_use]
    pub fn source_filter<P: Program<Reads = ReadsLayer>>(
        mut self,
        id: SourceFilterId,
        wgsl: &'static str,
        decode: fn(&[f64]) -> Result<P::Parameters, ProgramError>,
    ) -> Self {
        self.shaders.add_source_filter::<P>(id, wgsl, decode);
        self
    }

    pub(crate) fn register_shaders(&self, registered: &mut Store) {
        self.shaders.register_into(registered);
    }

    #[must_use]
    pub fn hosted_views(&self) -> HostedViews {
        self.setup.hosted.clone()
    }

    #[must_use]
    pub fn clipboard(&self) -> Clipboard {
        self.setup.clipboard.clipboard()
    }

    #[must_use]
    pub fn exit_after(mut self, duration: Duration) -> Self {
        self.setup.run_end.exit_after(duration);
        self
    }

    #[must_use]
    pub fn on_tick(mut self, tick: impl FnMut(Duration) + 'static) -> Self {
        self.setup.observers.tick = Some(Box::new(tick));
        self
    }

    #[must_use]
    pub fn on_frame(mut self, callback: impl FnMut(FrameTime) + 'static) -> Self {
        self.setup.observers.frame = Some(Box::new(callback));
        self
    }

    #[must_use]
    pub fn frame_timing(mut self, timing: FrameTiming) -> Self {
        self.setup.renderer.frame_timing = timing;
        self
    }

    #[must_use]
    pub fn frame_observer(mut self, callback: impl FnMut(FrameReport) + 'static) -> Self {
        self.setup.observers.frame_report = Some(Box::new(callback));
        self
    }

    #[must_use]
    pub fn output_observer(
        mut self,
        observer: impl FnMut(SurfaceId, OutputInfo) + 'static,
    ) -> Self {
        self.setup.observers.output = Some(Box::new(observer));
        self
    }

    #[must_use]
    pub fn failure_observer(
        mut self,
        observer: impl FnMut(SurfaceId, ComponentFailure) + 'static,
    ) -> Self {
        self.setup.observers.failure = Some(Box::new(observer));
        self
    }

    pub fn window(
        &mut self,
        window: Window,
        compose: impl FnMut(&mut Ui) + 'static,
    ) -> Result<(), SetupError> {
        window.check_sizes()?;
        self.setup.surfaces.push(SurfaceSetup::Window(
            window,
            Box::new(View::new(self.setup.platform.clone(), compose)),
        ));
        Ok(())
    }

    pub fn windows_for<K: Ord + Clone + 'static, C: FnMut(&mut Ui) + 'static>(
        &mut self,
        keys: impl Fn() -> BTreeSet<K> + 'static,
        mut window: impl FnMut(&K) -> (Window, C) + 'static,
    ) {
        self.setup.keyed_windows.add(keys, move |key| {
            let (window, compose) = window(key);
            (window, ViewDefinition::new(compose))
        });
    }

    pub fn layer(&mut self, surface: LayerSurface, compose: impl FnMut(&mut Ui) + 'static) {
        (self.setup.surfaces).push(SurfaceSetup::Panel(Layer::new(surface, compose)));
    }

    pub fn layers_per_output(
        &mut self,
        factory: impl FnMut(State<MonitorInfo>) -> Vec<Layer> + 'static,
    ) -> Result<(), SetupError> {
        if self.setup.layers_per_output.is_some() {
            return Err(SetupError::OutputLayersConfigured);
        }
        self.setup.layers_per_output = Some(LayersPerOutput::new(factory));
        Ok(())
    }

    pub(crate) fn into_setup(self) -> RuntimeSetup {
        self.setup
    }
}

#[cfg(test)]
mod tests;
