// SPDX-License-Identifier: GPL-3.0-only
mod drawn_pipelines;
mod error;
mod pipeline_cache;
mod present;
mod scene_source;
mod shader_calibration;
mod targets;
#[cfg(test)]
mod tests;

pub use error::{CommitError, DrawError, FrameError, StartError, StateError};

use crate::vulkan::{
    ForeignImport, PresentationBackend, PresentingBackend, SceneSource, VulkanRenderer,
};
use crate::{NoStreams, RendererStreams, VulkanWindow};
use drawn_pipelines::{PersistedDrawnPipelines, StoredDrawnPipelines};
use lavashell_actor::{Closed, Outlet};
use lavashell_core::prelude::{OutputInfo, OutputRequest, ScaledViewport, SceneSnapshot};
use lavashell_core::surface::{SurfaceId, SurfaceState};
use lavashell_draw::{PathData, select_backend};
use lavashell_platform::{
    Attach, AttachError, CacheEntry, CacheError, CacheOutlet, CommitOutcome, Drawn,
    ExportedSurfaceService, PresentFrame, Reattach, RendererSetup, RendererStart, ShutdownProgress,
    StreamTask, SurfaceContents, SurfaceControl, SurfaceRenderer,
};
use lavashell_renderer::{DamageMode, Painter, StreamBackend};
use lavashell_store::Store;
use lavashell_vulkan::{OfferedDevice, OfferedDrawnPipelines, OfferedShaderCalibration};
use pipeline_cache::StoredPipelineCache;
use present::FrameInputs;
use scene_source::SceneImages;
use shader_calibration::{PersistedShaderCalibration, StoredShaderCalibration, shader_probes};
use std::collections::BTreeMap;
use std::mem;
use std::sync::Arc;
use std::time::Duration;
use targets::AttachedSurface;

pub type SceneSetup = Box<dyn Fn() -> Box<dyn SceneSource> + Send>;

pub struct RendererState<C: SurfaceControl, S = NoStreams> {
    painter: Painter,
    backend: Box<PresentingBackend>,
    surfaces: BTreeMap<SurfaceId, AttachedSurface<C>>,
    scene: Option<SceneImages>,
    streams: S,
    shader_calibration: Option<PersistedShaderCalibration>,
    drawn_pipelines: Option<PersistedDrawnPipelines>,
    progress_wake: Option<Outlet<()>>,
    gpu: VulkanRenderer,
    damage: DamageMode,
}

impl<C: SurfaceControl> RendererState<C> {
    pub fn new(
        backend: &impl PresentationBackend,
        registered: &Store,
        setup: &RendererSetup,
    ) -> Result<Self, StateError> {
        Self::with_streams(
            backend,
            registered,
            setup,
            RendererStart::Initial,
            None,
            |_| Ok(NoStreams::default()),
        )
        .map_err(StartError::into_state)
    }
}

