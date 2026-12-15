// SPDX-License-Identifier: GPL-3.0-only
use super::stop::StopPart;
use super::{Stopped, ViewError, ViewInput, observer};
use crate::controls_actor::{PlatformControlsError, SurfaceControls};
use crate::failures::log_failure_to_stop;
use crate::renderer_actor::{PlatformRendererError, Renderer, RendererInput, RendererStopped};
use crate::run::RunError;
use crate::scene_pipeline::{self, BuiltSurface, ScenePipeline};
use crate::scheduler::RedrawPolicy;
use crate::scheduler_actor::{self, SchedulerRun};
use crate::start_failure::StartFailure;
use crate::stoppable_actor::{StartedActors, StartedCacheWriter, StoppableActor};
use lavashell_actor::{ActorHome, Clock, Closed, JoinAttempt, JoinError, Outlet, Sender};
use lavashell_core::surface::SurfaceId;
use lavashell_error_chain::message_chain;
use lavashell_error_chain::next_step::{NamesNextStep, NextStep};
use lavashell_platform::{
    CacheEntry, CacheError, CacheStorage, CacheWriter, FrameWorkHints, RenderedPlatform,
    RendererSetup, Reports,
};
use std::sync::Arc;

pub(super) struct Actors<P: RenderedPlatform> {
    pub(super) scene: ScenePipeline,
    pub(super) attached: AttachedSurfaces<P>,
    pub(super) scheduler: SchedulerRun,
    cache_writers: Vec<StartedCacheWriter>,
}

pub(super) enum AttachedSurfaces<P: RenderedPlatform> {
    Rendered(Renderer<P::Control, P::Backend>),
    Unrendered(SurfaceControls<P::Control>),
}

pub(crate) struct ActorStops<P: RenderedPlatform> {
    pub(crate) renderer: Option<Result<(), JoinError<PlatformRendererError<P>>>>,
    pub(crate) controls: Option<Result<(), JoinError<PlatformControlsError<P>>>>,
    pub(crate) scheduler: Option<Result<(), scheduler_actor::Error>>,
    pub(crate) scene: Option<Result<(), Arc<scene_pipeline::Error>>>,
}

impl<P: RenderedPlatform> ActorStops<P> {
    pub(super) fn unjoined() -> Self {
        Self {
            renderer: None,
            controls: None,
            scheduler: None,
            scene: None,
        }
    }
}

pub(super) struct ActorSetup<P: RenderedPlatform> {
    pub(super) backend: Option<P::Backend>,
    pub(super) renderer: RendererSetup,
    pub(super) redraw: RedrawPolicy,
    pub(super) frame_work_hints: Option<Arc<dyn FrameWorkHints>>,
}

