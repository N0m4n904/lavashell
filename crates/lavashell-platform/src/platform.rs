// SPDX-License-Identifier: GPL-3.0-only
use crate::{
    Attach, Backend, Capability, FrameWorkHints, OutputId, PlatformEvent, PlatformRequest,
    RendererBackend, StreamTask, SurfaceControl, TimingEvent,
};
use lavashell_actor::{Clock, Outlet, Receiver};
use lavashell_core::surface::SurfaceId;
use std::collections::BTreeSet;
use std::sync::Arc;

pub trait Platform: Sized + Send + 'static {
    type Setup;
    type Error: std::error::Error + Send + 'static;
    type Backend: Backend;
    type Control: SurfaceControl;

    fn connect(setup: Self::Setup) -> Result<Connection<Self>, Self::Error>;

    fn capabilities(&self) -> BTreeSet<Capability>;

    fn frame_work_hints(&self) -> Option<Arc<dyn FrameWorkHints>>;

    fn serve(self, links: PlatformLinks<Self::Control, Self::Backend>) -> Result<(), Self::Error>;
}

pub trait RenderedPlatform:
    Platform<Backend: RendererBackend<<Self as Platform>::Control>>
{
}

impl<P> RenderedPlatform for P where P: Platform<Backend: RendererBackend<<P as Platform>::Control>> {}

pub struct Connection<P: Platform> {
    pub platform: P,
    pub backend: Option<P::Backend>,
    pub host: HostFacts,
    pub clock: Arc<dyn Clock>,
}

impl<P: Platform> Connection<P> {
    #[must_use]
    pub fn map_platform<Q: Platform<Backend = P::Backend>>(
        self,
        wrap: impl FnOnce(P) -> Q,
    ) -> Connection<Q> {
        Connection {
            platform: wrap(self.platform),
            backend: self.backend,
            host: self.host,
            clock: self.clock,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HostFacts {
    pub outputs: Vec<OutputId>,
    pub reports_presentation: bool,
}

pub struct PlatformLinks<C: SurfaceControl, B: Backend> {
    pub reports: Reports<C, B>,
    pub requests: Receiver<PlatformRequest>,
}

pub struct Reports<C: SurfaceControl, B: Backend> {
    pub view: Outlet<PlatformEvent>,
    pub scheduler: Outlet<TimingEvent>,
    pub renderer: Outlet<SurfaceAttachment<C, B::Surface>>,
    pub streams: Outlet<StreamTask<B::Streams>>,
    pub clock: Arc<dyn Clock>,
}

impl<C: SurfaceControl, B: Backend> Clone for Reports<C, B> {
    fn clone(&self) -> Self {
        Self {
            view: self.view.clone(),
            scheduler: self.scheduler.clone(),
            renderer: self.renderer.clone(),
            streams: self.streams.clone(),
            clock: Arc::clone(&self.clock),
        }
    }
}

impl<C: SurfaceControl, B: Backend> Reports<C, B> {
    pub fn report(&self, event: impl Into<PlatformEvent>) {
        let _stopped_view_ends_the_run = self.view.push(event.into());
    }

    pub fn time(&self, event: TimingEvent) {
        let _stopped_scheduler_ends_the_run = self.scheduler.push(event);
    }

    pub fn attach(&self, attachment: SurfaceAttachment<C, B::Surface>) {
        let _stopped_renderer_ends_the_run = self.renderer.push(attachment);
    }
}

pub enum SurfaceAttachment<C: SurfaceControl, W> {
    Attach(Box<Attach<C, W>>),
    Control {
        surface: SurfaceId,
        message: C::Message,
    },
    Detach(SurfaceId),
}
