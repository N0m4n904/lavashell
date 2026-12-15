// SPDX-License-Identifier: GPL-3.0-only
use crate::{
    Attach, AttachError, CommitOutcome, Drawn, ExportedSurfaceService, PresentFrame, Reattach,
    RendererBackend, ShutdownProgress, StreamTask, SurfaceContents, SurfaceControl,
    SurfaceRenderer,
};
use lavashell_core::geometry::ScaledViewport;
use lavashell_core::scene::tree::SceneSnapshot;
use lavashell_core::surface::{SurfaceId, SurfaceState};
use lavashell_draw::PathData;
use lavashell_error_chain::erased_failure::ErasedCause;
use lavashell_renderer::RendererFailure;
use std::collections::BTreeMap;
use std::time::Duration;

pub(super) struct ErasedRenderer<C: SurfaceControl, S, B: RendererBackend<C>, W> {
    renderer: B::Renderer,
    window: W,
    surfaces: BTreeMap<SurfaceId, S>,
}

impl<C: SurfaceControl, S, B: RendererBackend<C>, W> ErasedRenderer<C, S, B, W> {
    pub(super) fn new(renderer: B::Renderer, window: W) -> Self {
        Self {
            renderer,
            window,
            surfaces: BTreeMap::new(),
        }
    }
}

impl<C, S, B, W> SurfaceRenderer<C, S, ()> for ErasedRenderer<C, S, B, W>
where
    C: SurfaceControl,
    S: Clone,
    B: RendererBackend<C>,
    B::Renderer: SurfaceRenderer<
            C,
            B::Surface,
            B::Streams,
            Error: ErasedCause,
            DrawError: ErasedCause,
            CommitError: ErasedCause,
            CarriedStreams = (),
        >,
    W: Fn(S) -> B::Surface,
{
    type Error = RendererFailure;
    type DrawError = RendererFailure;
    type CommitError = RendererFailure;
    type CarriedStreams = ();

    fn attach(
        &mut self,
        attach: Attach<C, S>,
    ) -> Result<(), Box<AttachError<RendererFailure, C, S>>> {
        let (surface, window) = (attach.surface, attach.window.clone());
        if let Err(failed) = self.renderer.attach(attach.map_window(&self.window)) {
            return Err(AttachError::boxed(
                RendererFailure::of(failed.error),
                failed.attach.map_window(|_| window),
            ));
        }
        drop(self.surfaces.insert(surface, window));
        Ok(())
    }

    fn into_reattachments(mut self) -> Vec<Reattach<C, S>> {
        (self.renderer.into_reattachments().into_iter())
            .filter_map(|Reattach { attach, outline }| {
                let window = self.surfaces.remove(&attach.surface)?;
                let attach = attach.map_window(|_| window);
                Some(Reattach { attach, outline })
            })
            .collect()
    }

    fn take_streams(&mut self) {
        self.renderer.take_streams();
    }

    fn adopt_streams(&mut self, streams: ()) {
        self.renderer.adopt_streams(streams);
    }

    fn retire(&mut self, surface: SurfaceId) -> Option<C> {
        drop(self.surfaces.remove(&surface));
        self.renderer.retire(surface)
    }

    fn retire_completed(&mut self) -> Vec<SurfaceId> {
        self.renderer.retire_completed()
    }

    fn retiring_surfaces(&self) -> Vec<SurfaceId> {
        self.renderer.retiring_surfaces()
    }

    fn begin_shutdown(&mut self) -> ShutdownProgress {
        self.renderer.begin_shutdown()
    }

    fn poll_shutdown(&mut self) -> ShutdownProgress {
        self.renderer.poll_shutdown()
    }

    fn control_mut(&mut self, surface: SurfaceId) -> Option<&mut C> {
        self.renderer.control_mut(surface)
    }

    fn set_outline(
        &mut self,
        surface: SurfaceId,
        outline: Option<PathData>,
    ) -> Result<(), RendererFailure> {
        self.renderer
            .set_outline(surface, outline)
            .map_err(RendererFailure::of)
    }

    fn run_on_streams(&mut self, task: StreamTask<()>) {
        self.renderer.run_on_streams(Box::new(|_, painter| {
            task(&mut (), painter);
        }));
    }

    fn service_exported_surfaces(&mut self) -> ExportedSurfaceService {
        self.renderer.service_exported_surfaces()
    }

    fn scene_deadline(&self) -> Option<Duration> {
        self.renderer.scene_deadline()
    }

    fn advance_scene(
        &mut self,
        scaled_viewport: ScaledViewport,
        now: Duration,
    ) -> Result<(), RendererFailure> {
        self.renderer
            .advance_scene(scaled_viewport, now)
            .map_err(RendererFailure::of)
    }

    fn draw(
        &mut self,
        surface: SurfaceId,
        frame: PresentFrame<'_>,
        snapshot: &SceneSnapshot,
    ) -> Result<Drawn, RendererFailure> {
        self.renderer
            .draw(surface, frame, snapshot)
            .map_err(RendererFailure::of)
    }

    fn contents(
        &self,
        surface: SurfaceId,
        scaled_viewport: ScaledViewport,
    ) -> Result<SurfaceContents, RendererFailure> {
        self.renderer
            .contents(surface, scaled_viewport)
            .map_err(RendererFailure::of)
    }

    fn commit_state(
        &mut self,
        surface: SurfaceId,
        state: &SurfaceState,
    ) -> Result<CommitOutcome, RendererFailure> {
        self.renderer
            .commit_state(surface, state)
            .map_err(RendererFailure::of)
    }

    fn device_lost(&self) -> bool {
        self.renderer.device_lost()
    }

    fn has_finished_a_frame(&self) -> bool {
        self.renderer.has_finished_a_frame()
    }
}