impl<P: RenderedPlatform> Actors<P> {
    pub(super) fn start(
        home: &ActorHome,
        setup: ActorSetup<P>,
        clock: &Arc<dyn Clock>,
        inbox: &Sender<ViewInput>,
    ) -> Result<Self, StartFailure<P>> {
        let ActorSetup {
            backend,
            renderer: mut renderer_setup,
            redraw,
            frame_work_hints,
        } = setup;
        let builder = observer(inbox, ViewInput::Builder, Stopped::Scene);
        let intake_opened = inbox.outlet(|()| ViewInput::SceneIntakeOpened);
        let scene = ScenePipeline::start_with_hints(
            home,
            builder,
            clock.as_ref(),
            frame_work_hints.as_ref(),
            Some(intake_opened),
        )
        .map_err(ViewError::from)?;
        let scheduler_outputs = observer(inbox, ViewInput::Scheduler, Stopped::Scheduler);
        let scheduler = match SchedulerRun::start(home, redraw, clock.clone(), scheduler_outputs) {
            Ok(scheduler) => scheduler,
            Err(error) => {
                let started = StartedActors::default().with(scene);
                return Err(StartFailure::after_starting(
                    ViewError::from(error),
                    started,
                ));
            }
        };
        let mut cache_writers = Vec::new();
        let attached = if let Some(backend) = backend {
            if let Some(store) = renderer_setup.cache_store.clone() {
                cache_writers = start_cache_writers(home, &store, &mut renderer_setup);
            }
            let outputs = observer(inbox, ViewInput::Renderer, Stopped::Renderer);
            let started = Renderer::start(
                home,
                backend,
                renderer_setup,
                clock.clone(),
                frame_work_hints,
                outputs,
            );
            match started {
                Ok(renderer) => AttachedSurfaces::Rendered(renderer),
                Err(error) => {
                    let mut started = StartedActors::default().with(scheduler).with(scene);
                    for writer in cache_writers {
                        started = started.with(writer);
                    }
                    return Err(StartFailure::after_starting(
                        RunError::StartRenderer(error),
                        started,
                    ));
                }
            }
        } else {
            if let Some(queue) = &renderer_setup.exported_surfaces {
                queue.close();
            }
            let outputs = observer(inbox, ViewInput::Controls, Stopped::Controls);
            match SurfaceControls::start(home, clock.as_ref(), outputs) {
                Ok(controls) => AttachedSurfaces::Unrendered(controls),
                Err(error) => {
                    let started = StartedActors::default().with(scheduler).with(scene);
                    return Err(StartFailure::after_starting(
                        RunError::StartControls(error),
                        started,
                    ));
                }
            }
        };
        Ok(Self {
            scene,
            attached,
            scheduler,
            cache_writers,
        })
    }

    pub(super) fn into_started(self) -> StartedActors {
        let mut started = match self.attached {
            AttachedSurfaces::Rendered(renderer) => StartedActors::default().with(renderer),
            AttachedSurfaces::Unrendered(controls) => StartedActors::default().with(controls),
        };
        started = started.with(self.scheduler).with(self.scene);
        for writer in self.cache_writers {
            started = started.with(writer);
        }
        started
    }

    pub(super) fn reports(
        &self,
        inbox: &Sender<ViewInput>,
        clock: Arc<dyn Clock>,
    ) -> Result<Reports<P::Control, P::Backend>, RendererStopped> {
        let (renderer, streams) = match &self.attached {
            AttachedSurfaces::Rendered(renderer) => {
                (renderer.attachments()?, renderer.stream_tasks()?)
            }
            AttachedSurfaces::Unrendered(controls) => (
                controls.attachments(),
                Outlet::new(|_task_without_streams| Ok(())),
            ),
        };
        Ok(Reports {
            view: inbox.outlet(ViewInput::Platform),
            scheduler: self.scheduler.timing_outlet(),
            renderer,
            streams,
            clock,
        })
    }

    pub(super) fn request_stop(&mut self, part: StopPart) {
        match (part, &mut self.attached) {
            (StopPart::Attached, AttachedSurfaces::Rendered(renderer)) => renderer.request_stop(),
            (StopPart::Attached, AttachedSurfaces::Unrendered(controls)) => controls.request_stop(),
            (StopPart::Scheduler, _) => self.scheduler.request_stop(),
            (StopPart::Scene, _) => self.scene.request_stop(),
            (StopPart::CacheWriters, _) => {
                for writer in &mut self.cache_writers {
                    writer.request_stop();
                }
            }
        }
    }

    pub(super) fn notice_of(&self, part: StopPart) -> Option<Stopped> {
        match (part, &self.attached) {
            (StopPart::Attached, AttachedSurfaces::Rendered(_)) => Some(Stopped::Renderer),
            (StopPart::Attached, AttachedSurfaces::Unrendered(_)) => Some(Stopped::Controls),
            (StopPart::Scheduler, _) => Some(Stopped::Scheduler),
            (StopPart::Scene, _) => Some(Stopped::Scene),
            (StopPart::CacheWriters, _) => None,
        }
    }

