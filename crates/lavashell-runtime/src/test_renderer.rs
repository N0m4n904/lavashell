// SPDX-License-Identifier: GPL-3.0-only

use crate::controls_actor::{ControlsError, SurfaceControlTable};
use lavashell_actor::Outlet;
use lavashell_core::geometry::ScaledViewport;
use lavashell_core::scene::tree::SceneSnapshot;
use lavashell_core::surface::{SurfaceId, SurfaceState};
use lavashell_draw::PathData;
use lavashell_error_chain::next_step::{NamesNextStep, NextStep};
use lavashell_platform::{
    Attach, AttachError, Backend, CacheStorage, CommitOutcome, Drawn, ExportedSurfaceService,
    FrameOutcome, PresentFrame, Reattach, RendererBackend, RendererSetup, RendererStart,
    StreamTask, SurfaceContents, SurfaceControl, SurfaceRenderer,
};
use lavashell_renderer::Painter;
use lavashell_store::Store;
use std::cell::Cell;
use std::collections::{BTreeMap, BTreeSet};
use std::mem;
use std::sync::mpsc;
use std::time::Duration;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum DeviceLoss {
    WhileDrawing(u64),
    AfterFinishing(u64),
    PendingWhileLost(u64),
    WhileReadingContents(u64),
    WhileAdvancingScene,
}

#[derive(Debug, thiserror::Error)]
pub(crate) enum TestStartError {
    #[error(transparent)]
    Painter(#[from] lavashell_renderer::Error),
    #[error("the test backend refused to start device {0}")]
    Refused(usize),
    #[error("the test backend lost the GPU device while starting device {0}")]
    DeviceLost(usize),
}

impl NamesNextStep for TestStartError {
    fn next_step(&self) -> NextStep {
        match self {
            Self::Painter(error) => error.next_step(),
            Self::Refused(_) => NextStep::ReportTheFailure,
            Self::DeviceLost(_) => NextStep::UpdateGraphicsDriver,
        }
    }
}

#[derive(Default)]
struct RecoveryHooks {
    failing_starts: BTreeSet<usize>,
    losing_starts: BTreeSet<usize>,
    failing_attaches: BTreeSet<(usize, SurfaceId)>,
    losing_attaches: BTreeSet<(usize, SurfaceId)>,
    failing_outlines: BTreeSet<(usize, SurfaceId)>,
    failing_scene_draws: BTreeSet<u64>,
    failing_scene_advances: usize,
    outlines_notice: Option<mpsc::Sender<(usize, SurfaceId, Option<PathData>)>>,
    stream_tokens_notice: Option<mpsc::Sender<(usize, u64)>>,
    exported_services: Vec<ExportedSurfaceService>,
    exported_service_notice: Option<mpsc::Sender<usize>>,
    gpu_progress_notice: Option<mpsc::Sender<Outlet<()>>>,
    losing_on_gpu_progress: BTreeSet<usize>,
    without_completed_gpu_frames: BTreeSet<usize>,
}

#[derive(Default)]
pub(crate) struct TestBackend {
    start_notice: Option<mpsc::Sender<RendererStart>>,
    cache_store_notice: Option<mpsc::Sender<Option<CacheStorage>>>,
    device_losses: Vec<DeviceLoss>,
    recovery: Option<Box<RecoveryHooks>>,
    started_devices: Cell<usize>,
    entries_after_retire: Option<mpsc::Sender<usize>>,
    registers_effects_twice: bool,
    fail_draw: bool,
}

fn notify<T>(notice: Option<&mpsc::Sender<T>>, value: T) {
    if let Some(sender) = notice
        && sender.send(value).is_err()
    {}
}

impl TestBackend {
    pub(crate) fn noticing_start(start_notice: mpsc::Sender<RendererStart>) -> Self {
        Self {
            start_notice: Some(start_notice),
            ..Self::default()
        }
    }

    pub(crate) fn noticing_cache_store(
        cache_store_notice: mpsc::Sender<Option<CacheStorage>>,
    ) -> Self {
        Self {
            cache_store_notice: Some(cache_store_notice),
            ..Self::default()
        }
    }

    pub(crate) fn losing_devices(
        losses: impl IntoIterator<Item = DeviceLoss>,
        start_notice: mpsc::Sender<RendererStart>,
    ) -> Self {
        Self {
            start_notice: Some(start_notice),
            device_losses: losses.into_iter().collect(),
            ..Self::default()
        }
    }

