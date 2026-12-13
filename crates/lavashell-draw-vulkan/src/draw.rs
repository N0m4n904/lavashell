// SPDX-License-Identifier: GPL-3.0-only
use crate::BACKEND_NAME;
use crate::blank_texture::BlankTexture;
use crate::error::{BackendStep, VulkanDrawError};
use crate::frame_path::{
    FramePath, RootPromotion, fall_back_unbuilt_specialized, frame_pipelines, prepare_frame_path,
    record_root_start,
};
use crate::frame_root::FrameRoot;
use crate::frame_slots::{FrameBindings, FrameCompletion, FrameSlot, FrameSlots, FrameTimer};
use crate::generation_releases::GenerationReleases;
use crate::glyph_pages::mask_staging;
use crate::instance_buffer::{DeviceInstanceSpace, reserve_space};
use crate::level_generation::{GeneratedLevels, RecordedPasses};
use crate::pipelines::Pipelines;
use crate::recorder::Recorder;
use crate::resources::GrowingBuffer;
use crate::sampled_state::SAMPLED;
use crate::shader_routing::{ShaderRouting, SubmittedFrame};
use crate::staged_uploads::{SpaceWrites, StagedUploads};
use crate::steps::{FrameData, ImageTexture, Step};
use crate::surface_state::{ResidentRootSpace, ResidentTarget, SurfaceImages};
use crate::uploaded_images::{FrameImages, UploadedImages};
use lavashell_draw::{
    CompletedFrame, DrawError, ExecutionPlan, ExternalImageId, FrameId, FrameMetrics,
    FramesInFlight, PassTimings, ThreadCpuStamp, UntimedPasses,
};
use lavashell_draw_gpu::{
    AtlasPage, FrameShading, PathTileCache, StepWalker, SurfacePacking, TimedSpan, frame_cpu_time,
};
use lavashell_error_chain::erased_failure::ErasedFailure;
use lavashell_ids::IdCounter;
use lavashell_vulkan::ExternalSampling;
use lavashell_vulkan::{
    BoundExternalImage, Commands, Device, ExternalBindings, GpuTimer, Recorded, Recording,
    SpanEdge, TimestampClock,
};
use std::collections::HashMap;
use std::sync::Arc;
use std::time::{Duration, Instant};

pub(crate) struct DrawResources {
    pub(crate) routing: ShaderRouting,
    pub(crate) device: Arc<Device>,
    pub(crate) pipelines: Pipelines,
    pass_clock: Result<TimestampClock, UntimedPasses>,
    frame: FrameData,
    frame_ids: IdCounter,
    images: UploadedImages,
    releases: GenerationReleases,
    blank: BlankTexture,
    last_submitted: Option<Instant>,
}

pub(crate) struct SurfaceFrame<'surface> {
    pub(crate) root: &'surface ResidentTarget,
    pub(crate) resident: &'surface mut ResidentRootSpace,
    pub(crate) images: &'surface mut SurfaceImages,
    pub(crate) slots: &'surface mut FrameSlots,
    pub(crate) space: &'surface mut DeviceInstanceSpace,
    pub(crate) path_tiles: &'surface mut PathTileCache,
}

pub(crate) type FrameExternals = HashMap<ExternalImageId, BoundExternalImage>;

struct RecordingInputs<'frame> {
    commands: Commands,
    bindings: FrameBindings,
    externals: &'frame FrameExternals,
    timer: Option<FrameTimer>,
    staged: &'frame StagedUploads,
    images: &'frame FrameImages,
    path: FramePath,
    promotion: RootPromotion,
}

pub(crate) struct DrawnFrame {
    pub(crate) completed: CompletedFrame,
    pub(crate) submitted_until_finished: Option<Duration>,
}

struct PreparedSubmission {
    images: FrameImages,
    generated: Option<GeneratedLevels>,
    staged: StagedUploads,
    commands: Commands,
    slot: FrameSlot,
    bindings: FrameBindings,
}

struct RecordedFrame {
    recorded: Recorded,
    passes: usize,
    draws: usize,
}

impl SurfaceFrame<'_> {
    fn start_packing(
        &mut self,
        device: &Device,
        progress: FramesInFlight,
    ) -> Result<SurfacePacking<'_, ExternalSampling, GrowingBuffer>, VulkanDrawError> {
        let atlas = (self.images.glyphs_mut()).start_frame(device, progress)?;
        self.space.start_frame();
        Ok(SurfacePacking {
            atlas,
            space: self.space,
            path_tiles: self.path_tiles,
        })
    }
}