    pub(super) fn wake_when_joinable(&self, wake: impl Fn() + Clone + Send + 'static) {
        match &self.attached {
            AttachedSurfaces::Rendered(renderer) => renderer.wake_when_joinable(wake.clone()),
            AttachedSurfaces::Unrendered(controls) => controls.wake_when_joinable(wake.clone()),
        }
        self.scheduler.wake_when_joinable(wake.clone());
        self.scene.wake_when_joinable(wake.clone());
        for writer in &self.cache_writers {
            writer.wake_when_joinable(wake.clone());
        }
    }

    pub(super) fn try_join_into(&mut self, part: StopPart, stops: &mut ActorStops<P>) -> bool {
        match (part, &mut self.attached) {
            (StopPart::Attached, AttachedSurfaces::Rendered(renderer)) => {
                record_end(renderer, &mut stops.renderer)
            }
            (StopPart::Attached, AttachedSurfaces::Unrendered(controls)) => {
                record_end(controls, &mut stops.controls)
            }
            (StopPart::Scheduler, _) => record_end(&mut self.scheduler, &mut stops.scheduler),
            (StopPart::Scene, _) => record_end(&mut self.scene, &mut stops.scene),
            (StopPart::CacheWriters, _) => {
                self.cache_writers
                    .retain_mut(|writer| match writer.try_join() {
                        JoinAttempt::Running => true,
                        JoinAttempt::Ended(stopped) => {
                            log_failure_to_stop(stopped);
                            false
                        }
                        JoinAttempt::AlreadyJoined => false,
                    });
                self.cache_writers.is_empty()
            }
        }
    }

    pub(super) fn renderer(&self) -> Option<&Renderer<P::Control, P::Backend>> {
        match &self.attached {
            AttachedSurfaces::Rendered(renderer) => Some(renderer),
            AttachedSurfaces::Unrendered(_) => None,
        }
    }

    pub(super) fn commit_state(
        &self,
        surface: SurfaceId,
        built: Arc<BuiltSurface>,
    ) -> Result<(), ViewError> {
        match &self.attached {
            AttachedSurfaces::Rendered(renderer) => {
                Ok(renderer.send(RendererInput::CommitState { surface, built })?)
            }
            AttachedSurfaces::Unrendered(controls) => (controls.commit_state(surface, built))
                .map_err(|Closed| ViewError::Stopped(Stopped::Controls)),
        }
    }
}

fn record_end<A: StoppableActor>(actor: &mut A, end: &mut Option<Result<(), A::Error>>) -> bool {
    match actor.try_join() {
        JoinAttempt::Running => false,
        JoinAttempt::Ended(ended) => {
            *end = Some(ended);
            true
        }
        JoinAttempt::AlreadyJoined => true,
    }
}

fn start_cache_writers(
    home: &ActorHome,
    store: &CacheStorage,
    setup: &mut RendererSetup,
) -> Vec<StartedCacheWriter> {
    let mut writers = Vec::new();
    for entry in CacheEntry::ALL {
        let slot = store.slot(entry);
        let stored = match slot.read() {
            Ok(bytes) => bytes,
            Err(failure) => {
                log::warn!(
                    "the {entry} cache entry cannot be read at startup, so the app rebuilds it; \
                     the cause: {}. {}",
                    message_chain(&failure),
                    failure.next_step()
                );
                None
            }
        };
        match CacheWriter::start_on(home, slot, stored, warn_of_failed_write) {
            Ok(writer) => {
                if let Some(outlet) = writer.outlet() {
                    setup.cache_writers.set(entry, outlet);
                }
                writers.push(StartedCacheWriter(writer));
            }
            Err(failure) => {
                log::warn!(
                    "the runtime cannot start the thread that writes the {entry} cache entry; the \
                     cause: {}. {}",
                    message_chain(&failure),
                    NextStep::FreeSystemResources
                );
            }
        }
    }
    writers
}

fn warn_of_failed_write(failure: CacheError) {
    let next_step = failure.next_step();
    log::warn!(
        "a cache entry cannot be written, so the app rebuilds it at the next start; the cause: \
         {}. {next_step}",
        message_chain(failure)
    );
}
