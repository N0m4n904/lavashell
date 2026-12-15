// SPDX-License-Identifier: GPL-3.0-only
use ash::vk;
use lavashell_actor::{Closed, Merge, MergeEffect, Receiver, Sender, mailbox};
use lavashell_core::frame::{FrameTime, ThreadCpuClockError};
use lavashell_core::geometry::ScaledViewport;
use lavashell_core::prelude::OutputProfile;
use lavashell_core::scene::tree::SceneSnapshot;
use lavashell_core::surface::{SurfaceId, SurfaceState};
use lavashell_draw::{
    CanvasBackend, CompletedFrame, DrawError, ExecutionPlan, FrameSlotReadiness, OutputColorSpace,
    PathData, PixelExtent, PixelRange, SurfaceBackend, SurfaceHistory, UntimedPasses, WorkingImage,
    WorkingPixel, register_backend, select_backend,
};
use lavashell_error_chain::next_step::{NamesNextStep, NextStep};
use lavashell_ids::SurfaceKey;
use lavashell_platform::{
    Attach, AttachError, Backend, CommitOutcome, Drawn, ExportedSurfaceService, FrameOutcome,
    HeadlessRendererBackend, PresentFrame, Reattach, RendererBackend, RendererSetup, RendererStart,
    StreamTask, SurfaceContents, SurfaceControl, SurfaceRenderer,
};
use lavashell_renderer_vulkan::vulkan::{HeadlessPresentation, PresentingBackend};
use lavashell_renderer_vulkan::{
    CommitError, DmaBufStreamError, DmaBufStreams, DrawError as VulkanDrawStageError,
    RendererState, StartError, StateError, VulkanBackend, VulkanWindow,
};
use lavashell_store::{ContenderRank, ProbeOutcome, Store};
use lavashell_test_draw_reference::{HostTarget, from_f16_bits};
use lavashell_test_platform::{HostFrameControl, registered_store};
use lavashell_test_vulkan::HeadlessWindow;
use lavashell_test_vulkan_readback::{
    ImageContents, ReadableImageRequest, ReadableTarget, ReadbackError, Reader, TargetRest,
};
use lavashell_vulkan::{
    ColorFormat, Device, DeviceFeatureRequests, DeviceQueue, ExternalBindings, OfferedDevice,
    QueuedTarget, RequestableFeature,
};
use std::sync::Arc;
use std::time::Duration;

const WORKING_FORMAT: ColorFormat = ColorFormat::R16G16B16A16Sfloat;
const WORKING_SPACE: vk::ColorSpaceKHR = vk::ColorSpaceKHR::BT2020_LINEAR_EXT;

const TWIN_USAGE: vk::ImageUsageFlags = vk::ImageUsageFlags::from_raw(
    vk::ImageUsageFlags::COLOR_ATTACHMENT.as_raw()
        | vk::ImageUsageFlags::TRANSFER_SRC.as_raw()
        | vk::ImageUsageFlags::TRANSFER_DST.as_raw(),
);