impl DrawResources {
    pub(crate) fn new(
        pipelines: Pipelines,
        routing: ShaderRouting,
    ) -> Result<Self, VulkanDrawError> {
        let device = Arc::clone(pipelines.device());
        let pass_clock =
            (device.timestamp_clock()).map_err(|cause| UntimedPasses::DeviceWithoutTimestamps {
                backend: BACKEND_NAME,
                cause: Arc::new(ErasedFailure::of(cause)),
            });
        Ok(Self {
            blank: BlankTexture::new(&device)?,
            frame: FrameData::new(mask_staging(device.buffer_offset_alignment())?),
            pipelines,
            routing,
            device,
            pass_clock,
            frame_ids: IdCounter::default(),
            images: UploadedImages::default(),
            releases: GenerationReleases::default(),
            last_submitted: None,
        })
    }

    pub(crate) fn pass_timing(&self) -> Result<(), UntimedPasses> {
        (self.pass_clock.as_ref())
            .map(|_clock| ())
            .map_err(UntimedPasses::clone)
    }

    fn finished_timings(
        &self,
        drawn: FrameId,
        slots: &mut FrameSlots,
    ) -> Result<PassTimings, UntimedPasses> {
        self.pass_timing().map(|()| PassTimings {
            drawn,
            finished: slots.take_finished_timings(),
        })
    }

    pub(crate) fn draw(
        &mut self,
        plan: &ExecutionPlan,
        surface: &mut SurfaceFrame<'_>,
        mut root: FrameRoot<'_>,
        completion: FrameCompletion,
    ) -> Result<DrawnFrame, DrawError> {
        let start = ThreadCpuStamp::now();
        self.routing.start_frame(&mut self.pipelines);
        self.releases.join_finished()?;
        surface.slots.reclaim_finished()?;
        let progress = surface.slots.progress()?;
        let resident = *surface.resident;
        let packed_surface = surface.start_packing(&self.device, progress)?;
        let inputs = root.inputs();
        let (path, promotion) = prepare_frame_path(
            &mut self.frame,
            plan,
            &root,
            resident,
            &self.pipelines,
            packed_surface.atlas,
        )?;
        let target_format = path.target_format();
        let shading = FrameShading {
            dual_source: self.pipelines.shapes().dual_source,
            programs: &self.pipelines,
            routing: self.routing.pieces(target_format),
        };
        (self.frame)
            .pack_in_space(
                plan,
                shading,
                inputs,
                packed_surface,
                progress,
                path.working_space(),
            )
            .map_err(VulkanDrawError::from)?;
        let externals = bound_externals(root.external.bindings(), &self.frame.external_uses)?;
        let mut submission = self.prepare_submission(plan, surface, &root, (path, promotion))?;
        let uploaded_bytes = self.frame.uploaded_bytes() + submission.images.level_staged_bytes();
        let drawn =
            FrameId::numbered((self.frame_ids.next_id()).map_err(VulkanDrawError::NumberFrame)?);
        let measure_whole_frame = self.routing.observes_app_frame_gpu();
        let timer = match &self.pass_clock {
            Ok(clock) => {
                submission
                    .slot
                    .time(drawn, clock, &self.frame.timed_spans, measure_whole_frame)?
            }
            Err(_untimed_frames_carry_the_reason) => None,
        };
        let prepared = ThreadCpuStamp::now();
        let inputs = RecordingInputs {
            commands: submission.commands,
            bindings: submission.bindings,
            externals: &externals,
            timer,
            staged: &submission.staged,
            images: &submission.images,
            path,
            promotion,
        };
        let frame = self.record(plan, surface, &mut root, inputs)?;
        let submitting = Instant::now();
        let submitted = root.submit(frame.recorded)?;
        let frame_interval = (self.last_submitted.replace(submitting))
            .map(|prev| submitting.saturating_duration_since(prev));
        *surface.resident = path.next_resident(root.target.keeps_its_pixels());
        surface.images.glyphs_mut().commit_frame();
        self.images.publish(&submission.images);
        (surface.images.held_mut()).commit_frame(submission.images.images(), progress);
        surface.space.commit_frame();
        let submitted_at = ThreadCpuStamp::now();
        (surface.slots).finish(submitted, submission.slot, completion)?;
        let submitted_until_finished =
            (completion == FrameCompletion::Awaited).then(|| submitting.elapsed());
        self.routing.frame_submitted(
            &self.pipelines,
            SubmittedFrame {
                finished_a_frame: surface.slots.finished_a_frame(),
                app_frame_gpu: &surface.slots.take_finished_app_frame_gpu(),
                frame_interval,
                refresh_cycle: root.target.refresh_cycle(),
                has_timestamps: self.pass_clock.is_ok(),
            },
        );
        let generated_passes = (submission.generated.as_ref())
            .map_or_else(RecordedPasses::default, GeneratedLevels::recorded);
        if let Some(generated) = submission.generated {
            self.releases.release_once_finished(generated)?;
        }
        let metrics = FrameMetrics {
            pass_count: frame.passes + generated_passes.passes,
            draw_calls: frame.draws + generated_passes.draws,
            uploaded_bytes,
            cpu_time: frame_cpu_time([start, prepared, submitted_at, ThreadCpuStamp::now()]),
        };
        Ok(DrawnFrame {
            completed: CompletedFrame {
                metrics,
                timings: self.finished_timings(drawn, surface.slots),
            },
            submitted_until_finished,
        })
    }