    pub(crate) fn failing_starts(mut self, starts: impl IntoIterator<Item = usize>) -> Self {
        self.recovery_mut().failing_starts = starts.into_iter().collect();
        self
    }

    pub(crate) fn losing_starts(mut self, starts: impl IntoIterator<Item = usize>) -> Self {
        self.recovery_mut().losing_starts = starts.into_iter().collect();
        self
    }

    fn recovery_mut(&mut self) -> &mut RecoveryHooks {
        self.recovery
            .get_or_insert_with(|| Box::new(RecoveryHooks::default()))
    }

    pub(crate) fn failing_attaches(
        mut self,
        attaches: impl IntoIterator<Item = (usize, SurfaceId)>,
    ) -> Self {
        self.recovery_mut().failing_attaches = attaches.into_iter().collect();
        self
    }

    pub(crate) fn losing_attaches(
        mut self,
        attaches: impl IntoIterator<Item = (usize, SurfaceId)>,
    ) -> Self {
        self.recovery_mut().losing_attaches = attaches.into_iter().collect();
        self
    }

    pub(crate) fn failing_outlines(
        mut self,
        outlines: impl IntoIterator<Item = (usize, SurfaceId)>,
    ) -> Self {
        self.recovery_mut().failing_outlines = outlines.into_iter().collect();
        self
    }

    pub(crate) fn noticing_outlines(
        mut self,
        notice: mpsc::Sender<(usize, SurfaceId, Option<PathData>)>,
    ) -> Self {
        self.recovery_mut().outlines_notice = Some(notice);
        self
    }

    pub(crate) fn noticing_stream_tokens(mut self, notice: mpsc::Sender<(usize, u64)>) -> Self {
        self.recovery_mut().stream_tokens_notice = Some(notice);
        self
    }

    pub(crate) fn servicing_exported_surfaces(
        mut self,
        modes: impl IntoIterator<Item = ExportedSurfaceService>,
        notice: mpsc::Sender<usize>,
    ) -> Self {
        let recovery = self.recovery_mut();
        recovery.exported_services = modes.into_iter().collect();
        recovery.exported_service_notice = Some(notice);
        self
    }

    pub(crate) fn noticing_gpu_progress(mut self, notice: mpsc::Sender<Outlet<()>>) -> Self {
        self.recovery_mut().gpu_progress_notice = Some(notice);
        self
    }

    pub(crate) fn losing_on_gpu_progress(
        mut self,
        devices: impl IntoIterator<Item = usize>,
    ) -> Self {
        self.recovery_mut().losing_on_gpu_progress = devices.into_iter().collect();
        self
    }

    pub(crate) fn without_completed_gpu_frames(
        mut self,
        devices: impl IntoIterator<Item = usize>,
    ) -> Self {
        self.recovery_mut().without_completed_gpu_frames = devices.into_iter().collect();
        self
    }

    pub(crate) fn failing_scene_draws(mut self, sequences: impl IntoIterator<Item = u64>) -> Self {
        self.recovery_mut().failing_scene_draws = sequences.into_iter().collect();
        self
    }

    pub(crate) fn failing_scene_advances(mut self, count: usize) -> Self {
        self.recovery_mut().failing_scene_advances = count;
        self
    }

    pub(crate) fn failing_draw(start_notice: mpsc::Sender<RendererStart>) -> Self {
        Self {
            start_notice: Some(start_notice),
            fail_draw: true,
            ..Self::default()
        }
    }

    pub(crate) fn registering_effects_twice() -> Self {
        Self {
            registers_effects_twice: true,
            ..Self::default()
        }
    }

    pub(crate) fn counting_surface_entries(entries_after_retire: mpsc::Sender<usize>) -> Self {
        Self {
            entries_after_retire: Some(entries_after_retire),
            ..Self::default()
        }
    }
}

impl Backend for TestBackend {
    type Surface = ();
    type Streams = ();

    fn shows_scene(&self) -> bool {
        false
    }
}

impl<C: SurfaceControl> RendererBackend<C> for TestBackend {
    type Renderer = TestRenderer<C>;
    type StartError = TestStartError;