#[derive(Debug, thiserror::Error)]
pub enum CaptureError {
    #[error("cannot read back the Vulkan test render target")]
    Readback(#[from] ReadbackError),
    #[error("cannot execute the Vulkan draw backend on the readable twin")]
    Draw(#[from] DrawError),
    #[error("the read-back frame length {0} is not a multiple of 8 bytes")]
    InvalidByteCount(usize),
}

struct CapturedFrame(Result<WorkingImage, CaptureError>);

impl Merge for CapturedFrame {
    type Key = ();

    fn effect(&self) -> MergeEffect<()> {
        MergeEffect::Overwrites(())
    }
}

#[derive(Clone, Default)]
struct CapturedLayer {
    captured: Option<Arc<Receiver<CapturedFrame>>>,
}

pub struct TriggerDeviceLoss;

impl Merge for TriggerDeviceLoss {
    type Key = ();

    fn effect(&self) -> MergeEffect<()> {
        MergeEffect::Appends
    }
}

#[derive(Clone, Default)]
struct LossTriggerLayer {
    trigger: Option<Arc<Receiver<TriggerDeviceLoss>>>,
}

fn host_color_space(profile: OutputProfile) -> OutputColorSpace {
    match profile {
        OutputProfile::Srgb => OutputColorSpace::SrgbRgba8,
        OutputProfile::DisplayP3 => OutputColorSpace::DisplayP3Rgba8,
        OutputProfile::Rec2020 => OutputColorSpace::WorkingRgba16F,
        OutputProfile::Hdr10 => OutputColorSpace::Rec2020PqRgb10A2,
        OutputProfile::ScRgb => OutputColorSpace::ScRgbRgba16F,
    }
}

pub fn vulkan_registered_store() -> Store {
    vulkan_registered_store_with_loss(None)
}

pub fn vulkan_registered_store_with_loss(trigger: Option<Receiver<TriggerDeviceLoss>>) -> Store {
    let mut store = registered_store();
    let (captured_sender, captured_receiver) = mailbox();
    let captured_receiver = Arc::new(captured_receiver);
    store.layer::<CapturedLayer>(|layer| {
        layer.captured = Some(Arc::clone(&captured_receiver));
    });
    if let Some(trigger) = trigger {
        let shared = Arc::new(trigger);
        store.layer::<LossTriggerLayer>(|layer| {
            layer.trigger = Some(Arc::clone(&shared));
        });
    }
    store.layer::<DeviceFeatureRequests>(|requests| {
        requests.request(RequestableFeature::DualSourceBlending);
        requests.request(RequestableFeature::RobustBufferAccess);
    });
    register_backend::<PresentingBackend>(
        &mut store,
        "vulkan-capturing",
        ContenderRank::Preferred,
        Arc::new(move |registered, offered| {
            probe_capturing(registered, offered, captured_sender.clone())
        }),
    );
    store
}

fn probe_capturing(
    _: &Store,
    offered: &Store,
    slot: Sender<CapturedFrame>,
) -> ProbeOutcome<Box<PresentingBackend>, DrawError> {
    let Some(device) = offered
        .get::<OfferedDevice>()
        .and_then(OfferedDevice::device)
    else {
        return ProbeOutcome::Unavailable;
    };
    let mut inner = Store::default();
    lavashell_draw_vulkan::register::register(&mut inner);
    let presenting = match select_backend::<PresentingBackend>(&inner, offered) {
        Ok(selected) => selected.value,
        Err(_) => return ProbeOutcome::Unavailable,
    };
    let Ok(reader) = Reader::new(device) else {
        return ProbeOutcome::Unavailable;
    };
    ProbeOutcome::Ready(Box::new(CapturingDrawBackend {
        presenting,
        reader,
        twin: None,
        slot,
    }))
}

struct CapturingDrawBackend {
    presenting: Box<PresentingBackend>,
    reader: Reader,
    twin: Option<ReadableTarget>,
    slot: Sender<CapturedFrame>,
}

impl CapturingDrawBackend {
    fn capture_twin(
        &mut self,
        device: &Arc<Device>,
        queue: &mut DeviceQueue,
        extent: vk::Extent2D,
        external: &ExternalBindings,
        plan: &ExecutionPlan,
    ) -> Result<WorkingImage, CaptureError> {
        let twin = match self.twin.take() {
            Some(kept) if kept.extent() == extent => self.twin.insert(kept),
            earlier => {
                if let Some(earlier) = earlier {
                    self.presenting.retire(earlier.key());
                }
                let request = ReadableImageRequest {
                    format: WORKING_FORMAT,
                    extent,
                    usage: TWIN_USAGE,
                    contents: ImageContents::Cleared([0.0; 4]),
                };
                let resting = TargetRest::Kept(vk::ImageLayout::COLOR_ATTACHMENT_OPTIMAL);
                let target = self
                    .reader
                    .target(device, queue, &request, WORKING_SPACE, resting)?;
                self.twin.insert(target)
            }
        };
        let _completed = twin.draw(|target| {
            for (id, image) in external {
                target.bind_external(id.clone(), image.clone());
            }
            self.presenting.execute_plan(&mut target.on(queue), plan)
        })??;
        working_image_from_rgba16f(extent, &self.reader.read(twin, queue)?)
    }
}

fn working_image_from_rgba16f(
    extent: vk::Extent2D,
    bytes: &[u8],
) -> Result<WorkingImage, CaptureError> {
    let (chunks, remainder) = bytes.as_chunks::<8>();
    if !remainder.is_empty() {
        return Err(CaptureError::InvalidByteCount(bytes.len()));
    }
    let mut pixels = Vec::with_capacity(chunks.len());
    for chunk in chunks {
        let bits = [
            u16::from_le_bytes([chunk[0], chunk[1]]),
            u16::from_le_bytes([chunk[2], chunk[3]]),
            u16::from_le_bytes([chunk[4], chunk[5]]),
            u16::from_le_bytes([chunk[6], chunk[7]]),
        ];
        let pixel: WorkingPixel = from_f16_bits(bits).map_err(DrawError::from)?;
        pixels.push(pixel);
    }
    let extent = PixelExtent::new(extent.width, extent.height)?;
    Ok(WorkingImage::from_pixels(extent, pixels)?)
}

impl CanvasBackend<QueuedTarget<'_>> for CapturingDrawBackend {
    fn pass_timing(&self) -> Result<(), UntimedPasses> {
        self.presenting.pass_timing()
    }

    fn execute_plan(
        &mut self,
        queued: &mut QueuedTarget<'_>,
        plan: &ExecutionPlan,
    ) -> Result<CompletedFrame, DrawError> {
        let (target, queue) = queued.parts_mut();
        let external = target.take_external_bindings();
        let captured = self.capture_twin(target.device(), queue, target.extent(), &external, plan);
        if let Err(Closed) = self.slot.deliver(CapturedFrame(captured)) {}
        for (id, image) in external {
            target.bind_external(id, image);
        }
        self.presenting.execute_plan(&mut target.on(queue), plan)
    }

    fn retire(&mut self, surface: &SurfaceKey) {
        self.presenting.retire(surface);
    }
}

impl SurfaceBackend<QueuedTarget<'_>, vk::SurfaceFormatKHR, DeviceQueue> for CapturingDrawBackend {
    fn surface_encoding(&self, format: vk::SurfaceFormatKHR) -> Option<OutputColorSpace> {
        self.presenting.surface_encoding(format)
    }

