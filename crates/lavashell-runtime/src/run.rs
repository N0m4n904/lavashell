// SPDX-License-Identifier: GPL-3.0-only

use crate::app::App;
use crate::clipboard::ClipboardTransfers;
use crate::controls_actor::PlatformControlsError;
use crate::drag::Drags;
use crate::hosted_views::HostedViews;
use crate::input::InputFilter;
use crate::keyed_windows::KeyedWindows;
use crate::layer_surface::LayerSurface;
use crate::layers::{Layer, LayersPerOutput};
use crate::observers::Observers;
use crate::platform_facts::FactsInbox;
use crate::renderer_actor::PlatformRendererError;
use crate::renderer_choices::RendererChoices;
use crate::run_end::RunEnd;
use crate::session_lock::LockConfiguration;
use crate::view_actions::ActionQueue;
use crate::view_actor::ViewError;
use crate::view_messages::ViewMessages;
use crate::watches::Watches;
use crate::window::Window;
use crate::{drive, logging, registry, scene_pipeline};
use lavashell_actor::{JoinError, SpawnError, TimedEventLoop};
use lavashell_core::platform::PlatformFacts;
use lavashell_core::preferences::PreferenceOverrides;
use lavashell_core::view::View;
use lavashell_error_chain::next_step::{NamesNextStep, NextStep};
use lavashell_platform::{Capability, EventLoopPlatform, ExportedSurfaceQueue, RenderedPlatform};
use lavashell_renderer::SystemFonts;
use lavashell_store::Store;
use std::collections::BTreeSet;
#[cfg(unix)]
use std::convert;
use std::fmt;
#[cfg(unix)]
use std::io;
use std::rc::Rc;
use std::sync::Arc;

pub(crate) enum SurfaceSetup {
    Window(Window, Box<View>),
    Panel(Layer),
}

pub(crate) struct RuntimeSetup {
    pub platform: PlatformFacts,
    pub surfaces: Vec<SurfaceSetup>,
    pub keyed_windows: KeyedWindows,
    pub layers_per_output: Option<LayersPerOutput>,
    pub session_lock: Option<LockConfiguration>,
    pub renderer: RendererChoices,
    pub run_end: RunEnd,
    pub preference_overrides: PreferenceOverrides,
    pub input_filter: Option<InputFilter>,
    pub observers: Observers,
    pub watches: Watches,
    pub clipboard: ClipboardTransfers,
    pub action_queue: ActionQueue,
    pub messages: ViewMessages,
    pub facts: FactsInbox,
    pub drags: Drags,
    pub hosted: HostedViews,
    pub exported_surfaces: Option<ExportedSurfaceQueue>,
}

impl RuntimeSetup {
    pub fn panels(&self) -> impl Iterator<Item = &LayerSurface> {
        self.surfaces.iter().filter_map(|surface| match surface {
            SurfaceSetup::Panel(layer) => Some(layer.surface()),
            SurfaceSetup::Window(..) => None,
        })
    }

    pub fn provide_platform(&mut self, platform: PlatformFacts) {
        for surface in &self.surfaces {
            if let SurfaceSetup::Window(_, view) = surface {
                view.provide_platform(platform.clone());
            }
        }
        self.hosted.provide_platform(&platform);
        self.platform = platform;
    }

    pub fn provide_sent_platform(&mut self) {
        if let Some(platform) = self.facts.take_latest() {
            self.provide_platform(platform);
        }
    }

    pub fn has_surfaces(&self) -> bool {
        !self.surfaces.is_empty()
            || !self.keyed_windows.is_empty()
            || self.layers_per_output.is_some()
            || self.session_lock.is_some()
    }
}