    fn start(
        &self,
        setup: &RendererSetup,
        start: RendererStart,
    ) -> Result<TestRenderer<C>, TestStartError> {
        let device = self.started_devices.get();
        self.started_devices.set(device + 1);
        notify(self.start_notice.as_ref(), start);
        let recovery = self.recovery.as_deref();
        if recovery.is_some_and(|hooks| hooks.losing_starts.contains(&device)) {
            return Err(TestStartError::DeviceLost(device));
        }
        if recovery.is_some_and(|hooks| hooks.failing_starts.contains(&device)) {
            return Err(TestStartError::Refused(device));
        }
        let mut registered = Store::default();
        lavashell_renderer::register::register(&mut registered);
        if self.registers_effects_twice {
            lavashell_renderer::register::register(&mut registered);
        }
        let painter = setup.painter(&registered)?;
        notify(self.cache_store_notice.as_ref(), setup.cache_store.clone());
        if let Some(progress) = setup.gpu_progress.clone() {
            notify(
                recovery.and_then(|hooks| hooks.gpu_progress_notice.as_ref()),
                progress,
            );
        }
        let fail_attach = recovery.map_or_else(BTreeSet::new, |hooks| {
            hooks
                .failing_attaches
                .iter()
                .filter_map(|&(target, surface)| (target == device).then_some(surface))
                .collect()
        });
        let lose_attach = recovery.map_or_else(BTreeSet::new, |hooks| {
            hooks
                .losing_attaches
                .iter()
                .filter_map(|&(target, surface)| (target == device).then_some(surface))
                .collect()
        });
        let fail_outline = recovery.map_or_else(BTreeSet::new, |hooks| {
            hooks
                .failing_outlines
                .iter()
                .filter_map(|&(target, surface)| (target == device).then_some(surface))
                .collect()
        });
        Ok(TestRenderer {
            device,
            painter,
            controls: SurfaceControlTable::default(),
            ever_attached: BTreeSet::new(),
            appearances: BTreeMap::new(),
            drawn: BTreeMap::new(),
            device_loss: self.device_losses.get(device).copied(),
            lose_on_gpu_progress: recovery
                .is_some_and(|hooks| hooks.losing_on_gpu_progress.contains(&device)),
            gpu_frame_completion: if recovery
                .is_some_and(|hooks| hooks.without_completed_gpu_frames.contains(&device))
            {
                GpuFrameCompletion::Never
            } else {
                GpuFrameCompletion::Pending
            },
            device_lost: Cell::new(false),
            fail_draw: self.fail_draw,
            fail_scene_draws: recovery
                .map_or_else(BTreeSet::new, |hooks| hooks.failing_scene_draws.clone()),
            fail_scene_advances: recovery.map_or(0, |hooks| hooks.failing_scene_advances),
            fail_attach,
            lose_attach,
            fail_outline,
            outlines_notice: recovery.and_then(|hooks| hooks.outlines_notice.clone()),
            stream_token: u64::from(device == 0),
            stream_tokens_notice: recovery.and_then(|hooks| hooks.stream_tokens_notice.clone()),
            exported_service: recovery
                .and_then(|hooks| hooks.exported_services.get(device).copied())
                .unwrap_or(ExportedSurfaceService::Unsupported),
            exported_service_notice: recovery
                .and_then(|hooks| hooks.exported_service_notice.clone()),
            finished_frames: 0,
            entries_after_retire: self.entries_after_retire.clone(),
        })
    }

