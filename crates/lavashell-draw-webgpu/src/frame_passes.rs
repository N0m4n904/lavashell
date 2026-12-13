// SPDX-License-Identifier: GPL-3.0-only
use crate::error::{BackendStep, WebGpuDrawError};
use crate::frame_constants::{ConstantBlocks, FrameConstants};
use crate::layouts::BindGroupLayouts;
use crate::pipelines::{PipelineKey, WebGpuPipelines};
use crate::view_identity::ViewIdentity;
use bytemuck::Pod;
use lavashell_draw_shaders::{
    COVER_TRIANGLE_VERTICES, FRAME_GROUP, INSTANCE_QUAD_VERTICES, ShaderResource, TEXTURE_GROUP,
};
use lavashell_webgpu::{
    BindGroup, BindGroupEntry, BindGroupLayout, BindingResource, Buffer, ClearColor, ColorLoad,
    CommandRecording, DynamicOffset, RenderPass, RenderPipeline, Sampler, TexelCopy, TexelRegion,
    Texture, TextureView, WebGpuDevice,
};
use std::collections::HashMap;
use std::collections::hash_map::Entry;
use std::ops::Range;
use std::rc::Rc;
use std::sync::Arc;

const SINGLE_INSTANCE: Range<u32> = 0..1;

pub(crate) const TRANSPARENT: ClearColor = ClearColor {
    red: 0.0,
    green: 0.0,
    blue: 0.0,
    alpha: 0.0,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) enum SourcedGroup {
    Blur,
    SingleSource,
}

pub(crate) enum DrawBindings<'frame> {
    Instances {
        textures: Option<Rc<BindGroup>>,
    },
    Sourced {
        group: SourcedGroup,
        source: &'frame TextureView,
    },
    ConstantsOnly,
}

pub(crate) struct PlannedDraw<'frame> {
    pipeline: &'frame RenderPipeline,
    bindings: DrawBindings<'frame>,
    constants: DynamicOffset,
    scissor: TexelRegion,
    vertices: u32,
    instances: Range<u32>,
}

struct PlannedRender<'frame> {
    target: &'frame TextureView,
    load: ColorLoad,
    draws: Vec<PlannedDraw<'frame>>,
}

struct PlannedCopy<'frame> {
    source: &'frame Texture,
    destination: &'frame Texture,
    region: TexelRegion,
}

enum PlannedPass<'frame> {
    Render(PlannedRender<'frame>),
    Copy(PlannedCopy<'frame>),
}

pub(crate) struct PassPlanner<'frame> {
    pub(crate) pipelines: &'frame WebGpuPipelines,
    pub(crate) constants: ConstantBlocks,
    passes: Vec<PlannedPass<'frame>>,
}

pub(crate) struct PlannedFrame<'frame> {
    passes: Vec<PlannedPass<'frame>>,
    pub(crate) constants: ConstantBlocks,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct PassCounts {
    pub(crate) passes: usize,
    pub(crate) draws: usize,
}

pub(crate) struct UniformGroups<'frame> {
    device: &'frame Arc<WebGpuDevice>,
    layouts: &'frame BindGroupLayouts,
    linear_sampler: &'frame Sampler,
    constants: &'frame FrameConstants,
    words: &'frame Buffer,
    frame: Option<&'frame BindGroup>,
    constants_only: Option<BindGroup>,
    sourced: HashMap<(SourcedGroup, ViewIdentity<'frame>), BindGroup>,
}

impl<'frame> DrawBindings<'frame> {
    pub(crate) const fn single_source(source: &'frame TextureView) -> Self {
        Self::Sourced {
            group: SourcedGroup::SingleSource,
            source,
        }
    }
}

impl<'frame> PlannedDraw<'frame> {
    pub(crate) const fn instances(
        pipeline: &'frame RenderPipeline,
        textures: Option<Rc<BindGroup>>,
        constants: DynamicOffset,
        scissor: TexelRegion,
        instances: Range<u32>,
    ) -> Self {
        Self {
            pipeline,
            bindings: DrawBindings::Instances { textures },
            constants,
            scissor,
            vertices: INSTANCE_QUAD_VERTICES,
            instances,
        }
    }
}