    fn prepare_submission(
        &mut self,
        plan: &ExecutionPlan,
        surface: &mut SurfaceFrame<'_>,
        root: &FrameRoot<'_>,
        (path, promotion): (FramePath, RootPromotion),
    ) -> Result<PreparedSubmission, DrawError> {
        let (images, image_copies) = self.images.prepare(
            &self.device,
            &self.pipelines,
            surface.images.held(),
            &self.frame.image_uses,
            &mut self.frame.staged_bytes,
        )?;
        let target_format = path.target_format();
        if self.routing.compiles_asynchronously() {
            let missing = fall_back_unbuilt_specialized(
                &mut self.frame.steps,
                target_format,
                &self.pipelines,
            );
            if !missing.is_empty() {
                self.routing.request_compile(&self.pipelines, missing);
            }
        }
        let decodes = self.frame.clear_over_host_pixels().is_some() || promotion.decodes();
        let used: Vec<_> = (frame_pipelines(&self.frame.steps, target_format))
            .chain(root.pipelines(plan, decodes, path.encodes_output()))
            .chain(images.pipelines())
            .collect();
        self.pipelines.prepare(used.iter().copied())?;
        self.routing.record_drawn(&self.pipelines, &used);
        let offscreen = plan.offscreen_target_count();
        (surface.images).prepare(
            &self.device,
            &self.pipelines,
            target_format,
            offscreen,
            &self.frame.steps,
        )?;
        let (commands, mut slot) = surface
            .slots
            .take(&self.device, &self.pipelines.shapes().sets)?;
        let space = reserve_space(surface.space, &self.device, self.frame.space_bytes())?;
        let bindings = slot.bind(
            &self.device,
            &self.pipelines,
            &self.frame,
            &space.buffer,
            self.blank.view(),
        )?;
        let mut copies =
            (surface.images.glyphs_mut()).prepare(&self.device, &self.frame.mask_uploads)?;
        copies.extend(image_copies);
        let space = SpaceWrites::new(space, &self.frame.space_writes);
        let staged = StagedUploads::new(
            slot.stage(&self.device, self.frame.staged_bytes.as_bytes())?,
            space,
            copies,
        );
        let generated = images.generate_levels(&self.device, &self.pipelines)?;
        Ok(PreparedSubmission {
            images,
            generated,
            staged,
            commands,
            slot,
            bindings,
        })
    }

