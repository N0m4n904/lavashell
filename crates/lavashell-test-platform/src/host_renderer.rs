// SPDX-License-Identifier: GPL-3.0-only
use lavashell_core::geometry::ScaledViewport;
use lavashell_core::prelude::OutputProfile;
use lavashell_core::scene::tree::SceneSnapshot;
use lavashell_core::surface::{SurfaceId, SurfaceState};
use lavashell_draw::{
    CanvasBackend, DrawError, OutputColorSpace, PathData, PixelExtent, select_backend,
};
use lavashell_error_chain::next_step::{NamesNextStep, NextStep};
use lavashell_platform::{
    Attach, AttachError, Backend, CommitOutcome, Drawn, FrameOutcome, HeadlessRendererBackend,
    PresentFrame, Reattach, RendererBackend, RendererSetup, RendererStart, StreamTask,
    SurfaceContents, SurfaceControl, SurfaceRenderer,
};
use lavashell_renderer::{
    DamageMode, FramePlanError, FrameRequest, Painter, StreamFrames, SurfacePaint,
};
use lavashell_store::{SelectionError, Store};
use lavashell_test_draw_reference::HostTarget;
use std::collections::BTreeMap;
use std::convert::Infallible;
use std::time::Duration;

pub(crate) const fn host_color_space(profile: OutputProfile) -> OutputColorSpace {
    match profile {
        OutputProfile::Srgb => OutputColorSpace::SrgbRgba8,
        OutputProfile::DisplayP3 => OutputColorSpace::DisplayP3Rgba8,
        OutputProfile::Rec2020 => OutputColorSpace::WorkingRgba16F,
        OutputProfile::Hdr10 => OutputColorSpace::Rec2020PqRgb10A2,
        OutputProfile::ScRgb => OutputColorSpace::ScRgbRgba16F,
    }
}

pub trait HostFrameControl: SurfaceControl {
    fn painted(&mut self, frame: &PresentFrame, target: &HostTarget) -> Result<(), Self::Error>;
}

pub struct HostBackend {
    registered: Store,
}

impl Backend for HostBackend {
    type Surface = ();
    type Streams = ();

    fn shows_scene(&self) -> bool {
        false
    }
}

impl HeadlessRendererBackend for HostBackend {
    fn create(registered: Store) -> Option<Self> {
        Some(Self { registered })
    }

    fn create_surface() {}
}