impl<'frame> PassPlanner<'frame> {
    pub(crate) const fn new(pipelines: &'frame WebGpuPipelines, constants: ConstantBlocks) -> Self {
        Self {
            pipelines,
            constants,
            passes: Vec::new(),
        }
    }

    pub(crate) fn cover<Constants: Pod>(
        &mut self,
        key: PipelineKey,
        bindings: DrawBindings<'frame>,
        constants: &Constants,
        scissor: TexelRegion,
    ) -> Result<PlannedDraw<'frame>, WebGpuDrawError> {
        Ok(PlannedDraw {
            pipeline: self.pipelines.pipeline(key)?,
            bindings,
            constants: self.constants.push(constants)?,
            scissor,
            vertices: COVER_TRIANGLE_VERTICES,
            instances: SINGLE_INSTANCE,
        })
    }

    pub(crate) fn render(
        &mut self,
        target: &'frame TextureView,
        load: ColorLoad,
        draws: Vec<PlannedDraw<'frame>>,
    ) {
        self.passes.push(PlannedPass::Render(PlannedRender {
            target,
            load,
            draws,
        }));
    }

    pub(crate) fn copy(
        &mut self,
        source: &'frame Texture,
        destination: &'frame Texture,
        region: TexelRegion,
    ) {
        self.passes.push(PlannedPass::Copy(PlannedCopy {
            source,
            destination,
            region,
        }));
    }

    pub(crate) fn finish(self) -> PlannedFrame<'frame> {
        PlannedFrame {
            passes: self.passes,
            constants: self.constants,
        }
    }
}

impl<'frame> UniformGroups<'frame> {
    pub(crate) fn new(
        device: &'frame Arc<WebGpuDevice>,
        layouts: &'frame BindGroupLayouts,
        linear_sampler: &'frame Sampler,
        constants: &'frame FrameConstants,
        words: &'frame Buffer,
        frame: Option<&'frame BindGroup>,
    ) -> Self {
        Self {
            device,
            layouts,
            linear_sampler,
            constants,
            words,
            frame,
            constants_only: None,
            sourced: HashMap::new(),
        }
    }

    fn frame(&self) -> Result<&'frame BindGroup, WebGpuDrawError> {
        self.frame.ok_or(WebGpuDrawError::UnboundConstants)
    }

    fn constants_only(&mut self) -> Result<&BindGroup, WebGpuDrawError> {
        if self.constants_only.is_none() {
            let constants = (self.constants.binding()).ok_or(WebGpuDrawError::UnboundConstants)?;
            let group = BindGroup::new(
                self.device,
                &self.layouts.constants_only,
                &[BindGroupEntry {
                    binding: ShaderResource::UniformConstants.binding().binding,
                    resource: constants,
                }],
            )
            .map_err(WebGpuDrawError::at(BackendStep::BindFrameData))?;
            self.constants_only = Some(group);
        }
        self.constants_only
            .as_ref()
            .ok_or(WebGpuDrawError::UnboundConstants)
    }

    fn sourced(
        &mut self,
        group: SourcedGroup,
        source: &'frame TextureView,
    ) -> Result<&BindGroup, WebGpuDrawError> {
        let missing = match self.sourced.entry((group, ViewIdentity(source))) {
            Entry::Occupied(known) => return Ok(known.into_mut()),
            Entry::Vacant(missing) => missing,
        };
        let (layout, words, sampler) = match group {
            SourcedGroup::Blur => (
                &self.layouts.blur,
                Some(self.words),
                Some(self.linear_sampler),
            ),
            SourcedGroup::SingleSource => (&self.layouts.single_source, None, None),
        };
        let constants = (self.constants.binding()).ok_or(WebGpuDrawError::UnboundConstants)?;
        Ok(missing.insert(sourced_group(
            self.device,
            layout,
            source,
            words,
            sampler,
            constants,
        )?))
    }
}

