// SPDX-License-Identifier: GPL-3.0-only
use super::{RendererOutput, StartedRenderer};
use lavashell_core::surface::SurfaceId;
use lavashell_draw::PathData;
use lavashell_error_chain::message_chain;
use lavashell_platform::{
    Attach, ExportedSurfaceService, Reattach, RendererBackend, RendererSetup, RendererStart,
    StreamTask, SurfaceControl, SurfaceRenderer,
};
use std::iter;
use std::mem;
use std::time::Duration;

type CarriedStreams<C, B> = <StartedRenderer<C, B> as SurfaceRenderer<
    C,
    <B as lavashell_platform::Backend>::Surface,
    <B as lavashell_platform::Backend>::Streams,
>>::CarriedStreams;

type SurfaceError<C, B> = <StartedRenderer<C, B> as SurfaceRenderer<
    C,
    <B as lavashell_platform::Backend>::Surface,
    <B as lavashell_platform::Backend>::Streams,
>>::Error;

pub(super) struct Restoring<C: SurfaceControl, B: RendererBackend<C>> {
    reattach: Vec<Reattach<C, B::Surface>>,
    streams: Option<CarriedStreams<C, B>>,
    pending_streams: Vec<StreamTask<B::Streams>>,
}

impl<C: SurfaceControl, B: RendererBackend<C>> Restoring<C, B> {
    fn reattach_mut(&mut self, surface: SurfaceId) -> Option<&mut Reattach<C, B::Surface>> {
        (self.reattach.iter_mut()).find(|entry| entry.attach.surface == surface)
    }

    pub(super) fn attach(&mut self, attach: Attach<C, B::Surface>) -> Result<(), SurfaceId> {
        if self.reattach_mut(attach.surface).is_some() {
            return Err(attach.surface);
        }
        self.reattach.push(Reattach {
            attach,
            outline: None,
        });
        Ok(())
    }

    fn rollback(
        &mut self,
        mut started: StartedRenderer<C, B>,
        remaining: impl IntoIterator<Item = Reattach<C, B::Surface>>,
    ) {
        self.streams = Some(started.take_streams());
        self.reattach = started.into_reattachments();
        self.reattach.extend(remaining);
    }
}

pub(super) enum Gpu<C: SurfaceControl, B: RendererBackend<C>> {
    Ready(StartedRenderer<C, B>),
    Restoring(Restoring<C, B>),
}

impl<C: SurfaceControl, B: RendererBackend<C>> Gpu<C, B> {
    pub(super) fn device_lost(&self) -> bool {
        matches!(self, Self::Ready(state) if state.device_lost())
    }

    pub(super) fn scene_deadline(&self) -> Option<Duration> {
        match self {
            Self::Ready(state) => state.scene_deadline(),
            Self::Restoring(_) => None,
        }
    }

    pub(super) fn control_mut(&mut self, surface: SurfaceId) -> Option<&mut C> {
        match self {
            Self::Ready(state) => state.control_mut(surface),
            Self::Restoring(restoring) => restoring
                .reattach_mut(surface)
                .map(|entry| &mut entry.attach.control),
        }
    }

    pub(super) fn detach(&mut self, surface: SurfaceId) {
        match self {
            Self::Ready(state) => drop(state.retire(surface)),
            Self::Restoring(restoring) => {
                restoring
                    .reattach
                    .retain(|entry| entry.attach.surface != surface);
            }
        }
    }

    pub(super) fn set_outline(
        &mut self,
        surface: SurfaceId,
        outline: Option<PathData>,
    ) -> Result<(), SurfaceError<C, B>> {
        match self {
            Self::Ready(state) => state.set_outline(surface, outline),
            Self::Restoring(restoring) => {
                if let Some(entry) = restoring.reattach_mut(surface) {
                    entry.outline = outline;
                }
                Ok(())
            }
        }
    }

    pub(super) fn run_on_streams(&mut self, task: StreamTask<B::Streams>) {
        match self {
            Self::Ready(state) => state.run_on_streams(task),
            Self::Restoring(restoring) => restoring.pending_streams.push(task),
        }
    }

    pub(super) fn service_exported_surfaces(&mut self, setup: &RendererSetup) {
        if let Self::Ready(state) = self {
            Self::service_exported_surfaces_on(state, setup);
        }
    }

    fn service_exported_surfaces_on(state: &mut StartedRenderer<C, B>, setup: &RendererSetup) {
        if let Some(queue) = &setup.exported_surfaces
            && state.service_exported_surfaces() == ExportedSurfaceService::Unsupported
        {
            queue.close();
        }
    }

    pub(super) fn enter_restoring(&mut self) {
        if matches!(self, Self::Restoring(_)) {
            return;
        }
        let Self::Ready(mut lost) = mem::replace(
            self,
            Self::Restoring(Restoring {
                reattach: Vec::new(),
                streams: None,
                pending_streams: Vec::new(),
            }),
        ) else {
            return;
        };
        let streams = lost.take_streams();
        let reattach = lost.into_reattachments();
        *self = Self::Restoring(Restoring {
            reattach,
            streams: Some(streams),
            pending_streams: Vec::new(),
        });
    }

    pub(super) fn replace_lost(
        &mut self,
        backend: &B,
        setup: &RendererSetup,
    ) -> Vec<RendererOutput> {
        log::warn!("the GPU device was lost, and a new one replaces it");
        self.enter_restoring();
        self.try_restore(backend, setup)
    }

    pub(super) fn try_restore(
        &mut self,
        backend: &B,
        setup: &RendererSetup,
    ) -> Vec<RendererOutput> {
        let Self::Restoring(restoring) = self else {
            return Vec::new();
        };
        let mut started = match backend.start(setup, RendererStart::ReplacingALostDevice) {
            Ok(started) => started,
            Err(error) => {
                log::warn!(
                    "the GPU device could not be restored yet: {}",
                    message_chain(&error)
                );
                return Vec::new();
            }
        };
        if let Some(streams) = restoring.streams.take() {
            started.adopt_streams(streams);
        }
        let mut reattaching = mem::take(&mut restoring.reattach).into_iter();
        let mut reattached = Vec::new();
        while let Some(Reattach { attach, outline }) = reattaching.next() {
            let surface = attach.surface;
            if let Err(failed) = started.attach(attach) {
                log::warn!(
                    "surface {} could not be reattached while restoring the GPU device: {}",
                    surface.get(),
                    message_chain(&failed.error)
                );
                let pending = iter::once(Reattach {
                    attach: failed.attach,
                    outline,
                })
                .chain(reattaching);
                restoring.rollback(started, pending);
                return Vec::new();
            }
            if let Err(error) = started.set_outline(surface, outline.clone()) {
                log::warn!(
                    "the outline of surface {} could not be restored on the new GPU device: {}",
                    surface.get(),
                    message_chain(&error)
                );
                restoring.rollback(started, reattaching);
                if let Some(entry) = restoring.reattach_mut(surface) {
                    entry.outline = outline;
                }
                return Vec::new();
            }
            reattached.push(RendererOutput::ContentsLost(surface));
        }
        for task in mem::take(&mut restoring.pending_streams) {
            started.run_on_streams(task);
        }
        Self::service_exported_surfaces_on(&mut started, setup);
        *self = Self::Ready(started);
        reattached
    }
}
