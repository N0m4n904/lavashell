// SPDX-License-Identifier: GPL-3.0-only
use crate::Error;
use crate::stream::RendererStreams;
use crate::vulkan::{Completion, ForeignImport, ForeignImporter, VulkanRenderer};
use ash::vk;
use lavashell_actor::Outlet;
use lavashell_core::prelude::{Presented, StreamId};
use lavashell_core::scene::tree::LeafContent;
use lavashell_draw::{ExternalColor, PixelRange};
use lavashell_error_chain::InOrder;
use lavashell_error_chain::next_step::{NamesNextStep, NextStep};
use lavashell_ids::IdCounter;
use lavashell_platform::{
    BufferIndex, ExportedAccess, ExportedBacking, ExportedDmaBuf, ExportedFormat, ExportedPlane,
    ExportedSurface, ExportedSurfaceCommand, ExportedSurfaceEvent, ExportedSurfaceQueue,
    ExportedSurfaceRefusal, ExportedSurfaceService, ExportedSurfaceSpec, FormatModifier,
    RenderNodeId, SurfaceGeneration,
};
use lavashell_renderer::{
    BufferQueue, CompletionStatus, Completions, FailureList, FrameDevice, FrameImporter,
    FrameSampler, FrameSource, ImportHandBack, LatchAccess, LatchedFrames, MultipleFailures,
    Painter, ProducedFrame, Sampling, Stream, StreamBackend, StreamFrames, Taken,
};
use lavashell_vulkan::{
    DRM_FORMAT_MOD_LINEAR, Device, DmaBufAccess, DmaBufBuffer, DmaBufError, DmaBufPlan,
    DrmRenderNode, ExternalSampling,
};
use std::cell::RefCell;
use std::collections::{HashMap, VecDeque};
use std::convert::Infallible;
use std::io;
use std::os::fd::OwnedFd;
use std::rc::{Rc, Weak};
use std::sync::Arc;