    fn record(
        &self,
        plan: &ExecutionPlan,
        surface: &SurfaceFrame<'_>,
        root: &mut FrameRoot<'_>,
        inputs: RecordingInputs<'_>,
    ) -> Result<RecordedFrame, DrawError> {
        let RecordingInputs {
            commands,
            bindings,
            externals,
            timer,
            staged,
            images,
            path,
            promotion,
        } = inputs;
        let record = VulkanDrawError::at(BackendStep::RecordFrame);
        let mut recording = commands.record().map_err(&record)?;
        self.track_resources(&mut recording, surface, root, externals, images)?;
        staged.record(&mut recording)?;
        if let Some(frame_timer) = &timer {
            (recording.reset_timer(&frame_timer.timer))
                .map_err(VulkanDrawError::at(BackendStep::TimePasses))?;
            if let Some(span) = frame_timer.whole_frame_span {
                (recording.stamp_timer(&frame_timer.timer, span, SpanEdge::Start))
                    .map_err(VulkanDrawError::at(BackendStep::TimePasses))?;
            }
        }
        let extent = plan.extent();
        let (extra_passes, extra_draws) = record_root_start(
            &self.frame,
            &mut recording,
            &self.pipelines,
            root,
            surface,
            (promotion, &extent.pixel_range()),
        )?;
        let target_format = path.target_format();
        let working = path.working_images(&self.pipelines, root, surface)?;
        let recorder = Recorder {
            recording: &mut recording,
            pipelines: &self.pipelines,
            bindings,
            images: &*surface.images,
            uploaded: images,
            externals,
            target_format,
            extent,
            passes: 0,
            draws: 0,
        };
        let mut walker = StepWalker::new(recorder, working, extent);
        let spans = &self.frame.timed_spans;
        let gpu_timer = timer.as_ref().map(|frame_timer| &frame_timer.timer);
        for (index, step) in self.frame.steps.iter().enumerate() {
            stamp_spans(
                walker.recorder().recording,
                gpu_timer,
                spans,
                index,
                SpanEdge::Start,
            )?;
            walker.record(step)?;
            stamp_spans(
                walker.recorder().recording,
                gpu_timer,
                spans,
                index + 1,
                SpanEdge::End,
            )?;
        }
        let recorder = walker.recorder();
        let (step_passes, step_draws) = (recorder.passes, recorder.draws);
        let (end_passes, end_draws) =
            path.finish_output(&mut recording, &self.pipelines, root, surface, plan)?;
        if let Some(frame_timer) = &timer
            && let Some(span) = frame_timer.whole_frame_span
        {
            (recording.stamp_timer(&frame_timer.timer, span, SpanEdge::End))
                .map_err(VulkanDrawError::at(BackendStep::TimePasses))?;
        }
        Ok(RecordedFrame {
            recorded: recording
                .finish()
                .map_err(VulkanDrawError::at(BackendStep::SubmitFrame))?,
            passes: step_passes + extra_passes + end_passes,
            draws: step_draws + extra_draws + end_draws,
        })
    }

    fn track_resources(
        &self,
        recording: &mut Recording,
        surface: &SurfaceFrame<'_>,
        root: &FrameRoot<'_>,
        externals: &FrameExternals,
        images: &FrameImages,
    ) -> Result<(), DrawError> {
        let record = VulkanDrawError::at(BackendStep::RecordFrame);
        (recording.track_resident(surface.root.resident())).map_err(&record)?;
        root.track(recording).map_err(&record)?;
        surface.images.track(recording)?;
        let uploaded_pages =
            (self.frame.mask_uploads.iter()).map(|upload| AtlasPage::of(&upload.slot));
        let read_pages = (self.frame.steps.iter())
            .flat_map(Step::runs)
            .flat_map(|run| {
                let ramp = match &run.image {
                    Some(ImageTexture::Atlas(page)) => Some(*page),
                    Some(ImageTexture::Uploaded(_) | ImageTexture::External { .. }) | None => None,
                };
                run.mask.into_iter().chain(ramp)
            });
        (surface.images.glyphs()).track_pages(recording, uploaded_pages.chain(read_pages))?;
        images.track(recording)?;
        for bound in externals.values() {
            (recording.track_resident(bound.image()))
                .and_then(|()| recording.transition(bound.image().image(), SAMPLED))
                .map_err(&record)?;
        }
        self.blank.track(recording)?;
        Ok(())
    }
}

fn bound_externals(
    bindings: &ExternalBindings,
    uses: &[ExternalImageId],
) -> Result<FrameExternals, DrawError> {
    (uses.iter())
        .map(|image| {
            let bound = (bindings.get(image))
                .ok_or_else(|| DrawError::UnboundExternalImage(image.clone()))?;
            Ok((image.clone(), bound.clone()))
        })
        .collect()
}

fn stamp_spans(
    recording: &mut Recording,
    timer: Option<&Arc<GpuTimer>>,
    spans: &[TimedSpan],
    boundary: usize,
    edge: SpanEdge,
) -> Result<(), VulkanDrawError> {
    let Some(timer) = timer else {
        return Ok(());
    };
    for (span, timed) in (0..).zip(spans) {
        let at = match edge {
            SpanEdge::Start => timed.steps.start,
            SpanEdge::End => timed.steps.end,
        };
        if at == boundary {
            (recording.stamp_timer(timer, span, edge))
                .map_err(VulkanDrawError::at(BackendStep::TimePasses))?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests;