fn sourced_group(
    device: &WebGpuDevice,
    layout: &BindGroupLayout,
    source: &TextureView,
    words: Option<&Buffer>,
    sampler: Option<&Sampler>,
    constants: BindingResource<'_>,
) -> Result<BindGroup, WebGpuDrawError> {
    let words = words.map(|buffer| BindGroupEntry {
        binding: ShaderResource::SourceWords.binding().binding,
        resource: BindingResource::Buffer {
            buffer,
            offset: 0,
            size: buffer.size(),
        },
    });
    let sampler = sampler.map(|sampler| BindGroupEntry {
        binding: ShaderResource::SourceSampler.binding().binding,
        resource: BindingResource::Sampler(sampler),
    });
    let entries: Vec<_> = [
        BindGroupEntry {
            binding: ShaderResource::SourceImage.binding().binding,
            resource: BindingResource::TextureView(source),
        },
        BindGroupEntry {
            binding: ShaderResource::UniformConstants.binding().binding,
            resource: constants,
        },
    ]
    .into_iter()
    .chain(words)
    .chain(sampler)
    .collect();
    BindGroup::new(device, layout, &entries)
        .map_err(WebGpuDrawError::at(BackendStep::BindFrameData))
}

fn record_draw<'frame>(
    pass: &mut RenderPass<'_>,
    draw: &PlannedDraw<'frame>,
    groups: &mut UniformGroups<'frame>,
) -> Result<(), WebGpuDrawError> {
    let bind = WebGpuDrawError::at(BackendStep::BindFrameData);
    pass.set_pipeline(draw.pipeline);
    match &draw.bindings {
        DrawBindings::Instances { textures } => {
            (pass.set_bind_group(FRAME_GROUP, groups.frame()?, [draw.constants])).map_err(&bind)?;
            if let Some(textures) = textures {
                (pass.set_bind_group(TEXTURE_GROUP, textures, [])).map_err(&bind)?;
            }
        }
        DrawBindings::Sourced { group, source } => {
            let sourced = groups.sourced(*group, source)?;
            (pass.set_bind_group(FRAME_GROUP, sourced, [draw.constants])).map_err(&bind)?;
        }
        DrawBindings::ConstantsOnly => {
            let constants_only = groups.constants_only()?;
            (pass.set_bind_group(FRAME_GROUP, constants_only, [draw.constants])).map_err(&bind)?;
        }
    }
    pass.set_scissor(draw.scissor);
    let count = draw.instances.end.saturating_sub(draw.instances.start);
    pass.draw(draw.vertices, count, draw.instances.start);
    Ok(())
}

impl<'frame> PlannedFrame<'frame> {
    pub(crate) fn counts(&self) -> PassCounts {
        (self.passes.iter())
            .filter_map(|pass| match pass {
                PlannedPass::Render(render) => Some(render.draws.len()),
                PlannedPass::Copy(_) => None,
            })
            .fold(PassCounts::default(), |counts, draws| PassCounts {
                passes: counts.passes + 1,
                draws: counts.draws + draws,
            })
    }

    pub(crate) fn record(
        &self,
        recording: &mut CommandRecording,
        groups: &mut UniformGroups<'frame>,
    ) -> Result<(), WebGpuDrawError> {
        let record = WebGpuDrawError::at(BackendStep::RecordFrame);
        for pass in &self.passes {
            match pass {
                PlannedPass::Copy(copy) => recording
                    .copy_texture(TexelCopy {
                        source: copy.source,
                        source_origin: copy.region.origin,
                        destination: copy.destination,
                        destination_origin: copy.region.origin,
                        size: copy.region.size,
                    })
                    .map_err(&record)?,
                PlannedPass::Render(render) => {
                    let mut pass =
                        (recording.render_pass(render.target, render.load)).map_err(&record)?;
                    for draw in &render.draws {
                        record_draw(&mut pass, draw, groups)?;
                    }
                }
            }
        }
        Ok(())
    }
}