#[derive(Debug, thiserror::Error)]
pub enum HostStartError {
    #[error("the painter of the host renderer could not start")]
    Painter(#[source] lavashell_renderer::Error),
    #[error("no drawing backend registered for host targets could start")]
    SelectBackend(#[source] SelectionError<DrawError>),
}

impl NamesNextStep for HostStartError {
    fn next_step(&self) -> NextStep {
        match self {
            Self::Painter(error) => error.next_step(),
            Self::SelectBackend(error) => error.next_step(),
        }
    }
}

impl<C: HostFrameControl> RendererBackend<C> for HostBackend {
    type Renderer = HostRenderer<C>;
    type StartError = HostStartError;

    fn start(
        &self,
        setup: &RendererSetup,
        _: RendererStart,
    ) -> Result<HostRenderer<C>, HostStartError> {
        let mut painter = (setup.painter(&self.registered)).map_err(HostStartError::Painter)?;
        let selected =
            select_backend::<dyn CanvasBackend<HostTarget>>(&self.registered, &Store::default())
                .map_err(HostStartError::SelectBackend)?;
        painter.time_passes_on(selected.value.pass_timing());
        Ok(HostRenderer {
            painter,
            backend: selected.value,
            damage: setup.damage,
            streams: StreamFrames::default(),
            surfaces: BTreeMap::new(),
            finished_a_frame: false,
        })
    }

    fn start_error_is_device_lost(&self, error: &HostStartError) -> bool {
        match error {
            HostStartError::Painter(_) | HostStartError::SelectBackend(_) => false,
        }
    }
}

#[derive(Debug, thiserror::Error)]
pub enum HostRendererError<E> {
    #[error("the surface {0:?} is attached already")]
    AttachedTwice(SurfaceId),
    #[error("the surface {0:?} is not attached")]
    UnknownSurface(SurfaceId),
    #[error("the control of a surface failed to prepare its frame")]
    Prepare(#[source] E),
    #[error("a frame could not be planned")]
    Plan(#[source] FramePlanError<Infallible>),
    #[error("a frame could not be drawn")]
    Draw(#[source] DrawError),
    #[error("the control of a surface failed to take the pixels of its frame")]
    TakePixels(#[source] E),
    #[error("the control of a surface failed to commit its state")]
    CommitState(#[source] E),
}

impl<E: NamesNextStep> NamesNextStep for HostRendererError<E> {
    fn next_step(&self) -> NextStep {
        match self {
            Self::Prepare(error) | Self::TakePixels(error) | Self::CommitState(error) => {
                error.next_step()
            }
            Self::Plan(error) => error.next_step(),
            Self::Draw(error) => error.next_step(),
            Self::AttachedTwice(_) | Self::UnknownSurface(_) => NextStep::ReportTheFailure,
        }
    }
}

struct HostSurface<C> {
    attach: Attach<C, ()>,
    paint: SurfacePaint,
    target: Option<HostTarget>,
    drawn: Option<ScaledViewport>,
}

pub struct HostRenderer<C> {
    painter: Painter,
    backend: Box<dyn CanvasBackend<HostTarget>>,
    damage: DamageMode,
    streams: StreamFrames,
    surfaces: BTreeMap<SurfaceId, HostSurface<C>>,
    finished_a_frame: bool,
}

impl<C: HostFrameControl> HostRenderer<C> {
    fn attached(
        &mut self,
        surface: SurfaceId,
    ) -> Result<&mut HostSurface<C>, HostRendererError<C::Error>> {
        (self.surfaces.get_mut(&surface)).ok_or(HostRendererError::UnknownSurface(surface))
    }
}

fn target_of_extent<'target>(
    target: &'target mut Option<HostTarget>,
    extent: PixelExtent,
    color_space: OutputColorSpace,
    backend: &mut dyn CanvasBackend<HostTarget>,
) -> &'target mut HostTarget {
    if let Some(outgrown) = target.take_if(|kept| kept.extent() != extent) {
        backend.retire(outgrown.key());
    }
    target.get_or_insert_with(|| HostTarget::new(extent, color_space))
}

impl<C: HostFrameControl> HostSurface<C> {
    fn present(
        &mut self,
        painter: &mut Painter,
        backend: &mut dyn CanvasBackend<HostTarget>,
        streams: &StreamFrames,
        frame: PresentFrame<'_>,
        snapshot: &SceneSnapshot,
    ) -> Result<(), HostRendererError<C::Error>> {
        let control = &mut self.attach.control;
        control
            .prepare(&frame)
            .map_err(HostRendererError::Prepare)?;
        let request = FrameRequest {
            surface: self.attach.surface,
            scaled_viewport: frame.scaled_viewport,
            time: frame.time,
            snapshot,
            scene: None,
            streams,
        };
        let kept_pixels = || Ok(SurfaceContents::Current);
        let plan = (painter.plan_frame(&mut self.paint, request, kept_pixels))
            .map_err(HostRendererError::Plan)?;
        let color_space = host_color_space(self.attach.output.profile);
        let target = target_of_extent(&mut self.target, plan.extent(), color_space, backend);
        control.before_present(&frame);
        let completed = (backend.execute_plan(target, plan))
            .map_err(HostRendererError::Draw)
            .inspect_err(|_| self.paint.invalidate())?;
        painter.record_gpu_timings(self.attach.surface, &completed.timings);
        (control.painted(&frame, target)).map_err(HostRendererError::TakePixels)?;
        control.after_present(FrameOutcome::Shown);
        Ok(())
    }
}

impl<C: HostFrameControl> SurfaceRenderer<C, (), ()> for HostRenderer<C> {
    type Error = HostRendererError<C::Error>;
    type DrawError = HostRendererError<C::Error>;
    type CommitError = HostRendererError<C::Error>;
    type CarriedStreams = ();

    fn attach(
        &mut self,
        attach: Attach<C, ()>,
    ) -> Result<(), Box<AttachError<HostRendererError<C::Error>, C, ()>>> {
        if self.surfaces.contains_key(&attach.surface) {
            let surface = attach.surface;
            return Err(AttachError::boxed(
                HostRendererError::AttachedTwice(surface),
                attach,
            ));
        }
        drop(self.surfaces.insert(
            attach.surface,
            HostSurface {
                attach,
                paint: SurfacePaint::new(self.damage, None),
                target: None,
                drawn: None,
            },
        ));
        Ok(())
    }

    fn into_reattachments(self) -> Vec<Reattach<C, ()>> {
        (self.surfaces.into_values())
            .map(|attached| Reattach {
                attach: attached.attach,
                outline: attached.paint.into_outline(),
            })
            .collect()
    }

    fn take_streams(&mut self) {}

    fn adopt_streams(&mut self, (): ()) {}

    fn retire(&mut self, surface: SurfaceId) -> Option<C> {
        let attached = self.surfaces.remove(&surface)?;
        self.painter.forget_surface(surface);
        if let Some(target) = attached.target {
            self.backend.retire(target.key());
        }
        Some(attached.attach.control)
    }

    fn control_mut(&mut self, surface: SurfaceId) -> Option<&mut C> {
        (self.surfaces.get_mut(&surface)).map(|attached| &mut attached.attach.control)
    }

    fn set_outline(
        &mut self,
        surface: SurfaceId,
        outline: Option<PathData>,
    ) -> Result<(), HostRendererError<C::Error>> {
        self.attached(surface)?.paint.set_outline(outline);
        Ok(())
    }

    fn run_on_streams(&mut self, task: StreamTask<()>) {
        task(&mut (), &self.painter);
    }

    fn scene_deadline(&self) -> Option<Duration> {
        None
    }

    fn advance_scene(
        &mut self,
        _: ScaledViewport,
        _: Duration,
    ) -> Result<(), HostRendererError<C::Error>> {
        Ok(())
    }

    fn draw(
        &mut self,
        surface: SurfaceId,
        frame: PresentFrame<'_>,
        snapshot: &SceneSnapshot,
    ) -> Result<Drawn, HostRendererError<C::Error>> {
        let Self {
            painter,
            backend,
            streams,
            surfaces,
            finished_a_frame,
            ..
        } = self;
        let attached =
            (surfaces.get_mut(&surface)).ok_or(HostRendererError::UnknownSurface(surface))?;
        let shown = attached.present(painter, backend.as_mut(), streams, frame, snapshot);
        let draw_failures = painter.take_draw_failures();
        shown?;
        *finished_a_frame = true;
        attached.drawn = Some(frame.scaled_viewport);
        Ok(Drawn {
            stats: painter.render_stats(),
            draw_failures,
            gpu: painter.take_gpu_frame_time(surface),
            ..Drawn::unmeasured(FrameOutcome::Shown)
        })
    }

    fn contents(
        &self,
        surface: SurfaceId,
        viewport: ScaledViewport,
    ) -> Result<SurfaceContents, HostRendererError<C::Error>> {
        let drawn = (self.surfaces.get(&surface)).and_then(|attached| attached.drawn);
        Ok(if drawn == Some(viewport) {
            SurfaceContents::Current
        } else {
            SurfaceContents::Outdated
        })
    }

    fn commit_state(
        &mut self,
        surface: SurfaceId,
        state: &SurfaceState,
    ) -> Result<CommitOutcome, HostRendererError<C::Error>> {
        (self.attached(surface)?.attach.control.commit_state(state))
            .map_err(HostRendererError::CommitState)
    }

    fn device_lost(&self) -> bool {
        false
    }

    fn has_finished_a_frame(&self) -> bool {
        self.finished_a_frame
    }
}

#[cfg(test)]
mod tests;
