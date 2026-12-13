// SPDX-License-Identifier: GPL-3.0-only
use crate::BACKEND_NAME;
use crate::error::{BackendStep, WebGpuDrawError};
use crate::frame_constants::{ConstantBlocks, FrameConstants};
use crate::frame_passes::{PassPlanner, PlannedFrame, UniformGroups};
use crate::glyph_pages::mask_staging;
use crate::instance_buffer::reserve_space;
use crate::output_encode::OutputImage;
use crate::pipelines::WebGpuPipelines;
use crate::recorder::{FrameTextures, Recorder};
use crate::render_target::{WebGpuRenderTarget, root_start};
use crate::shadow_masks::plan_shadow_masks;
use crate::steps::{FrameData, NoExternalImages};
use crate::surface_state::{FrameBuffers, SurfaceState};
use crate::textures::TargetTexture;
use crate::uploaded_images::{GeneratedLevels, UploadedImages};
use crate::uploads::FrameUploads;
use lavashell_draw::{
    CompletedFrame, DrawError, ExecutionPlan, FrameMetrics, FramesInFlight, ThreadCpuStamp,
    UntimedPasses,
};
use lavashell_draw_gpu::{
    FrameShading, PieceRouting, RootInputs, StepWalker, SurfacePacking, WorkingImages,
    WorkingSpace, frame_cpu_time,
};
use lavashell_error_chain::erased_failure::ErasedFailure;
use lavashell_webgpu::{CommandBuffer, CommandRecording, WebGpuDevice};
use std::sync::Arc;

pub(crate) enum FrameFailure {
    Preparing(DrawError),
    Committing(WebGpuDrawError),
}

pub(crate) struct DrawResources {
    pipelines: Arc<WebGpuPipelines>,
    frame: FrameData,
    constants: FrameConstants,
    images: UploadedImages,
    blank: TargetTexture,
    untimed: UntimedPasses,
}

impl DrawResources {
    pub(crate) fn new(pipelines: Arc<WebGpuPipelines>) -> Result<Self, WebGpuDrawError> {
        let device = pipelines.device();
        Ok(Self {
            frame: FrameData::new(mask_staging()?),
            constants: FrameConstants::new(device)?,
            images: UploadedImages::default(),
            blank: TargetTexture::blank(device)?,
            untimed: UntimedPasses::DeviceWithoutTimestamps {
                backend: BACKEND_NAME,
                cause: Arc::new(ErasedFailure::of(WebGpuDrawError::NoTimestampQueries)),
            },
            pipelines,
        })
    }

    pub(crate) fn device(&self) -> &Arc<WebGpuDevice> {
        self.pipelines.device()
    }

    pub(crate) fn pass_timing(&self) -> Result<(), UntimedPasses> {
        Err(self.untimed.clone())
    }

    pub(crate) fn require_device(&self) -> Result<(), WebGpuDrawError> {
        self.device()
            .lost()
            .map_or(Ok(()), |lost| Err(WebGpuDrawError::DeviceLost(lost)))
    }

    fn pack(
        &mut self,
        plan: &ExecutionPlan,
        target: &WebGpuRenderTarget,
        output: &OutputImage,
        surface: &mut SurfaceState,
        progress: FramesInFlight,
    ) -> Result<(), WebGpuDrawError> {
        let pipelines = &*self.pipelines;
        surface.space.start_frame();
        let packing = SurfacePacking {
            atlas: surface.glyphs.start_frame(progress),
            space: &mut surface.space,
            path_tiles: &mut surface.path_tiles,
        };
        let shading = FrameShading {
            dual_source: pipelines.dual_source(),
            programs: pipelines,
            routing: PieceRouting {
                partition: pipelines.partition(),
                workload: None,
            },
        };
        let root = RootInputs {
            external: &NoExternalImages,
            start: root_start(target.pixels()),
            output_headroom: output.headroom(),
        };
        Ok((self.frame).pack_in_space(
            plan,
            shading,
            root,
            packing,
            progress,
            WorkingSpace::LinearRec2020,
        )?)
    }

