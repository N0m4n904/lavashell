// SPDX-License-Identifier: GPL-3.0-only
use crate::draw::FrameExternals;
use crate::error::{BackendStep, VulkanDrawError};
use crate::frame_slots::FrameBindings;
use crate::frame_texture_sets::{SampledImage, TextureLayout, TextureViews};
use crate::output_encode::DirectTargetFramebuffers;
use crate::pipelines::{PipelineKey, Pipelines, TargetFormat};
use crate::sampled_state::SAMPLED;
use crate::steps::{DrawRun, ImageTexture};
use crate::surface_state::{ScratchTarget, SurfaceImages, TargetImage};
use crate::target_copy::CopyPass;
use crate::uploaded_images::FrameImages;
use ash::vk;
use lavashell_draw::{PixelExtent, PixelRange};
use lavashell_draw_gpu::{
    BlurDraw, CopyOutside, DrawInputs, PassLoad, RenderedPass, ScratchSlot, StepRecorder, covering,
    draw_constants, signed_coordinate,
};
use lavashell_draw_shaders::records::DrawConstants;
use lavashell_draw_shaders::{
    BlurStep, COVER_TRIANGLE_VERTICES, INSTANCE_QUAD_VERTICES, ShaderResource,
};
use lavashell_vulkan::{
    DescriptorSet, ExternalSampling, GraphicsPipeline, ImageView, Recording, RenderTarget,
    SampledLayout, ShaderStage,
};
use std::sync::Arc;

#[derive(Clone, Copy)]
pub(crate) struct DirectRenderTarget<'frame> {
    pub(crate) target: &'frame RenderTarget,
    pub(crate) framebuffers: &'frame DirectTargetFramebuffers,
}

#[derive(Clone, Copy)]
pub(crate) enum DrawTarget<'frame> {
    Image(&'frame TargetImage),
    Direct(DirectRenderTarget<'frame>),
}

pub(crate) enum SampledView<'frame> {
    Image(Arc<ImageView>),
    RenderTarget(&'frame RenderTarget),
}

pub(crate) struct Recorder<'frame> {
    pub(crate) recording: &'frame mut Recording,
    pub(crate) pipelines: &'frame Pipelines,
    pub(crate) bindings: FrameBindings<'frame>,
    pub(crate) images: &'frame SurfaceImages,
    pub(crate) uploaded: &'frame FrameImages,
    pub(crate) externals: &'frame FrameExternals,
    pub(crate) target_format: TargetFormat,
    pub(crate) extent: PixelExtent,
    pub(crate) passes: usize,
    pub(crate) draws: usize,
}

type Inputs<'layer, 'frame> = DrawInputs<'layer, SampledView<'frame>>;

pub(crate) struct PreparedDraw {
    pipeline: Arc<GraphicsPipeline>,
    frame_set: Arc<DescriptorSet>,
    texture_set: Option<Arc<DescriptorSet>>,
    constants: DrawConstants,
    instances: std::ops::Range<u32>,
    scissor: vk::Rect2D,
}

enum RenderLoad {
    Clear([f32; 4]),
    Discard,
    Load,
}

fn signed(value: u32) -> Result<i32, VulkanDrawError> {
    Ok(signed_coordinate(value)?)
}

pub(crate) fn written_area(range: &PixelRange) -> Result<Option<vk::Rect2D>, VulkanDrawError> {
    covering([range]).as_ref().map(rect_of).transpose()
}

pub(crate) fn rect_of(range: &PixelRange) -> Result<vk::Rect2D, VulkanDrawError> {
    Ok(vk::Rect2D {
        offset: vk::Offset2D {
            x: signed(range.columns.start)?,
            y: signed(range.rows.start)?,
        },
        extent: vk::Extent2D {
            width: range.columns.end.saturating_sub(range.columns.start),
            height: range.rows.end.saturating_sub(range.rows.start),
        },
    })
}

impl<'frame> StepRecorder for Recorder<'frame> {
    type Sampling = ExternalSampling;
    type Image = DrawTarget<'frame>;
    type View = SampledView<'frame>;
    type Draw = PreparedDraw;
    type Error = VulkanDrawError;