#[derive(thiserror::Error)]
pub enum RunError<P: RenderedPlatform> {
    #[error("the app has not added a window, a layer or a session lock")]
    NoSurfaces,
    #[error("the platform does not support what the app uses: {}", registry::Listed(.0))]
    Unsupported(BTreeSet<Capability>),
    #[error(transparent)]
    Platform(P::Error),
    #[cfg(unix)]
    #[error("the thread of the platform could not be started")]
    SpawnPlatform(#[source] io::Error),
    #[cfg(unix)]
    #[error("the thread of the platform panicked")]
    PlatformPanicked,
    #[error("the renderer could not start")]
    StartRenderer(#[source] SpawnError<PlatformRendererError<P>>),
    #[error("the renderer failed")]
    RunRenderer(#[source] JoinError<PlatformRendererError<P>>),
    #[error("the surface controls kept without a renderer could not start")]
    StartControls(#[source] SpawnError<PlatformControlsError<P>>),
    #[error("the surface controls kept without a renderer failed")]
    RunControls(#[source] JoinError<PlatformControlsError<P>>),
    #[error("the fonts of the app could not be registered")]
    RegisterFonts(#[source] lavashell_renderer::FontRegistrationError),
    #[error("the shaper that measures text for the views could not be created")]
    CreateShaper(#[source] lavashell_renderer::Error),
    #[error("the choreographer or the scene builder failed")]
    SceneFailed(#[source] Arc<scene_pipeline::Error>),
    #[error(transparent)]
    View(#[from] ViewError),
}

impl<P: RenderedPlatform> fmt::Debug for RunError<P> {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        let (name, field): (&str, Option<&dyn fmt::Debug>) = match self {
            Self::NoSurfaces => ("NoSurfaces", None),
            Self::Unsupported(missing) => ("Unsupported", Some(missing)),
            Self::Platform(error) => ("Platform", Some(error)),
            #[cfg(unix)]
            Self::SpawnPlatform(error) => ("SpawnPlatform", Some(error)),
            #[cfg(unix)]
            Self::PlatformPanicked => ("PlatformPanicked", None),
            Self::StartRenderer(error) => ("StartRenderer", Some(error)),
            Self::RunRenderer(error) => ("RunRenderer", Some(error)),
            Self::StartControls(error) => ("StartControls", Some(error)),
            Self::RunControls(error) => ("RunControls", Some(error)),
            Self::RegisterFonts(error) => ("RegisterFonts", Some(error)),
            Self::CreateShaper(error) => ("CreateShaper", Some(error)),
            Self::SceneFailed(error) => ("SceneFailed", Some(error)),
            Self::View(error) => ("View", Some(error)),
        };
        (field.into_iter())
            .fold(&mut formatter.debug_tuple(name), |tuple, field| {
                tuple.field(field)
            })
            .finish()
    }
}

impl<P: RenderedPlatform> NamesNextStep for RunError<P>
where
    P::Error: NamesNextStep,
    PlatformRendererError<P>: NamesNextStep,
    PlatformControlsError<P>: NamesNextStep,
{
    fn next_step(&self) -> NextStep {
        match self {
            Self::Unsupported(_) => NextStep::UseSupportingPlatform,
            Self::Platform(error) => error.next_step(),
            #[cfg(unix)]
            Self::SpawnPlatform(_)
            | Self::StartRenderer(SpawnError::Thread(_))
            | Self::StartControls(SpawnError::Thread(_)) => NextStep::FreeSystemResources,
            Self::StartRenderer(SpawnError::Start(error))
            | Self::RunRenderer(JoinError::Failed(error)) => error.next_step(),
            Self::StartControls(SpawnError::Start(error))
            | Self::RunControls(JoinError::Failed(error)) => error.next_step(),
            Self::CreateShaper(error) => error.next_step(),
            Self::RegisterFonts(error) => error.next_step(),
            Self::SceneFailed(error) => error.next_step(),
            Self::View(error) => error.next_step(),
            Self::NoSurfaces => NextStep::ReportTheFailure,
            #[cfg(unix)]
            Self::PlatformPanicked
            | Self::StartRenderer(SpawnError::Panicked)
            | Self::RunRenderer(JoinError::Panicked)
            | Self::StartControls(SpawnError::Panicked)
            | Self::RunControls(JoinError::Panicked) => NextStep::ReportTheFailure,
        }
    }
}

#[cfg(unix)]
pub fn run<P: RenderedPlatform>(
    app: App,
    registered: Store,
    platform_setup: impl FnOnce(Store) -> P::Setup,
) -> Result<(), RunError<P>> {
    run_with_backend::<P>(app, registered, platform_setup, convert::identity)
}

#[cfg(unix)]
pub fn run_with_backend<P: RenderedPlatform>(
    app: App,
    registered: Store,
    platform_setup: impl FnOnce(Store) -> P::Setup,
    configure_backend: impl FnOnce(P::Backend) -> P::Backend,
) -> Result<(), RunError<P>> {
    let prepared = PreparedRun::of(app, registered)?;
    drive::threads::drive::<P>(
        prepared.setup,
        prepared.system_fonts,
        platform_setup(prepared.registered),
        configure_backend,
    )
}

pub fn run_on_event_loop<P: RenderedPlatform + EventLoopPlatform>(
    app: App,
    registered: Store,
    platform_setup: impl FnOnce(Store) -> P::Setup,
    event_loop: &Rc<dyn TimedEventLoop>,
    ended: impl FnOnce(Result<(), RunError<P>>) + 'static,
) {
    match PreparedRun::of::<P>(app, registered) {
        Ok(prepared) => prepared.run_on_event_loop(platform_setup, event_loop, ended),
        Err(error) => ended(Err(error)),
    }
}

pub struct PreparedRun {
    setup: RuntimeSetup,
    system_fonts: SystemFonts,
    registered: Store,
}

impl PreparedRun {
    pub fn of<P: RenderedPlatform>(app: App, mut registered: Store) -> Result<Self, RunError<P>> {
        logging::install_default_logger();
        app.register_shaders(&mut registered);
        let setup = app.into_setup();
        if !setup.has_surfaces() {
            return Err(RunError::NoSurfaces);
        }
        Ok(Self {
            setup,
            system_fonts: SystemFonts::registered_in(&registered),
            registered,
        })
    }

    #[cfg(target_arch = "wasm32")]
    #[must_use]
    pub const fn registered(&self) -> &Store {
        &self.registered
    }

    pub fn run_on_event_loop<P: RenderedPlatform + EventLoopPlatform>(
        self,
        platform_setup: impl FnOnce(Store) -> P::Setup,
        event_loop: &Rc<dyn TimedEventLoop>,
        ended: impl FnOnce(Result<(), RunError<P>>) + 'static,
    ) {
        drive::event_loop::drive::<P>(
            self.setup,
            self.system_fonts,
            platform_setup(self.registered),
            event_loop,
            Box::new(ended),
        );
    }
}

#[cfg(test)]
mod tests;