impl<C: SurfaceControl, S: StreamBackend<Gpu = VulkanRenderer, Import = ForeignImport>>
    RendererState<C, S>
{
    pub fn with_streams(
        backend: &impl PresentationBackend,
        registered: &Store,
        setup: &RendererSetup,
        start: RendererStart,
        scene: Option<&SceneSetup>,
        streams: impl FnOnce(&VulkanRenderer) -> Result<S, S::Error>,
    ) -> Result<Self, StartError<S::Error>> {
        let gpu =
            VulkanRenderer::new_with_progress(backend, registered, setup.gpu_progress.clone())
                .map_err(StateError::CreateRenderer)?;
        let mut painter = setup
            .painter(registered)
            .map_err(StateError::CreatePainter)?;
        let mut offered = Store::default();
        offered.layer(|layer: &mut OfferedDevice| layer.offer(Arc::clone(gpu.device())));
        let calibration = StoredShaderCalibration::load(setup);
        offered.layer(|layer: &mut OfferedShaderCalibration| {
            if let Some(loaded) = &calibration {
                loaded.stored.offer(layer);
            }
            layer.set_probes(shader_probes(start));
        });
        let drawn_manifest = StoredDrawnPipelines::load(setup);
        if let Some(loaded) = &drawn_manifest {
            offered.layer(|layer: &mut OfferedDrawnPipelines| loaded.stored.offer(layer));
        }
        if let Some(loaded) = StoredPipelineCache::load(setup) {
            loaded.stored.offer(loaded.writer, &mut offered);
        }
        let selected = select_backend::<PresentingBackend>(registered, &offered)
            .map_err(StateError::SelectDrawBackend)?;
        let shader_calibration = (calibration.zip(offered.get::<OfferedShaderCalibration>()))
            .and_then(|(loaded, offered)| loaded.stored.open(offered, loaded.writer));
        let drawn_pipelines = (drawn_manifest.zip(offered.get::<OfferedDrawnPipelines>()))
            .and_then(|(loaded, offered)| loaded.stored.open(offered, loaded.writer));
        painter.time_passes_on(selected.value.pass_timing());
        let streams = streams(&gpu).map_err(StartError::Streams)?;
        Ok(Self {
            painter,
            backend: selected.value,
            surfaces: BTreeMap::new(),
            scene: scene.map(|make| SceneImages::new(make())),
            streams,
            shader_calibration,
            drawn_pipelines,
            progress_wake: setup.gpu_progress.clone(),
            gpu,
            damage: setup.damage,
        })
    }

    #[must_use]
    pub fn control(&self, surface: SurfaceId) -> Option<&C> {
        self.surfaces
            .get(&surface)
            .map(|attached| &attached.control)
    }

    pub fn request_output(
        &mut self,
        surface: SurfaceId,
        request: OutputRequest,
    ) -> Result<(), StateError> {
        (attached_mut(&mut self.surfaces, surface)?.target).request_output(request);
        Ok(())
    }

    #[must_use]
    pub fn output(&self, surface: SurfaceId) -> Option<OutputInfo> {
        (self.surfaces.get(&surface)).and_then(|attached| attached.target.output())
    }

    #[must_use]
    pub fn device_name(&self) -> &str {
        &self.gpu.device_name
    }

    #[must_use]
    pub fn supports_presentation_time(&self) -> bool {
        self.gpu.supports_presentation_time()
    }

    fn scene_frames_in_flight(&self) -> Option<usize> {
        (self.surfaces.values())
            .filter_map(|attached| attached.target.frames_in_flight())
            .min()
    }
}