    fn view_of(&self, image: DrawTarget<'frame>) -> SampledView<'frame> {
        match image {
            DrawTarget::Image(image) => SampledView::Image(Arc::clone(image.view())),
            DrawTarget::Direct(direct) => SampledView::RenderTarget(direct.target),
        }
    }

    fn ready_to_sample(&mut self, view: &SampledView<'frame>) -> Result<(), VulkanDrawError> {
        match view {
            SampledView::Image(view) => {
                Self::recorded(self.recording.transition(view.image(), SAMPLED))
            }
            SampledView::RenderTarget(target) => {
                Self::recorded(self.recording.transition(*target, SAMPLED))
            }
        }
    }

    fn copy_range(
        &mut self,
        source: DrawTarget<'frame>,
        destination: DrawTarget<'frame>,
        range: &PixelRange,
        outside: CopyOutside,
    ) -> Result<(), VulkanDrawError> {
        let Some(area) = written_area(range)? else {
            return Ok(());
        };
        let mut copy = CopyPass {
            pipeline: self
                .pipelines
                .pipeline(PipelineKey::Copy(self.target_format))?,
            sets: &mut self.bindings.textures,
        };
        self.passes += 1;
        self.draws += 1;
        copy.record(self.recording, source, destination, area, outside)
    }

    fn scratch_view(&self, slot: ScratchSlot) -> Result<SampledView<'frame>, VulkanDrawError> {
        let target = &self.scratch()?[slot.index()];
        Ok(SampledView::Image(Arc::clone(target.framebuffer().view())))
    }

    fn blur_pass(
        &mut self,
        step: BlurStep,
        source: &SampledView<'frame>,
        slot: ScratchSlot,
        draws: &[BlurDraw<'_>],
    ) -> Result<(), VulkanDrawError> {
        let Some(covered) = covering(draws.iter().map(|draw| &draw.written)) else {
            return Ok(());
        };
        let bind = VulkanDrawError::at(BackendStep::BindFrameData);
        let mut set = self.bindings.blur.allocate()?;
        let source_image = ShaderResource::SourceImage.binding().binding;
        match source {
            SampledView::Image(view) => {
                (set.write_sampled_image(source_image, view, SampledLayout::ShaderReadOnly))
                    .map_err(&bind)?;
            }
            SampledView::RenderTarget(target) => {
                (set.write_render_target(source_image, target, SampledLayout::ShaderReadOnly))
                    .map_err(&bind)?;
            }
        }
        (set.write_storage_buffer(
            ShaderResource::SourceWords.binding().binding,
            &self.bindings.words,
        ))
        .map_err(&bind)?;
        (set.write_sampler(
            ShaderResource::SourceSampler.binding().binding,
            &self.pipelines.shapes().linear_sampler,
        ))
        .map_err(bind)?;
        let set = Arc::new(set);
        let prepared: Vec<_> = draws
            .iter()
            .map(|draw| {
                Ok((
                    rect_of(&draw.written)?,
                    draw.job.constants(draw.window, draw.destination_offset)?,
                ))
            })
            .collect::<Result<_, VulkanDrawError>>()?;
        let target = Arc::clone(self.scratch()?[slot.index()].framebuffer());
        let pipeline = self
            .pipelines
            .pipeline(PipelineKey::Blur(step, self.target_format.blur_format()))?;
        let area = Self::recorded(target.aligned_area(rect_of(&covered)?))?;
        self.passes += 1;
        self.draws += prepared.len();
        Self::recorded(
            self.recording
                .record_render_pass_over(&target, area, |pass| {
                    pass.bind_pipeline(pipeline)?;
                    pass.bind_descriptor_sets(&[&set])?;
                    for (scissor, constants) in &prepared {
                        pass.set_scissor(*scissor)?;
                        pass.push_constants(ShaderStage::Fragment, bytemuck::bytes_of(constants))?;
                        pass.draw(COVER_TRIANGLE_VERTICES, 1, 0)?;
                    }
                    Ok(())
                }),
        )
    }

    fn prepare(
        &mut self,
        run: &DrawRun,
        inputs: Inputs<'_, 'frame>,
    ) -> Result<PreparedDraw, VulkanDrawError> {
        let constants = draw_constants(self.extent, run.mode, inputs.window)?;
        let texture_set = self.texture_set(run, &inputs)?;
        Ok(PreparedDraw {
            pipeline: Arc::clone(
                self.pipelines
                    .run(run.shading, run.route, self.target_format)?,
            ),
            frame_set: Arc::clone(&self.bindings.frame_set),
            texture_set,
            constants,
            instances: run.instances.clone(),
            scissor: rect_of(&run.scissor)?,
        })
    }

    fn render(
        &mut self,
        image: DrawTarget<'frame>,
        RenderedPass {
            load,
            draws,
            written,
        }: RenderedPass<PreparedDraw>,
    ) -> Result<(), VulkanDrawError> {
        let area = rect_of(&written)?;
        self.passes += 1;
        self.draws += draws.len();
        let (pass_load, attachment_clear) = match &load {
            PassLoad::ClearRenderArea(clear) => (RenderLoad::Clear(clear.color), None),
            PassLoad::Discard => (RenderLoad::Discard, None),
            PassLoad::ClearRange(clear) => (
                RenderLoad::Load,
                Some((clear.color, rect_of(&clear.range)?)),
            ),
            PassLoad::Keep => (RenderLoad::Load, None),
        };
        let draw_all = |pass: &mut lavashell_vulkan::RenderPassRecording<'_>| {
            if let Some((color, rect)) = attachment_clear {
                pass.clear_attachment(color, rect)?;
            }
            for draw in &draws {
                pass.set_scissor(draw.scissor)?;
                pass.bind_pipeline(&draw.pipeline)?;
                match &draw.texture_set {
                    Some(texture_set) => {
                        pass.bind_descriptor_sets(&[&draw.frame_set, texture_set])?;
                    }
                    None => {
                        pass.bind_descriptor_sets(&[&draw.frame_set])?;
                    }
                }
                pass.push_constants(ShaderStage::Vertex, bytemuck::bytes_of(&draw.constants))?;
                let count = draw.instances.end - draw.instances.start;
                pass.draw(INSTANCE_QUAD_VERTICES, count, draw.instances.start)?;
            }
            Ok(())
        };
        Self::recorded(match (image, pass_load) {
            (DrawTarget::Image(image), RenderLoad::Clear(color)) => {
                let clearing = image.clearing();
                let area = Self::recorded(clearing.aligned_area(area))?;
                (self.recording).record_cleared_render_pass_over(clearing, area, color, draw_all)
            }
            (DrawTarget::Image(image), RenderLoad::Discard) => {
                let discarding = image.discarding();
                let area = Self::recorded(discarding.aligned_area(area))?;
                (self.recording).record_render_pass_over(discarding, area, draw_all)
            }
            (DrawTarget::Image(image), RenderLoad::Load) => {
                let loading = image.loading();
                let area = Self::recorded(loading.aligned_area(area))?;
                (self.recording).record_render_pass_over(loading, area, draw_all)
            }
            (DrawTarget::Direct(direct), RenderLoad::Clear(color)) => {
                let clearing = &direct.framebuffers.clearing;
                let area = Self::recorded(clearing.aligned_area(area))?;
                (self.recording)
                    .record_cleared_render_target_pass_over(clearing, area, color, draw_all)
            }
            (DrawTarget::Direct(direct), RenderLoad::Discard) => {
                let discarding = &direct.framebuffers.discarding;
                let area = Self::recorded(discarding.aligned_area(area))?;
                (self.recording).record_render_target_pass_over(discarding, area, draw_all)
            }
            (DrawTarget::Direct(direct), RenderLoad::Load) => {
                let loading = &direct.framebuffers.loading;
                let area = Self::recorded(loading.aligned_area(area))?;
                (self.recording).record_render_target_pass_over(loading, area, draw_all)
            }
        })
    }
}