    fn surface_history(&self, surface: &SurfaceKey) -> SurfaceHistory {
        self.presenting.surface_history(surface)
    }

    fn frame_slot_readiness(
        &self,
        surface: SurfaceKey,
        depth: usize,
        queue: &mut DeviceQueue,
    ) -> Result<FrameSlotReadiness, DrawError> {
        self.presenting.frame_slot_readiness(surface, depth, queue)
    }
}

pub struct VulkanTestBackend {
    inner: VulkanBackend<HeadlessPresentation, DmaBufStreams>,
    captured: Option<Arc<Receiver<CapturedFrame>>>,
    loss_trigger: Option<Arc<Receiver<TriggerDeviceLoss>>>,
}

impl Backend for VulkanTestBackend {
    type Surface = VulkanWindow;
    type Streams = DmaBufStreams;

    fn shows_scene(&self) -> bool {
        self.inner.shows_scene()
    }
}

impl HeadlessRendererBackend for VulkanTestBackend {
    fn create(registered: Store) -> Option<Self> {
        let captured = registered
            .get::<CapturedLayer>()
            .and_then(|layer| layer.captured.as_ref().map(Arc::clone));
        let loss_trigger = registered
            .get::<LossTriggerLayer>()
            .and_then(|layer| layer.trigger.as_ref().map(Arc::clone));
        let inner = VulkanBackend::with_exported_surfaces(
            HeadlessPresentation::with_surfaces(),
            Arc::new(registered),
        );
        Some(Self {
            inner,
            captured,
            loss_trigger,
        })
    }

    fn create_surface() -> VulkanWindow {
        Arc::new(HeadlessWindow)
    }
}

pub struct CapturingControl<C> {
    inner: C,
    profile: OutputProfile,
    host_target: Option<HostTarget>,
}

impl<C: SurfaceControl> SurfaceControl for CapturingControl<C> {
    type Error = C::Error;
    type Message = C::Message;

    fn receive(&mut self, message: Self::Message) {
        self.inner.receive(message);
    }

    fn presentation_time(&self, frame: &FrameTime) -> Option<Duration> {
        self.inner.presentation_time(frame)
    }