    pub(crate) fn draw(
        &mut self,
        plan: &ExecutionPlan,
        target: &WebGpuRenderTarget,
        surface: &mut SurfaceState,
    ) -> Result<CompletedFrame, FrameFailure> {
        let start = ThreadCpuStamp::now();
        let output = OutputImage::of(target)?;
        let pipelines = Arc::clone(&self.pipelines);
        let device = pipelines.device();
        let progress = surface.progress()?;
        self.pack(plan, target, &output, surface, progress)?;
        let images = self.images.prepare(
            device,
            &surface.held,
            &self.frame.image_uses,
            &mut self.frame.staged_bytes,
        )?;
        let masks = surface.glyphs.prepare(
            device,
            &self.frame.mask_uploads,
            &self.frame.shadow_mask_renders,
        )?;
        let offscreen = plan.offscreen_target_count();
        (surface.textures).prepare(device, offscreen, &self.frame.steps)?;
        let space = reserve_space(&mut surface.space, device, self.frame.space_bytes())?;
        let order_bytes: &[u8] = bytemuck::cast_slice(&self.frame.instance_order);
        let order = surface
            .instance_order
            .with_room(device, order_bytes.len())?;
        let generated = images.generated_levels(device)?;
        let prepared = ThreadCpuStamp::now();
        let planned = plan_frame_passes(
            PassInputs {
                pipelines: &pipelines,
                frame: &self.frame,
                plan,
                target,
                output: &output,
                root: &surface.root,
                textures: FrameTextures {
                    surface: &surface.textures,
                    glyphs: &surface.glyphs,
                    uploaded: &images,
                    blank: &self.blank,
                },
                generated: &generated,
            },
            self.constants.blocks(),
        )?;
        let counts = planned.counts();
        self.constants.reserve(device, &planned.constants)?;
        let buffers = FrameBuffers {
            space: &space.buffer,
            order: &order,
            constants: &self.constants,
        };
        let frame_group =
            (surface.frame_group).bind(device, &pipelines.layouts().groups, &buffers)?;
        let commands = record(
            device,
            &planned,
            UniformGroups::new(
                device,
                &pipelines.layouts().groups,
                &pipelines.layouts().linear_sampler,
                &self.constants,
                &space.buffer,
                frame_group,
            ),
        )?;
        let staged = &self.frame.staged_bytes;
        let mut uploads = FrameUploads::of_space(device, &space, &self.frame.space_writes, staged)?;
        let upload = WebGpuDrawError::at(BackendStep::UploadFrameData);
        uploads.add_buffer_writes([order.prepare_write(0, order_bytes).map_err(upload)?]);
        let constant_bytes = planned.constants.staged_bytes();
        uploads.add_buffer_writes(self.constants.prepare_write(&planned.constants)?);
        uploads.add_texture_writes(surface.glyphs.prepare_writes(&masks, staged)?);
        uploads.add_texture_writes(images.prepare_writes(staged)?);
        (uploads.submit_before(device, commands)).map_err(FrameFailure::Committing)?;
        surface.glyphs.commit_frame();
        self.images.publish(&images);
        surface.held.commit_frame(images.images(), progress);
        surface.space.commit_frame();
        surface.finish_frame();
        let submitted = ThreadCpuStamp::now();
        Ok(CompletedFrame {
            metrics: FrameMetrics {
                pass_count: counts.passes,
                draw_calls: counts.draws,
                uploaded_bytes: self.frame.uploaded_bytes().saturating_add(constant_bytes),
                cpu_time: frame_cpu_time([start, prepared, submitted, ThreadCpuStamp::now()]),
            },
            timings: Err(self.untimed.clone()),
        })
    }
}

impl From<DrawError> for FrameFailure {
    fn from(failure: DrawError) -> Self {
        Self::Preparing(failure)
    }
}

impl From<WebGpuDrawError> for FrameFailure {
    fn from(failure: WebGpuDrawError) -> Self {
        Self::Preparing(failure.into())
    }
}

struct PassInputs<'frame> {
    pipelines: &'frame WebGpuPipelines,
    frame: &'frame FrameData,
    plan: &'frame ExecutionPlan,
    target: &'frame WebGpuRenderTarget,
    output: &'frame OutputImage,
    root: &'frame TargetTexture,
    textures: FrameTextures<'frame>,
    generated: &'frame [GeneratedLevels<'frame>],
}

fn plan_frame_passes(
    inputs: PassInputs<'_>,
    blocks: ConstantBlocks,
) -> Result<PlannedFrame<'_>, DrawError> {
    let mut passes = PassPlanner::new(inputs.pipelines, blocks);
    for levels in inputs.generated {
        levels.plan(&mut passes)?;
    }
    plan_shadow_masks(
        &mut passes,
        inputs.textures.glyphs,
        &inputs.frame.shadow_mask_renders,
    )?;
    let targets: Vec<_> = std::iter::once(inputs.root)
        .chain(inputs.textures.surface.offscreen())
        .collect();
    if let Some((decoded, clear)) = inputs.frame.clear_over_host_pixels() {
        inputs
            .output
            .plan_decode(&mut passes, inputs.target, &targets[decoded].view, clear)?;
    }
    let working = WorkingImages {
        targets,
        fade_views: inputs.textures.surface.fade_views().iter().collect(),
        destination_copy: inputs.textures.surface.copy(),
    };
    let recorder = Recorder::new(&mut passes, inputs.textures, inputs.plan.extent());
    let mut walker = StepWalker::new(recorder, working, inputs.plan.extent());
    for step in &inputs.frame.steps {
        walker.record(step)?;
    }
    if let Some(region) = inputs.output.encoded_region(inputs.plan) {
        inputs
            .output
            .plan_encode(&mut passes, &inputs.root.view, inputs.target, &region)?;
    }
    Ok(passes.finish())
}

fn record<'frame>(
    device: &WebGpuDevice,
    planned: &PlannedFrame<'frame>,
    mut groups: UniformGroups<'frame>,
) -> Result<CommandBuffer, WebGpuDrawError> {
    let mut recording = CommandRecording::new(device);
    planned.record(&mut recording, &mut groups)?;
    Ok(recording.finish())
}