impl<'frame> Recorder<'frame> {
    fn recorded<T>(result: Result<T, lavashell_vulkan::Error>) -> Result<T, VulkanDrawError> {
        result.map_err(VulkanDrawError::at(BackendStep::RecordFrame))
    }

    fn texture_set(
        &mut self,
        run: &DrawRun,
        inputs: &Inputs<'_, 'frame>,
    ) -> Result<Option<Arc<DescriptorSet>>, VulkanDrawError> {
        let Some(layout) = TextureLayout::of(run) else {
            return Ok(None);
        };
        let (images, uploaded, externals) = (self.images, self.uploaded, self.externals);
        let mask = (run.mask)
            .map(|page| images.glyphs().view(page))
            .transpose()?;
        let image = match &run.image {
            Some(ImageTexture::Uploaded(image)) => {
                Some(SampledImage::Uploaded(uploaded.view(*image)?))
            }
            Some(ImageTexture::Atlas(page)) => {
                Some(SampledImage::Uploaded(images.glyphs().view(*page)?))
            }
            Some(ImageTexture::External { image, .. }) => {
                let bound = (externals.get(image)).ok_or_else(|| {
                    VulkanDrawError::ExternalImageNotHeld {
                        image: image.clone(),
                    }
                })?;
                Some(SampledImage::External(bound.view()))
            }
            None => None,
        };
        let layer = inputs.layer.map(sampled_image_view).transpose()?;
        let destination = inputs
            .destination
            .as_ref()
            .map(sampled_image_view)
            .transpose()?;
        let views = TextureViews {
            layer,
            mask,
            image,
            destination,
        };
        self.bindings.textures.set(layout, &views).map(Some)
    }

    fn scratch(&self) -> Result<&[ScratchTarget; 2], VulkanDrawError> {
        self.images
            .scratch_for(self.target_format)
            .ok_or(VulkanDrawError::BlurWithoutScratch)
    }
}

fn sampled_image_view<'view>(
    view: &'view SampledView<'_>,
) -> Result<&'view Arc<ImageView>, VulkanDrawError> {
    match view {
        SampledView::Image(view) => Ok(view),
        SampledView::RenderTarget(_) => Err(VulkanDrawError::UnexpectedRenderTargetSample),
    }
}