    fn start_error_is_device_lost(&self, error: &TestStartError) -> bool {
        matches!(error, TestStartError::DeviceLost(_))
    }
}

#[derive(Debug, thiserror::Error)]
pub(crate) enum TestRendererError<E> {
    #[error("the test renderer could not reach a surface")]
    Surface(#[from] ControlsError<E>),
    #[error("the test renderer lost the device it draws on")]
    DeviceLost,
    #[error("the test renderer failed to draw a frame")]
    DrawFailed,
    #[error("the test renderer rejected an invalid scene")]
    SceneRejected,
    #[error("the test renderer failed to attach a surface")]
    AttachFailed,
    #[error("the test renderer failed to set a surface outline")]
    OutlineFailed,
}

impl<E: NamesNextStep> NamesNextStep for TestRendererError<E> {
    fn next_step(&self) -> NextStep {
        match self {
            Self::Surface(error) => error.next_step(),
            Self::SceneRejected => NextStep::ChangeTheScene,
            Self::DeviceLost | Self::DrawFailed | Self::AttachFailed | Self::OutlineFailed => {
                NextStep::ReportTheFailure
            }
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum GpuFrameCompletion {
    Never,
    Pending,
    Completed,
}

pub(crate) struct TestRenderer<C> {
    device: usize,
    painter: Painter,
    controls: SurfaceControlTable<C>,
    ever_attached: BTreeSet<SurfaceId>,
    appearances: BTreeMap<SurfaceId, Reattach<(), ()>>,
    drawn: BTreeMap<SurfaceId, ScaledViewport>,
    device_loss: Option<DeviceLoss>,
    lose_on_gpu_progress: bool,
    gpu_frame_completion: GpuFrameCompletion,
    device_lost: Cell<bool>,
    fail_draw: bool,
    fail_scene_draws: BTreeSet<u64>,
    fail_scene_advances: usize,
    fail_attach: BTreeSet<SurfaceId>,
    lose_attach: BTreeSet<SurfaceId>,
    fail_outline: BTreeSet<SurfaceId>,
    outlines_notice: Option<mpsc::Sender<(usize, SurfaceId, Option<PathData>)>>,
    stream_token: u64,
    stream_tokens_notice: Option<mpsc::Sender<(usize, u64)>>,
    exported_service: ExportedSurfaceService,
    exported_service_notice: Option<mpsc::Sender<usize>>,
    finished_frames: u64,
    entries_after_retire: Option<mpsc::Sender<usize>>,
}

impl<C: SurfaceControl> TestRenderer<C> {
    fn surface_entries(&mut self) -> usize {
        let controls = (self.ever_attached.iter())
            .filter(|&&surface| self.controls.attached_control(surface).is_ok())
            .count();
        controls + self.appearances.len() + self.drawn.len()
    }

    fn require_device(&self) -> Result<(), TestRendererError<C::Error>> {
        if self.device_lost.get() {
            return Err(TestRendererError::DeviceLost);
        }
        Ok(())
    }
}

impl<C: SurfaceControl> SurfaceRenderer<C, (), ()> for TestRenderer<C> {
    type Error = TestRendererError<C::Error>;
    type DrawError = TestRendererError<C::Error>;
    type CommitError = ControlsError<C::Error>;
    type CarriedStreams = u64;

    fn attach(
        &mut self,
        attach: Attach<C, ()>,
    ) -> Result<(), Box<AttachError<TestRendererError<C::Error>, C, ()>>> {
        if self.lose_attach.contains(&attach.surface) {
            self.device_lost.set(true);
            return Err(AttachError::boxed(TestRendererError::DeviceLost, attach));
        }
        if self.fail_attach.contains(&attach.surface) {
            return Err(AttachError::boxed(TestRendererError::AttachFailed, attach));
        }
        let Attach {
            surface,
            window,
            alpha,
            output,
            hdr_metadata,
            control,
        } = attach;
        if let Err((error, control)) = self.controls.attach(surface, control) {
            return Err(AttachError::boxed(
                error.into(),
                Attach {
                    surface,
                    window,
                    alpha,
                    output,
                    hdr_metadata,
                    control,
                },
            ));
        }
        self.ever_attached.extend([surface]);
        let appearance = Reattach {
            attach: Attach {
                surface,
                window,
                alpha,
                output,
                hdr_metadata,
                control: (),
            },
            outline: None,
        };
        drop(self.appearances.insert(surface, appearance));
        Ok(())
    }

    fn into_reattachments(mut self) -> Vec<Reattach<C, ()>> {
        (self.appearances.into_values())
            .filter_map(|Reattach { attach, outline }| {
                let control = self.controls.retire(attach.surface)?;
                let attach = Attach {
                    surface: attach.surface,
                    window: attach.window,
                    alpha: attach.alpha,
                    output: attach.output,
                    hdr_metadata: attach.hdr_metadata,
                    control,
                };
                Some(Reattach { attach, outline })
            })
            .collect()
    }

    fn take_streams(&mut self) -> u64 {
        mem::take(&mut self.stream_token)
    }

    fn adopt_streams(&mut self, token: u64) {
        self.stream_token = token;
    }

    fn retire(&mut self, surface: SurfaceId) -> Option<C> {
        self.drawn.retain(|&id, _| id != surface);
        drop(self.appearances.remove(&surface));
        let control = self.controls.retire(surface);
        let entries = self.surface_entries();
        notify(self.entries_after_retire.as_ref(), entries);
        control
    }

    fn retire_completed(&mut self) -> Vec<SurfaceId> {
        if self.lose_on_gpu_progress {
            self.device_lost.set(true);
        }
        Vec::new()
    }

    fn control_mut(&mut self, surface: SurfaceId) -> Option<&mut C> {
        self.controls.attached_control(surface).ok()
    }

    fn set_outline(
        &mut self,
        surface: SurfaceId,
        outline: Option<PathData>,
    ) -> Result<(), TestRendererError<C::Error>> {
        self.controls.attached_control(surface).map(|_| ())?;
        if self.fail_outline.contains(&surface) {
            return Err(TestRendererError::OutlineFailed);
        }
        notify(
            self.outlines_notice.as_ref(),
            (self.device, surface, outline.clone()),
        );
        if let Some(appearance) = self.appearances.get_mut(&surface) {
            appearance.outline = outline;
        }
        Ok(())
    }

    fn run_on_streams(&mut self, task: StreamTask<()>) {
        notify(
            self.stream_tokens_notice.as_ref(),
            (self.device, self.stream_token),
        );
        task(&mut (), &self.painter);
    }

    fn service_exported_surfaces(&mut self) -> ExportedSurfaceService {
        notify(self.exported_service_notice.as_ref(), self.device);
        self.exported_service
    }

    fn scene_deadline(&self) -> Option<Duration> {
        None
    }

    fn advance_scene(
        &mut self,
        _: ScaledViewport,
        _: Duration,
    ) -> Result<(), TestRendererError<C::Error>> {
        if self.fail_scene_advances > 0 {
            self.fail_scene_advances -= 1;
            return Err(TestRendererError::SceneRejected);
        }
        if self.device_loss == Some(DeviceLoss::WhileAdvancingScene) {
            self.device_lost.set(true);
        }
        self.require_device()
    }

    fn draw(
        &mut self,
        surface: SurfaceId,
        frame: PresentFrame<'_>,
        _: &SceneSnapshot,
    ) -> Result<Drawn, TestRendererError<C::Error>> {
        let control = self.controls.attached_control(surface)?;
        control.prepare(&frame).map_err(ControlsError::Control)?;
        if self.fail_draw {
            return Err(TestRendererError::DrawFailed);
        }
        if self.fail_scene_draws.contains(&frame.time.sequence) {
            return Err(TestRendererError::SceneRejected);
        }
        let drawing = self.finished_frames + 1;
        if self.device_loss == Some(DeviceLoss::PendingWhileLost(drawing)) {
            self.device_lost.set(true);
            return Ok(Drawn::unmeasured(FrameOutcome::Pending));
        }
        if self.device_loss == Some(DeviceLoss::WhileDrawing(drawing)) {
            self.device_lost.set(true);
        }
        self.require_device()?;
        self.drawn.extend([(surface, frame.scaled_viewport)]);
        self.finished_frames = drawing;
        if self.gpu_frame_completion == GpuFrameCompletion::Pending {
            self.gpu_frame_completion = GpuFrameCompletion::Completed;
        }
        Ok(Drawn::unmeasured(FrameOutcome::Shown))
    }

    fn contents(
        &self,
        surface: SurfaceId,
        viewport: ScaledViewport,
    ) -> Result<SurfaceContents, TestRendererError<C::Error>> {
        if self.device_loss == Some(DeviceLoss::WhileReadingContents(self.finished_frames)) {
            self.device_lost.set(true);
        }
        self.require_device()?;
        let contents = if self.drawn.get(&surface) == Some(&viewport) {
            SurfaceContents::Current
        } else {
            SurfaceContents::Outdated
        };
        if self.device_loss == Some(DeviceLoss::AfterFinishing(self.finished_frames)) {
            self.device_lost.set(true);
        }
        Ok(contents)
    }

    fn commit_state(
        &mut self,
        surface: SurfaceId,
        state: &SurfaceState,
    ) -> Result<CommitOutcome, ControlsError<C::Error>> {
        self.controls.commit_state(surface, state)
    }

    fn device_lost(&self) -> bool {
        self.device_lost.get()
    }

    fn has_finished_a_frame(&self) -> bool {
        self.gpu_frame_completion == GpuFrameCompletion::Completed
    }
}