#[derive(Debug, thiserror::Error)]
pub enum DmaBufStreamError {
    #[error("cannot duplicate a dma-buf release fence")]
    CopyReleaseFence(#[source] io::Error),
    #[error("cannot import a dma-buf surface for sampling")]
    Import(#[source] Error),
    #[error("cannot hand dma-buf surfaces back to foreign ownership")]
    HandBack(#[source] Error),
    #[error("cannot record GPU completion for dma-buf release")]
    SubmitCompletion(#[source] Error),
    #[error("cannot read GPU completion status for dma-buf release")]
    CompletionStatus(#[source] Error),
    #[error("cannot retire completed dma-buf imports")]
    Retire(#[source] Error),
    #[error("{}", InOrder(.0))]
    Several(Vec<Self>),
}

impl From<Infallible> for DmaBufStreamError {
    fn from(never: Infallible) -> Self {
        match never {}
    }
}

impl MultipleFailures for DmaBufStreamError {
    fn several(failures: Vec<Self>) -> Self {
        Self::Several(failures)
    }

    fn into_failures(self) -> Vec<Self> {
        match self {
            Self::Several(failures) => failures,
            failure => vec![failure],
        }
    }
}

impl NamesNextStep for DmaBufStreamError {
    fn next_step(&self) -> NextStep {
        match self {
            Self::CopyReleaseFence(_) => NextStep::FreeSystemResources,
            Self::Import(error)
            | Self::HandBack(error)
            | Self::SubmitCompletion(error)
            | Self::CompletionStatus(error)
            | Self::Retire(error) => error.next_step(),
            Self::Several(failures) => failures.next_step(),
        }
    }
}

pub struct DmaBufStreams {
    queue: Option<ExportedSurfaceQueue>,
    active: Option<ActiveDmaBufStreams>,
    empty_frames: StreamFrames,
}

struct ActiveDmaBufStreams {
    device: Arc<Device>,
    host_render_node: Option<RenderNodeId>,
    frames: LatchedFrames<DmaBufImporter>,
    surfaces: HashMap<StreamId, Stream<DmaBufFrameSource>>,
    surface_keys: IdCounter,
}

impl DmaBufStreams {
    #[must_use]
    pub(crate) fn new(gpu: &VulkanRenderer, queue: Option<ExportedSurfaceQueue>) -> Self {
        let active = match gpu.dma_buf_importer() {
            Ok(importer) => {
                let host_render_node = match gpu.device().physical_device().drm_render_node() {
                    Ok(node) => node.map(|node| RenderNodeId(DrmRenderNode::linux_device_id(node))),
                    Err(error) => {
                        log::warn!(
                            "cannot query host DRM render node; GPU surfaces will restrict to linear: {error}"
                        );
                        None
                    }
                };
                Some(ActiveDmaBufStreams {
                    device: Arc::clone(gpu.device()),
                    host_render_node,
                    frames: LatchedFrames::new(DmaBufImporter(importer)),
                    surfaces: HashMap::new(),
                    surface_keys: IdCounter::default(),
                })
            }
            Err(error) => {
                log::debug!(
                    "the graphics device does not support dma-buf surface hand-out: {error}"
                );
                None
            }
        };
        Self {
            queue,
            active,
            empty_frames: StreamFrames::default(),
        }
    }

    fn drain_commands(&mut self) {
        let Some(queue) = &self.queue else {
            return;
        };
        let Some(active) = &mut self.active else {
            queue.close();
            self.queue = None;
            return;
        };
        if let Ok(commands) = queue.take_arrived() {
            for command in commands {
                active.handle(command);
            }
        } else {
            log::debug!("exported surface queue closed while dma-buf streams were active");
            self.queue = None;
        }
    }
}

impl StreamBackend for DmaBufStreams {
    type Gpu = VulkanRenderer;
    type Import = ForeignImport;
    type Error = DmaBufStreamError;

    fn draw<T>(
        &mut self,
        gpu: &mut VulkanRenderer,
        painter: &mut Painter,
        tree: Presented<'_>,
        draw: impl FnOnce(FrameDevice<'_, VulkanRenderer, ForeignImport>) -> T,
    ) -> (T, Result<(), DmaBufStreamError>) {
        self.drain_commands();
        let Some(active) = &mut self.active else {
            let device = FrameDevice {
                gpu,
                painter,
                streams: &self.empty_frames,
                imports: Vec::new(),
            };
            return (draw(device), Ok(()));
        };
        let mut failures = FailureList::default();
        failures.add(active.latch_for_tree(painter, tree));
        let (drawn, streams) = active.frames.draw(gpu, painter, tree, draw);
        failures.add(streams);
        gpu.poll_retired();
        (drawn, failures.into_result())
    }
}

impl RendererStreams for DmaBufStreams {
    type Carried = ();

    fn take_streams(&mut self) {
        let Some(active) = &mut self.active else {
            return;
        };
        for (stream_id, stream) in active.surfaces.drain() {
            if stream
                .source()
                .events
                .push(ExportedSurfaceEvent::Lost { stream: stream_id })
                .is_err()
            {
                log::debug!("the host disconnected before receiving a dma-buf surface loss notice");
            }
        }
    }

    fn adopt_streams(&mut self, (): ()) {}

    fn service_exported_surfaces(&mut self) -> ExportedSurfaceService {
        if self.active.is_none() {
            if let Some(queue) = self.queue.take() {
                queue.close();
            }
            return ExportedSurfaceService::Unsupported;
        }
        self.drain_commands();
        ExportedSurfaceService::Serviced
    }
}

impl ActiveDmaBufStreams {
    fn handle(&mut self, command: ExportedSurfaceCommand) {
        match command {
            ExportedSurfaceCommand::Create {
                spec,
                events,
                reply,
            } => {
                let outcome = self.create(&spec, events);
                let created_stream = outcome.as_ref().ok().map(|surface| surface.stream.clone());
                if reply.push(outcome).is_err() {
                    if let Some(stream) = created_stream {
                        self.destroy(&stream);
                    }
                    log::debug!(
                        "the caller dropped before receiving the allocated dma-buf surface"
                    );
                }
            }
            ExportedSurfaceCommand::Present {
                stream,
                generation,
                buffer,
                color,
            } => self.present(&stream, generation, buffer, color),
            ExportedSurfaceCommand::Recolor {
                stream,
                generation,
                color,
            } => self.recolor(&stream, generation, color),
            ExportedSurfaceCommand::Destroy { stream } => self.destroy(&stream),
        }
    }

    fn create(
        &mut self,
        spec: &ExportedSurfaceSpec,
        events: Outlet<ExportedSurfaceEvent>,
    ) -> Result<ExportedSurface, ExportedSurfaceRefusal> {
        let format = vulkan_format(spec.format);
        let access = match spec.access {
            ExportedAccess::Cpu => DmaBufAccess::Cpu,
            ExportedAccess::Gpu => DmaBufAccess::Gpu,
        };
        let extent = vk::Extent2D {
            width: spec.width.get(),
            height: spec.height.get(),
        };
        let allowed = resolve_allowed_modifiers(
            spec.access,
            spec.allowed_modifiers.as_deref(),
            spec.guest_render_node,
            self.host_render_node,
        )?;
        let plan = DmaBufPlan::resolve(
            &self.device,
            format,
            extent,
            vk::ImageUsageFlags::SAMPLED,
            access,
            allowed.as_deref(),
        )
        .map_err(refusal_of)?;
        let (modifier, allocated) = plan.allocate_set(spec.buffers).map_err(refusal_of)?;
        let count = allocated.len();
        let mut buffers = Vec::with_capacity(count);
        let mut exported = Vec::with_capacity(count);
        for buffer in allocated {
            let fd = buffer.export_fd().map_err(refusal_of)?;
            let planes = buffer
                .layout()
                .planes
                .iter()
                .map(|plane| ExportedPlane {
                    offset: plane.offset,
                    row_stride: plane.row_stride,
                })
                .collect();
            buffers.push(Arc::new(buffer));
            exported.push(ExportedDmaBuf { fd, planes });
        }
        let surface_key = match self.surface_keys.next_id() {
            Ok(key) => StreamKey(key),
            Err(exhausted) => {
                log::error!("dma-buf surface keys exhausted: {exhausted}");
                return Err(ExportedSurfaceRefusal::Unavailable);
            }
        };
        let crop = PixelRange {
            columns: 0..spec.width.get(),
            rows: 0..spec.height.get(),
        };
        let id = StreamId::default();
        let stream = Stream::with_id(
            id.clone(),
            DmaBufFrameSource {
                surface_key,
                stream_id: id.clone(),
                crop,
                buffers,
                leases: Rc::new(RefCell::new(vec![0; count])),
                events,
                alive: Rc::new(()),
                pending: VecDeque::new(),
                latched_generation: SurfaceGeneration::default(),
                current_buffer: None,
                target_generation: SurfaceGeneration::default(),
            },
        );
        if self.surfaces.insert(id.clone(), stream).is_some() {
            log::error!("replaced an existing dma-buf stream entry for {id:?}");
        }
        Ok(ExportedSurface {
            stream: id,
            backing: ExportedBacking::DmaBuf {
                modifier: FormatModifier(modifier),
                buffers: exported,
            },
        })
    }

    fn present(
        &mut self,
        stream: &StreamId,
        generation: SurfaceGeneration,
        buffer: BufferIndex,
        color: ExternalColor,
    ) {
        let Some(entry) = self.surfaces.get_mut(stream) else {
            log::debug!(
                "ignored present for unknown or already-destroyed dma-buf stream {stream:?}"
            );
            return;
        };
        entry
            .source_mut()
            .enqueue_present(generation, buffer, color);
    }

    fn recolor(&mut self, stream: &StreamId, generation: SurfaceGeneration, color: ExternalColor) {
        let Some(entry) = self.surfaces.get_mut(stream) else {
            log::debug!(
                "ignored recolor for unknown or already-destroyed dma-buf stream {stream:?}"
            );
            return;
        };
        entry.source_mut().enqueue_recolor(generation, color);
    }

    fn destroy(&mut self, stream: &StreamId) {
        if let Some(removed) = self.surfaces.remove(stream) {
            drop(removed);
            self.frames.detach(stream);
        }
    }

    fn latch_for_tree(
        &mut self,
        painter: &Painter,
        tree: Presented<'_>,
    ) -> Result<(), DmaBufStreamError> {
        let mut requested: HashMap<StreamId, SurfaceGeneration> = HashMap::new();
        for leaf in tree.paint_order().leaves() {
            if let LeafContent::Stream(stream) = leaf.content {
                let image = stream.image();
                let generation = SurfaceGeneration(image.generation);
                let entry = requested.entry(image.stream.clone()).or_default();
                if generation > *entry {
                    *entry = generation;
                }
            }
        }
        let mut failures = FailureList::default();
        for (stream_id, stream) in &mut self.surfaces {
            if let Some(&target) = requested.get(stream_id) {
                if stream.source().latched_generation < target {
                    stream.source_mut().target_generation = target;
                    failures.add(self.frames.latch(painter, stream).map(drop));
                }
            } else {
                stream.source_mut().drop_superseded_unshown();
            }
        }
        failures.into_result()
    }
}

fn resolve_allowed_modifiers(
    access: ExportedAccess,
    allowed: Option<&[FormatModifier]>,
    guest_render_node: Option<RenderNodeId>,
    host_render_node: Option<RenderNodeId>,
) -> Result<Option<Vec<u64>>, ExportedSurfaceRefusal> {
    match access {
        ExportedAccess::Cpu => Ok(Some(vec![DRM_FORMAT_MOD_LINEAR])),
        ExportedAccess::Gpu => {
            let same_render_node = matches!((guest_render_node, host_render_node), (Some(guest), Some(host)) if guest == host);
            if same_render_node {
                return Ok(allowed.map(|list| list.iter().map(|modifier| modifier.0).collect()));
            }
            if let Some(list) = allowed
                && !list.contains(&FormatModifier::LINEAR)
            {
                return Err(ExportedSurfaceRefusal::UnsupportedFormat);
            }
            Ok(Some(vec![DRM_FORMAT_MOD_LINEAR]))
        }
    }
}

fn vulkan_format(format: ExportedFormat) -> vk::Format {
    match format {
        ExportedFormat::Rgba8 => vk::Format::R8G8B8A8_UNORM,
        ExportedFormat::Rgb10A2 => vk::Format::A2B10G10R10_UNORM_PACK32,
        ExportedFormat::RgbaF16 => vk::Format::R16G16B16A16_SFLOAT,
    }
}

fn refusal_of(error: DmaBufError) -> ExportedSurfaceRefusal {
    match error {
        DmaBufError::UnsupportedFormat(_) => ExportedSurfaceRefusal::UnsupportedFormat,
        DmaBufError::LargerThanDevice(_) => ExportedSurfaceRefusal::LargerThanDevice,
        DmaBufError::OutOfDeviceMemory => ExportedSurfaceRefusal::OutOfDeviceMemory,
        other => {
            log::warn!("dma-buf surface allocation failed: {other}");
            ExportedSurfaceRefusal::Unavailable
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
struct StreamKey(u64);

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
struct DmaBufBufferKey {
    surface: StreamKey,
    buffer: BufferIndex,
}

#[derive(Clone)]
struct SurfaceAlive(Weak<()>);

impl BufferQueue for SurfaceAlive {
    fn exists(&self) -> bool {
        self.0.strong_count() > 0
    }
}

struct QueuedDmaBufFrame {
    surface_key: StreamKey,
    stream: StreamId,
    buffer_index: BufferIndex,
    generation: SurfaceGeneration,
    buffer: Arc<DmaBufBuffer>,
    crop: PixelRange,
    color: ExternalColor,
    alive: SurfaceAlive,
    leases: Rc<RefCell<Vec<u32>>>,
    events: Outlet<ExportedSurfaceEvent>,
}

impl ProducedFrame for QueuedDmaBufFrame {
    type BufferKey = DmaBufBufferKey;
    type Queue = SurfaceAlive;
    type ReleaseFence = OwnedFd;

    fn buffer_key(&self) -> DmaBufBufferKey {
        DmaBufBufferKey {
            surface: self.surface_key,
            buffer: self.buffer_index,
        }
    }

    fn queue(&self) -> &SurfaceAlive {
        &self.alive
    }

    fn crop(&self) -> PixelRange {
        self.crop.clone()
    }

    fn color(&self) -> ExternalColor {
        self.color
    }

    fn generation(&self) -> Option<u64> {
        Some(self.generation.0)
    }

    fn release(self, after: Option<OwnedFd>) {
        let mut leases = self.leases.borrow_mut();
        if let Some(count) = leases.get_mut(self.buffer_index.as_usize()) {
            *count = count.saturating_sub(1);
            if *count == 0
                && self.alive.exists()
                && self
                    .events
                    .push(ExportedSurfaceEvent::BufferReleased {
                        stream: self.stream,
                        buffer: self.buffer_index,
                        after,
                    })
                    .is_err()
            {
                log::debug!("the guest disconnected before receiving a dma-buf buffer release");
            }
        }
    }
}

struct DmaBufFrameSource {
    surface_key: StreamKey,
    stream_id: StreamId,
    crop: PixelRange,
    buffers: Vec<Arc<DmaBufBuffer>>,
    leases: Rc<RefCell<Vec<u32>>>,
    events: Outlet<ExportedSurfaceEvent>,
    alive: Rc<()>,
    pending: VecDeque<QueuedDmaBufFrame>,
    latched_generation: SurfaceGeneration,
    current_buffer: Option<BufferIndex>,
    target_generation: SurfaceGeneration,
}

impl DmaBufFrameSource {
    fn enqueue_present(
        &mut self,
        generation: SurfaceGeneration,
        buffer_index: BufferIndex,
        color: ExternalColor,
    ) {
        let Some(buffer) = self.buffers.get(buffer_index.as_usize()).cloned() else {
            log::error!(
                "ignored present for out-of-range buffer {buffer_index:?} on stream {:?}",
                self.stream_id
            );
            return;
        };
        if let Some(count) = self.leases.borrow_mut().get_mut(buffer_index.as_usize()) {
            *count = count.saturating_add(1);
        }
        self.current_buffer = Some(buffer_index);
        self.pending.push_back(QueuedDmaBufFrame {
            surface_key: self.surface_key,
            stream: self.stream_id.clone(),
            buffer_index,
            generation,
            buffer,
            crop: self.crop.clone(),
            color,
            alive: SurfaceAlive(Rc::downgrade(&self.alive)),
            leases: Rc::clone(&self.leases),
            events: self.events.clone(),
        });
    }

    fn enqueue_recolor(&mut self, generation: SurfaceGeneration, color: ExternalColor) {
        if let Some(buffer_index) = self.current_buffer {
            self.enqueue_present(generation, buffer_index, color);
        }
    }

    fn drop_superseded_unshown(&mut self) {
        while self.pending.len() > 1
            && let Some(older) = self.pending.pop_front()
        {
            older.release(None);
        }
    }
}

impl FrameSource for DmaBufFrameSource {
    type Frame = QueuedDmaBufFrame;
    type Error = Infallible;

    fn take_newest(&mut self, _: &LatchAccess) -> Result<Taken<QueuedDmaBufFrame>, Infallible> {
        let mut chosen: Option<QueuedDmaBufFrame> = None;
        while self
            .pending
            .front()
            .is_some_and(|frame| frame.generation <= self.target_generation)
        {
            if let Some(next) = self.pending.pop_front()
                && let Some(replaced) = chosen.replace(next)
            {
                replaced.release(None);
            }
        }
        match chosen {
            Some(frame) => {
                self.latched_generation = frame.generation;
                Ok(Taken::Frame(frame))
            }
            None => Ok(Taken::Nothing),
        }
    }

    fn record_latch(&mut self, _: &LatchAccess, _: &QueuedDmaBufFrame) {}

    fn take_removed_buffers(
        &mut self,
        _: &LatchAccess,
    ) -> impl Iterator<Item = Result<DmaBufBufferKey, Infallible>> {
        std::iter::empty()
    }
}

struct DmaBufImporter(ForeignImporter);

impl Completions for DmaBufImporter {
    type Completion = Completion;
    type Error = DmaBufStreamError;

    fn status(&self, completion: &Completion) -> Result<CompletionStatus, DmaBufStreamError> {
        completion
            .poll_status()
            .map_err(DmaBufStreamError::CompletionStatus)
    }
}

impl FrameSampler for DmaBufImporter {
    type Frame = QueuedDmaBufFrame;
    type Sampled = Arc<DmaBufBuffer>;

    fn sample(
        &self,
        frame: &QueuedDmaBufFrame,
    ) -> Result<Sampling<Arc<DmaBufBuffer>>, DmaBufStreamError> {
        Ok(Sampling::Sampled(Arc::clone(&frame.buffer)))
    }

    fn copy_release_fence(&self, fence: &OwnedFd) -> Result<OwnedFd, DmaBufStreamError> {
        fence
            .try_clone()
            .map_err(DmaBufStreamError::CopyReleaseFence)
    }
}

impl FrameImporter for DmaBufImporter {
    type Gpu = VulkanRenderer;
    type Import = ForeignImport;

    fn import(&self, sampled: &Arc<DmaBufBuffer>) -> Result<ForeignImport, DmaBufStreamError> {
        let resident = sampled.resident(vk::ImageLayout::SHADER_READ_ONLY_OPTIMAL);
        self.0
            .adopt_resident(resident, ExternalSampling::Rgba)
            .map_err(DmaBufStreamError::Import)
    }

    fn sampled_color(&self, import: &ForeignImport, produced: ExternalColor) -> ExternalColor {
        import.sampled_color(produced)
    }
}

impl ImportHandBack for DmaBufImporter {
    fn release(
        &mut self,
        gpu: &mut VulkanRenderer,
        imports: &[Rc<ForeignImport>],
    ) -> Result<Option<OwnedFd>, DmaBufStreamError> {
        let queue = gpu.queue_mut().map_err(DmaBufStreamError::HandBack)?;
        self.0
            .release(queue, imports.iter().map(Rc::as_ref))
            .map_err(DmaBufStreamError::HandBack)
    }

    fn completion(&self, gpu: &mut VulkanRenderer) -> Result<Completion, DmaBufStreamError> {
        let queue = gpu
            .queue_mut()
            .map_err(DmaBufStreamError::SubmitCompletion)?;
        self.0
            .completion(queue)
            .map_err(DmaBufStreamError::SubmitCompletion)
    }

    fn poll(&mut self, gpu: &mut VulkanRenderer) -> Result<(), DmaBufStreamError> {
        let queue = gpu.queue_mut().map_err(DmaBufStreamError::Retire)?;
        (self.0.poll(queue)).map_err(DmaBufStreamError::Retire)
    }
}

#[cfg(test)]
mod tests;