    fn prepare(&mut self, frame: &PresentFrame) -> Result<(), Self::Error> {
        self.inner.prepare(frame)
    }

    fn before_present(&mut self, frame: &PresentFrame) {
        self.inner.before_present(frame);
    }

    fn after_present(&mut self, _: FrameOutcome) {}

    fn measured(&mut self, render_cpu: Result<Duration, ThreadCpuClockError>) {
        self.inner.measured(render_cpu);
    }

    fn commit_state(&mut self, state: &SurfaceState) -> Result<CommitOutcome, Self::Error> {
        self.inner.commit_state(state)
    }
}

#[derive(Debug, thiserror::Error)]
pub enum VulkanTestDrawError<E> {
    #[error(transparent)]
    Renderer(#[from] VulkanDrawStageError<E, DmaBufStreamError>),
    #[error(transparent)]
    Capture(#[from] CaptureError),
    #[error("the capturing draw backend produced no frame image")]
    MissingCapture,
    #[error("cannot copy captured working image into host target")]
    StoreTarget(#[source] DrawError),
    #[error("the surface control refused the painted pixels")]
    Painted(#[source] E),
    #[error("simulated Vulkan device loss for replacement test")]
    SimulatedDeviceLoss,
}

impl<E: NamesNextStep> NamesNextStep for VulkanTestDrawError<E> {
    fn next_step(&self) -> NextStep {
        match self {
            Self::Renderer(error) => error.next_step(),
            Self::Capture(_) | Self::MissingCapture | Self::SimulatedDeviceLoss => {
                NextStep::ReportTheFailure
            }
            Self::StoreTarget(error) => error.next_step(),
            Self::Painted(error) => error.next_step(),
        }
    }
}

impl<C: HostFrameControl> RendererBackend<C> for VulkanTestBackend {
    type Renderer = VulkanTestRenderer<C>;
    type StartError = StartError<DmaBufStreamError>;

    fn start(
        &self,
        setup: &RendererSetup,
        start: RendererStart,
    ) -> Result<VulkanTestRenderer<C>, StartError<DmaBufStreamError>> {
        let state = self.inner.start(setup, start)?;
        Ok(VulkanTestRenderer {
            state,
            captured: self.captured.as_ref().map(Arc::clone),
            loss_trigger: self.loss_trigger.as_ref().map(Arc::clone),
            simulated_loss: false,
            shown_a_frame: false,
        })
    }

    fn start_error_is_device_lost(&self, error: &StartError<DmaBufStreamError>) -> bool {
        error.is_device_lost()
    }
}

pub struct VulkanTestRenderer<C: SurfaceControl> {
    state: RendererState<CapturingControl<C>, DmaBufStreams>,
    captured: Option<Arc<Receiver<CapturedFrame>>>,
    loss_trigger: Option<Arc<Receiver<TriggerDeviceLoss>>>,
    simulated_loss: bool,
    shown_a_frame: bool,
}

fn unwrap_attach<C>(attach: Attach<CapturingControl<C>, VulkanWindow>) -> Attach<C, VulkanWindow> {
    Attach {
        control: attach.control.inner,
        surface: attach.surface,
        window: attach.window,
        alpha: attach.alpha,
        output: attach.output,
        hdr_metadata: attach.hdr_metadata,
    }
}

impl<C: HostFrameControl> SurfaceRenderer<C, VulkanWindow, DmaBufStreams>
    for VulkanTestRenderer<C>
{
    type Error = StateError;
    type DrawError = VulkanTestDrawError<C::Error>;
    type CommitError = CommitError<C::Error>;
    type CarriedStreams = ();

    fn attach(
        &mut self,
        attach: Attach<C, VulkanWindow>,
    ) -> Result<(), Box<AttachError<StateError, C, VulkanWindow>>> {
        let profile = attach.output.profile;
        let wrapped = Attach {
            surface: attach.surface,
            window: attach.window,
            alpha: attach.alpha,
            output: attach.output,
            hdr_metadata: attach.hdr_metadata,
            control: CapturingControl {
                inner: attach.control,
                profile,
                host_target: None,
            },
        };
        self.state.attach(wrapped).map_err(|failed| {
            Box::new(AttachError {
                error: failed.error,
                attach: unwrap_attach(failed.attach),
            })
        })
    }

    fn into_reattachments(self) -> Vec<Reattach<C, VulkanWindow>> {
        self.state
            .into_reattachments()
            .into_iter()
            .map(|reattach| Reattach {
                attach: unwrap_attach(reattach.attach),
                outline: reattach.outline,
            })
            .collect()
    }

    fn take_streams(&mut self) {
        self.state.take_streams();
    }

    fn adopt_streams(&mut self, (): ()) {
        self.state.adopt_streams(());
    }

    fn retire(&mut self, surface: SurfaceId) -> Option<C> {
        self.state.retire(surface).map(|control| control.inner)
    }

    fn control_mut(&mut self, surface: SurfaceId) -> Option<&mut C> {
        self.state
            .control_mut(surface)
            .map(|control| &mut control.inner)
    }

    fn set_outline(
        &mut self,
        surface: SurfaceId,
        outline: Option<PathData>,
    ) -> Result<(), StateError> {
        self.state.set_outline(surface, outline)
    }

    fn run_on_streams(&mut self, task: StreamTask<DmaBufStreams>) {
        self.state.run_on_streams(task);
    }

    fn service_exported_surfaces(&mut self) -> ExportedSurfaceService {
        self.state.service_exported_surfaces()
    }

    fn scene_deadline(&self) -> Option<Duration> {
        self.state.scene_deadline()
    }

    fn advance_scene(
        &mut self,
        scaled_viewport: ScaledViewport,
        now: Duration,
    ) -> Result<(), StateError> {
        self.state.advance_scene(scaled_viewport, now)
    }

    fn draw(
        &mut self,
        surface: SurfaceId,
        frame: PresentFrame<'_>,
        snapshot: &SceneSnapshot,
    ) -> Result<Drawn, VulkanTestDrawError<C::Error>> {
        if self.shown_a_frame
            && let Some(trigger) = &self.loss_trigger
            && trigger
                .take_arrived()
                .is_ok_and(|events| !events.is_empty())
        {
            self.simulated_loss = true;
            return Err(VulkanTestDrawError::SimulatedDeviceLoss);
        }
        let drawn = self.state.draw(surface, frame, snapshot)?;
        if drawn.outcome == FrameOutcome::Shown {
            self.shown_a_frame = true;
            let working = self
                .captured
                .as_ref()
                .and_then(|slot| slot.take_arrived().ok())
                .and_then(|mut frames| frames.pop())
                .map(|CapturedFrame(frame)| frame)
                .ok_or(VulkanTestDrawError::MissingCapture)??;
            if let Some(control) = self.state.control_mut(surface) {
                let extent = working.extent();
                let space = host_color_space(control.profile);
                let host_target = control
                    .host_target
                    .get_or_insert_with(|| HostTarget::new(extent, space));
                if host_target.extent() != extent {
                    *host_target = HostTarget::new(extent, space);
                }
                let full_range = PixelRange {
                    columns: 0..extent.width(),
                    rows: 0..extent.height(),
                };
                host_target
                    .store_region(&working, &full_range)
                    .map_err(VulkanTestDrawError::StoreTarget)?;
                control
                    .inner
                    .painted(&frame, host_target)
                    .map_err(VulkanTestDrawError::Painted)?;
                control.inner.after_present(FrameOutcome::Shown);
            }
        } else if let Some(control) = self.state.control_mut(surface) {
            control.inner.after_present(drawn.outcome);
        }
        Ok(drawn)
    }

    fn contents(
        &self,
        surface: SurfaceId,
        scaled_viewport: ScaledViewport,
    ) -> Result<SurfaceContents, StateError> {
        self.state.contents(surface, scaled_viewport)
    }

    fn commit_state(
        &mut self,
        surface: SurfaceId,
        state: &SurfaceState,
    ) -> Result<CommitOutcome, CommitError<C::Error>> {
        self.state.commit_state(surface, state)
    }

    fn device_lost(&self) -> bool {
        self.simulated_loss || self.state.device_lost()
    }

    fn has_finished_a_frame(&self) -> bool {
        self.state.has_finished_a_frame()
    }
}