impl<C: SurfaceControl, S: RendererStreams> SurfaceRenderer<C, VulkanWindow, S>
    for RendererState<C, S>
{
    type Error = StateError;
    type DrawError = DrawError<C::Error, S::Error>;
    type CommitError = CommitError<C::Error>;
    type CarriedStreams = S::Carried;

    fn attach(
        &mut self,
        attach: Attach<C, VulkanWindow>,
    ) -> Result<(), Box<AttachError<StateError, C, VulkanWindow>>> {
        if self.surfaces.contains_key(&attach.surface) {
            let surface = attach.surface;
            return Err(AttachError::boxed(
                StateError::AttachedTwice(surface),
                attach,
            ));
        }
        let mut target = match (self.gpu).surface_target(Arc::clone(&attach.window), attach.alpha) {
            Ok(target) => target,
            Err(error) => {
                return Err(AttachError::boxed(StateError::CreateTarget(error), attach));
            }
        };
        target.request_output(attach.output);
        if let Some(metadata) = attach.hdr_metadata
            && let Err(error) = target.hdr_metadata(metadata)
        {
            return Err(AttachError::boxed(
                StateError::SetHdrMetadata(error),
                attach,
            ));
        }
        let Attach {
            surface,
            window,
            control,
            ..
        } = attach;
        drop(self.surfaces.insert(
            surface,
            AttachedSurface::new(window, target, control, self.damage),
        ));
        Ok(())
    }

    fn into_reattachments(mut self) -> Vec<Reattach<C, VulkanWindow>> {
        (mem::take(&mut self.surfaces).into_iter())
            .map(|(surface, attached)| attached.into_reattach(surface))
            .collect()
    }

    fn take_streams(&mut self) -> S::Carried {
        self.streams.take_streams()
    }

    fn adopt_streams(&mut self, streams: S::Carried) {
        self.streams.adopt_streams(streams);
    }

    fn retire(&mut self, surface: SurfaceId) -> Option<C> {
        self.painter.forget_surface(surface);
        let attached = self.surfaces.remove(&surface)?;
        if let Some(drawn) = attached.target.drawn_key() {
            self.backend.retire(drawn);
        }
        self.gpu.retire_target(surface, attached.target);
        Some(attached.control)
    }

    fn retire_completed(&mut self) -> Vec<SurfaceId> {
        self.gpu.retire_completed()
    }

    fn retiring_surfaces(&self) -> Vec<SurfaceId> {
        self.gpu.retiring_surfaces()
    }

    fn begin_shutdown(&mut self) -> ShutdownProgress {
        let mut retired = Vec::new();
        self.scene = None;
        for (surface, attached) in mem::take(&mut self.surfaces) {
            self.painter.forget_surface(surface);
            if let Some(drawn) = attached.target.drawn_key() {
                self.backend.retire(drawn);
            }
            self.gpu.retire_target(surface, attached.target);
            if !self.gpu.retiring_surfaces().contains(&surface) {
                retired.push(surface);
            }
            drop(attached.control);
            drop(attached.window);
        }
        self.painter.retire_gpu_resources();
        let wake = shutdown_wake(self.progress_wake.as_ref());
        self.backend.begin_shutdown(wake);
        self.gpu.begin_shutdown();
        let progress = self.poll_shutdown();
        for surface in progress.retired {
            if !retired.contains(&surface) {
                retired.push(surface);
            }
        }
        ShutdownProgress {
            retired,
            finished: progress.finished,
        }
    }

    fn poll_shutdown(&mut self) -> ShutdownProgress {
        let backend_done = self.backend.poll_shutdown();
        if let Some(calibration) = &self.shader_calibration {
            calibration.flush();
        }
        if let Some(drawn_pipelines) = &self.drawn_pipelines {
            drawn_pipelines.flush();
        }
        let wake = shutdown_wake(self.progress_wake.as_ref());
        let (retired, finished) = self.gpu.poll_shutdown(backend_done, &wake);
        ShutdownProgress { retired, finished }
    }

    fn control_mut(&mut self, surface: SurfaceId) -> Option<&mut C> {
        (self.surfaces.get_mut(&surface)).map(|attached| &mut attached.control)
    }

    fn set_outline(
        &mut self,
        surface: SurfaceId,
        outline: Option<PathData>,
    ) -> Result<(), StateError> {
        attached_mut(&mut self.surfaces, surface)?
            .paint
            .set_outline(outline);
        Ok(())
    }

    fn run_on_streams(&mut self, task: StreamTask<S>) {
        task(&mut self.streams, &self.painter);
        self.gpu.poll_retired();
    }

    fn service_exported_surfaces(&mut self) -> ExportedSurfaceService {
        self.streams.service_exported_surfaces()
    }

    fn scene_deadline(&self) -> Option<Duration> {
        self.scene.as_ref().and_then(SceneImages::wake)
    }

    fn advance_scene(
        &mut self,
        scaled_viewport: ScaledViewport,
        now: Duration,
    ) -> Result<(), StateError> {
        let frames_in_flight = self.scene_frames_in_flight();
        match &mut self.scene {
            Some(scene) => scene.tick(&mut self.gpu, now, scaled_viewport, frames_in_flight),
            None => Ok(()),
        }
    }

    fn draw(
        &mut self,
        surface: SurfaceId,
        frame: PresentFrame<'_>,
        snapshot: &SceneSnapshot,
    ) -> Result<Drawn, DrawError<C::Error, S::Error>> {
        self.advance_scene(frame.scaled_viewport, frame.time.now)?;
        let shown_scene = self.scene.as_ref().and_then(SceneImages::shown);
        let Self {
            painter,
            backend,
            surfaces,
            gpu,
            streams,
            shader_calibration,
            drawn_pipelines,
            ..
        } = self;
        let attached = attached_mut(surfaces, surface)?;
        attached.prepare(&frame)?;
        let inputs = FrameInputs {
            surface,
            frame,
            snapshot,
            scene: shown_scene.as_ref(),
        };
        let shown = snapshot.at(frame.time.presentation);
        let (drawn, streams) = streams.draw(gpu, painter, shown, |device| {
            attached.present(device, backend.as_mut(), inputs)
        });
        if let Some(calibration) = shader_calibration {
            calibration.flush();
        }
        if let Some(drawn_pipelines) = drawn_pipelines {
            drawn_pipelines.flush();
        }
        DrawError::combine(drawn, streams)
    }

    fn contents(
        &self,
        surface: SurfaceId,
        scaled_viewport: ScaledViewport,
    ) -> Result<SurfaceContents, StateError> {
        let attached = attached(&self.surfaces, surface)?;
        let size = (scaled_viewport.buffer_size()).map_err(StateError::BufferSize)?;
        (attached.target.contents(size, &*self.backend)).map_err(StateError::ReadContents)
    }

    fn commit_state(
        &mut self,
        surface: SurfaceId,
        state: &SurfaceState,
    ) -> Result<CommitOutcome, CommitError<C::Error>> {
        let attached = attached_mut(&mut self.surfaces, surface)?;
        (attached.control.commit_state(state)).map_err(CommitError::Control)
    }

    fn device_lost(&self) -> bool {
        self.gpu.is_lost()
    }

    fn has_finished_a_frame(&self) -> bool {
        self.gpu.has_finished_a_frame()
    }
}

