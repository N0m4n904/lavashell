// SPDX-License-Identifier: GPL-3.0-only
use lavashell_core::geometry::ScaledViewport;
use lavashell_core::scene::tree::SceneSnapshot;
use lavashell_core::surface::{SurfaceId, SurfaceState};
use lavashell_draw::PathData;
use lavashell_platform::{
    Attach, AttachError, Backend, CommitOutcome, Drawn, HeadlessRendererBackend, PresentFrame,
    Reattach, RendererBackend, RendererSetup, RendererStart, StreamTask, SurfaceContents,
    SurfaceControl, SurfaceRenderer,
};
use lavashell_store::Store;
use std::convert::Infallible;
use std::marker::PhantomData;
use std::time::Duration;

pub struct NoBackend<Surface = (), Streams = ()> {
    never: Infallible,
    surface_and_streams: PhantomData<fn() -> (Surface, Streams)>,
}

impl HeadlessRendererBackend for NoBackend {
    fn create(_registered: Store) -> Option<Self> {
        None
    }

    fn create_surface() {}
}

impl<Surface: Send + 'static, Streams: 'static> Backend for NoBackend<Surface, Streams> {
    type Surface = Surface;
    type Streams = Streams;

    fn shows_scene(&self) -> bool {
        match self.never {}
    }
}

impl<C: SurfaceControl, Surface: Send + 'static, Streams: 'static> RendererBackend<C>
    for NoBackend<Surface, Streams>
{
    type Renderer = Self;
    type StartError = Infallible;

    fn start(&self, _: &RendererSetup, _: RendererStart) -> Result<Self, Infallible> {
        match self.never {}
    }

    fn start_error_is_device_lost(&self, error: &Infallible) -> bool {
        match *error {}
    }
}

impl<C: SurfaceControl, Surface, Streams> SurfaceRenderer<C, Surface, Streams>
    for NoBackend<Surface, Streams>
{
    type Error = Infallible;
    type DrawError = Infallible;
    type CommitError = Infallible;
    type CarriedStreams = ();

    fn attach(
        &mut self,
        _: Attach<C, Surface>,
    ) -> Result<(), Box<AttachError<Infallible, C, Surface>>> {
        match self.never {}
    }

    fn into_reattachments(self) -> Vec<Reattach<C, Surface>> {
        match self.never {}
    }

    fn take_streams(&mut self) {
        match self.never {}
    }

    fn adopt_streams(&mut self, (): ()) {
        match self.never {}
    }

    fn retire(&mut self, _: SurfaceId) -> Option<C> {
        match self.never {}
    }

    fn control_mut(&mut self, _: SurfaceId) -> Option<&mut C> {
        match self.never {}
    }

    fn set_outline(&mut self, _: SurfaceId, _: Option<PathData>) -> Result<(), Infallible> {
        match self.never {}
    }

    fn run_on_streams(&mut self, _: StreamTask<Streams>) {
        match self.never {}
    }

    fn scene_deadline(&self) -> Option<Duration> {
        match self.never {}
    }

    fn advance_scene(&mut self, _: ScaledViewport, _: Duration) -> Result<(), Infallible> {
        match self.never {}
    }

    fn draw(
        &mut self,
        _: SurfaceId,
        _: PresentFrame<'_>,
        _: &SceneSnapshot,
    ) -> Result<Drawn, Infallible> {
        match self.never {}
    }

    fn contents(&self, _: SurfaceId, _: ScaledViewport) -> Result<SurfaceContents, Infallible> {
        match self.never {}
    }

    fn commit_state(
        &mut self,
        _: SurfaceId,
        _: &SurfaceState,
    ) -> Result<CommitOutcome, Infallible> {
        match self.never {}
    }

    fn device_lost(&self) -> bool {
        match self.never {}
    }

    fn has_finished_a_frame(&self) -> bool {
        match self.never {}
    }
}