impl<C: SurfaceControl, S> Drop for RendererState<C, S> {
    fn drop(&mut self) {
        self.painter.retire_gpu_resources();
    }
}

struct LoadedCache<T> {
    stored: T,
    writer: Option<Outlet<Vec<u8>>>,
}

fn load_cache_entry<T>(
    setup: &RendererSetup,
    entry: CacheEntry,
    on_error: impl FnOnce(&CacheError),
    wrap: impl FnOnce(Option<Vec<u8>>) -> T,
) -> Option<LoadedCache<T>> {
    let outlet = setup.cache_writers.get(entry);
    let slot = setup.cache_store.as_ref().map(|store| store.slot(entry));
    if outlet.is_none() && slot.is_none() {
        return None;
    }
    let bytes = if let Some(outlet) = outlet {
        outlet.latest_bytes()
    } else {
        slot.and_then(|slot| match slot.read() {
            Ok(bytes) => bytes,
            Err(failure) => {
                on_error(&failure);
                None
            }
        })
    };
    Some(LoadedCache {
        stored: wrap(bytes),
        writer: outlet.map(CacheOutlet::writer),
    })
}

fn shutdown_wake(progress: Option<&Outlet<()>>) -> Arc<dyn Fn() + Send + Sync> {
    match progress.cloned() {
        Some(outlet) => Arc::new(move || {
            if let Err(Closed) = outlet.push(()) {
                log::debug!("the renderer inbox closed before a shutdown wake arrived");
            }
        }),
        None => Arc::new(|| {}),
    }
}

fn attached<C>(
    surfaces: &BTreeMap<SurfaceId, AttachedSurface<C>>,
    surface: SurfaceId,
) -> Result<&AttachedSurface<C>, StateError> {
    surfaces
        .get(&surface)
        .ok_or(StateError::UnknownSurface(surface))
}

fn attached_mut<C>(
    surfaces: &mut BTreeMap<SurfaceId, AttachedSurface<C>>,
    surface: SurfaceId,
) -> Result<&mut AttachedSurface<C>, StateError> {
    surfaces
        .get_mut(&surface)
        .ok_or(StateError::UnknownSurface(surface))
}
