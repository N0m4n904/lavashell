// SPDX-License-Identifier: GPL-3.0-only
use crate::error::next_step_after;
use crate::shader::{ShaderBinding, StageInterface};
use crate::{
    ColorFormat, DescriptorKind, DescriptorSetLayout, Device, DeviceFeature, Error,
    PipelineCacheRef, RenderPass, ShaderModule, ShaderStage, ShaderStages, ValidatedShaderWords,
};
use ash::vk;
use lavashell_enum_values::FlagSet;
use lavashell_error_chain::next_step::{NamesNextStep, NextStep};
use std::num::NonZeroU32;
use std::ops::Range;
use std::sync::Arc;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PushConstantRange {
    pub stages: ShaderStages,
    pub offset: u32,
    pub size: NonZeroU32,
}

impl PushConstantRange {
    fn bytes(self) -> Range<u64> {
        let offset = u64::from(self.offset);
        offset..offset + u64::from(self.size.get())
    }

    fn shares_bytes_with(self, other: Self) -> bool {
        let (own, other) = (self.bytes(), other.bytes());
        own.start < other.end && other.start < own.end
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BlendFactor {
    Zero,
    One,
    OneMinusSourceColor,
    OneMinusSourceAlpha,
    DestinationAlpha,
    OneMinusDestinationAlpha,
    SecondSourceColor,
    SecondSourceAlpha,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BlendOp {
    Add,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct BlendEquation {
    pub source: BlendFactor,
    pub destination: BlendFactor,
    pub op: BlendOp,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Blend {
    pub color: BlendEquation,
    pub alpha: BlendEquation,
}

#[derive(Clone, Copy)]
pub struct GraphicsPipelineSpec<'a> {
    pub cache: PipelineCacheRef<'a>,
    pub vertex: &'a ShaderModule,
    pub fragment: &'a ShaderModule,
    pub blend: Option<Blend>,
}

#[derive(Debug, thiserror::Error)]
pub enum PipelineError {
    #[error(
        "push constants from offset {offset} with {size} bytes are not aligned to 4 bytes or end beyond {maximum} bytes"
    )]
    PushConstantRange {
        offset: u32,
        size: NonZeroU32,
        maximum: u32,
    },
    #[error("two push constant ranges share the {0:?} stage")]
    SharedPushConstantStage(ShaderStage),
    #[error("the push constant ranges from offset {first} and from offset {second} share bytes")]
    SharedPushConstantBytes { first: u32, second: u32 },
    #[error("the pipeline layout has {count} set layouts, but the device binds at most {maximum}")]
    SetCount { count: usize, maximum: u32 },
    #[error(
        "the {stage:?} stage uses {count} descriptors of {kind:?}, but the device allows at most {maximum}"
    )]
    StageDescriptors {
        stage: ShaderStage,
        kind: DescriptorKind,
        count: usize,
        maximum: u32,
    },
    #[error(
        "the pipeline layout has {count} descriptors of {kind:?}, but the device allows at most {maximum}"
    )]
    LayoutDescriptors {
        kind: DescriptorKind,
        count: usize,
        maximum: u32,
    },
    #[error("cannot create a pipeline layout")]
    CreateLayout(#[source] vk::Result),
    #[error(
        "the pipeline needs a {expected:?} shader in that place, but the module has {actual:?}"
    )]
    Stage {
        expected: ShaderStage,
        actual: ShaderStage,
    },
    #[error(
        "the {stage:?} shader uses binding {binding} of set {set} as {kind:?}, but the pipeline layout lacks such a binding for that stage"
    )]
    Binding {
        stage: ShaderStage,
        set: u32,
        binding: u32,
        kind: DescriptorKind,
    },
    #[error(
        "the {stage:?} shader reads {size} bytes of push constants, but the pipeline layout lacks a range from offset 0 of that size for that stage"
    )]
    PushConstants { stage: ShaderStage, size: u32 },
    #[error(
        "the vertex shader reads input location {0}, but pipelines draw without vertex buffers"
    )]
    VertexInput(u32),
    #[error("the fragment shader reads location {0}, which the vertex shader does not write")]
    FragmentInput(u32),
    #[error("the device cannot blend into {0:?}")]
    BlendFormat(ColorFormat),
    #[error("cannot create a graphics pipeline")]
    Create(#[source] vk::Result),
    #[error("the driver created no graphics pipeline")]
    NoPipeline,
}

pub struct PipelineLayout {
    device: Arc<Device>,
    handle: vk::PipelineLayout,
    set_layouts: Vec<Arc<DescriptorSetLayout>>,
    push_constants: Vec<PushConstantRange>,
}

pub struct GraphicsPipeline {
    handle: vk::Pipeline,
    layout: Arc<PipelineLayout>,
    render_pass: Arc<RenderPass>,
}

impl PipelineLayout {
    pub fn new(
        device: &Arc<Device>,
        set_layouts: Vec<Arc<DescriptorSetLayout>>,
        push_constants: Vec<PushConstantRange>,
    ) -> Result<Arc<Self>, Error> {
        for layout in &set_layouts {
            device.require_same_device(layout.device())?;
        }
        let limits = device.physical_device().properties().limits;
        for range in &push_constants {
            require_push_constant_range(*range, limits.max_push_constants_size)?;
        }
        if let Some(stage) = (ShaderStage::ALL.into_iter()).find(|stage| {
            (push_constants.iter())
                .filter(|range| range.stages.contains(*stage))
                .count()
                > 1
        }) {
            return Err(PipelineError::SharedPushConstantStage(stage).into());
        }
        require_disjoint_push_constant_bytes(&push_constants)?;
        let maximum = limits.max_bound_descriptor_sets;
        if exceeds(set_layouts.len(), maximum) {
            let count = set_layouts.len();
            return Err(PipelineError::SetCount { count, maximum }.into());
        }
        let bindings = (set_layouts.iter())
            .flat_map(|layout| layout.bindings())
            .collect::<Vec<_>>();
        require_descriptor_limits(&bindings, &limits)?;
        let handles = (set_layouts.iter())
            .map(|layout| layout.handle())
            .collect::<Vec<_>>();
        let ranges = (push_constants.iter())
            .map(|range| vk::PushConstantRange {
                stage_flags: range.stages.flags(),
                offset: range.offset,
                size: range.size.get(),
            })
            .collect::<Vec<_>>();
        let info = vk::PipelineLayoutCreateInfo::default()
            .set_layouts(&handles)
            .push_constant_ranges(&ranges);
        // SAFETY: ash 0.38 offers vkCreatePipelineLayout only as an unsafe function. The device exists as long as its
        // `Arc`, and the set layouts belong to it. Every push constant range has a size above zero, is aligned to 4
        // bytes and ends inside the limit of the device. No two ranges share a stage or a byte. The set layouts and
        // their descriptors stay inside the limits of the device.
        let handle = unsafe { device.ash().create_pipeline_layout(&info, None) }
            .map_err(PipelineError::CreateLayout)?;
        Ok(Arc::new(Self {
            device: device.clone(),
            handle,
            set_layouts,
            push_constants,
        }))
    }

    #[must_use]
    pub fn handle(&self) -> vk::PipelineLayout {
        self.handle
    }

    pub(crate) fn set_layouts(&self) -> &[Arc<DescriptorSetLayout>] {
        &self.set_layouts
    }

    pub(crate) fn push_constants(&self) -> &[PushConstantRange] {
        &self.push_constants
    }

    pub fn require_shaders(
        &self,
        vertex: &ValidatedShaderWords,
        fragment: &ValidatedShaderWords,
    ) -> Result<(), PipelineError> {
        require_interface(self, vertex.stage_interface(), fragment.stage_interface())
    }

    fn require_binding(
        &self,
        stage: ShaderStage,
        used: ShaderBinding,
    ) -> Result<(), PipelineError> {
        let declared = (usize::try_from(used.set).ok())
            .and_then(|set| self.set_layouts.get(set))
            .and_then(|layout| layout.binding(used.binding));
        match declared {
            Some((kind, stages)) if kind == used.kind && stages.contains(stage) => Ok(()),
            Some(_) | None => Err(PipelineError::Binding {
                stage,
                set: used.set,
                binding: used.binding,
                kind: used.kind,
            }),
        }
    }

    fn require_push_constants(&self, stage: ShaderStage, size: u32) -> Result<(), PipelineError> {
        let fits = (self.push_constants.iter()).any(|range| {
            range.stages.contains(stage) && range.offset == 0 && range.size.get() >= size
        });
        if fits {
            Ok(())
        } else {
            Err(PipelineError::PushConstants { stage, size })
        }
    }
}

impl Drop for PipelineLayout {
    fn drop(&mut self) {
        // SAFETY: ash 0.38 offers vkDestroyPipelineLayout only as an unsafe function. The layout belongs to the
        // device. Pipelines made with it and recordings that use it have an `Arc` of it.
        unsafe { self.device.ash().destroy_pipeline_layout(self.handle, None) };
    }
}

impl GraphicsPipeline {
    pub fn new(
        render_pass: &Arc<RenderPass>,
        layout: &Arc<PipelineLayout>,
        spec: GraphicsPipelineSpec<'_>,
    ) -> Result<Arc<Self>, Error> {
        let device = render_pass.device();
        device.require_same_device(&layout.device)?;
        device.require_same_device(spec.vertex.device())?;
        device.require_same_device(spec.fragment.device())?;
        device.require_same_device(spec.cache.device())?;
        require_interface(
            layout,
            spec.vertex.stage_interface(),
            spec.fragment.stage_interface(),
        )?;
        let blend = spec
            .blend
            .map_or_else(vk::PipelineColorBlendAttachmentState::default, |blend| {
                blend.attachment_state()
            });
        if let Some(blend) = spec.blend {
            require_blend(device, render_pass.attachment().format, blend)?;
        }
        let blend_attachments = [blend.color_write_mask(vk::ColorComponentFlags::RGBA)];
        let stages = [spec.vertex.stage_info(), spec.fragment.stage_info()];
        let vertex_input = vk::PipelineVertexInputStateCreateInfo::default();
        let input_assembly = vk::PipelineInputAssemblyStateCreateInfo::default()
            .topology(vk::PrimitiveTopology::TRIANGLE_LIST);
        let viewport = vk::PipelineViewportStateCreateInfo::default()
            .viewport_count(1)
            .scissor_count(1);
        let rasterization = vk::PipelineRasterizationStateCreateInfo::default()
            .polygon_mode(vk::PolygonMode::FILL)
            .cull_mode(vk::CullModeFlags::NONE)
            .front_face(vk::FrontFace::CLOCKWISE)
            .line_width(1.0);
        let multisample = vk::PipelineMultisampleStateCreateInfo::default()
            .rasterization_samples(vk::SampleCountFlags::TYPE_1);
        let blend =
            vk::PipelineColorBlendStateCreateInfo::default().attachments(&blend_attachments);
        let dynamic_states = [vk::DynamicState::VIEWPORT, vk::DynamicState::SCISSOR];
        let dynamic = vk::PipelineDynamicStateCreateInfo::default().dynamic_states(&dynamic_states);
        let info = vk::GraphicsPipelineCreateInfo::default()
            .stages(&stages)
            .vertex_input_state(&vertex_input)
            .input_assembly_state(&input_assembly)
            .viewport_state(&viewport)
            .rasterization_state(&rasterization)
            .multisample_state(&multisample)
            .color_blend_state(&blend)
            .dynamic_state(&dynamic)
            .layout(layout.handle())
            .render_pass(render_pass.handle())
            .subpass(0);
        // SAFETY: ash 0.38 offers vkCreateGraphicsPipelines only as an unsafe function. The render pass, the layout
        // and both shader modules belong to the device. The modules have validated SPIR-V of the vertex and the
        // fragment stage. Every binding and push constant that they use is in the layout for their stage. The vertex
        // shader reads no vertex input, and the fragment shader reads only locations that the vertex shader writes.
        // The blend state reads a second source only where the device enabled dual-source blending, and it blends
        // only into a format that the device blends into. The pipeline cache belongs to the device, was created
        // without `EXTERNALLY_SYNCHRONIZED`, and is borrowed through the call (preventing concurrent merge into an
        // owned cache). Every structure that `info` points to exists through the call.
        let created =
            unsafe { (device.ash()).create_graphics_pipelines(spec.cache.handle(), &[info], None) };
        let pipelines = created.map_err(|(_none_created, result)| PipelineError::Create(result))?;
        let handle = pipelines
            .first()
            .copied()
            .ok_or(PipelineError::NoPipeline)?;
        Ok(Arc::new(Self {
            handle,
            layout: layout.clone(),
            render_pass: render_pass.clone(),
        }))
    }

    #[must_use]
    pub fn handle(&self) -> vk::Pipeline {
        self.handle
    }

    #[must_use]
    pub fn layout(&self) -> &Arc<PipelineLayout> {
        &self.layout
    }

    #[must_use]
    pub fn render_pass(&self) -> &Arc<RenderPass> {
        &self.render_pass
    }
}

impl Drop for GraphicsPipeline {
    fn drop(&mut self) {
        // SAFETY: ash 0.38 offers vkDestroyPipeline only as an unsafe function. The pipeline belongs to the device of
        // its layout. Recordings that bind it have an `Arc` of it.
        unsafe { (self.layout.device.ash()).destroy_pipeline(self.handle, None) };
    }
}

impl BlendFactor {
    const fn factor(self) -> vk::BlendFactor {
        match self {
            Self::Zero => vk::BlendFactor::ZERO,
            Self::One => vk::BlendFactor::ONE,
            Self::OneMinusSourceColor => vk::BlendFactor::ONE_MINUS_SRC_COLOR,
            Self::OneMinusSourceAlpha => vk::BlendFactor::ONE_MINUS_SRC_ALPHA,
            Self::DestinationAlpha => vk::BlendFactor::DST_ALPHA,
            Self::OneMinusDestinationAlpha => vk::BlendFactor::ONE_MINUS_DST_ALPHA,
            Self::SecondSourceColor => vk::BlendFactor::SRC1_COLOR,
            Self::SecondSourceAlpha => vk::BlendFactor::SRC1_ALPHA,
        }
    }

    const fn reads_second_source(self) -> bool {
        match self {
            Self::SecondSourceColor | Self::SecondSourceAlpha => true,
            Self::Zero
            | Self::One
            | Self::OneMinusSourceColor
            | Self::OneMinusSourceAlpha
            | Self::DestinationAlpha
            | Self::OneMinusDestinationAlpha => false,
        }
    }
}

impl BlendOp {
    const fn op(self) -> vk::BlendOp {
        match self {
            Self::Add => vk::BlendOp::ADD,
        }
    }
}

impl Blend {
    fn attachment_state(self) -> vk::PipelineColorBlendAttachmentState {
        vk::PipelineColorBlendAttachmentState::default()
            .blend_enable(true)
            .src_color_blend_factor(self.color.source.factor())
            .dst_color_blend_factor(self.color.destination.factor())
            .color_blend_op(self.color.op.op())
            .src_alpha_blend_factor(self.alpha.source.factor())
            .dst_alpha_blend_factor(self.alpha.destination.factor())
            .alpha_blend_op(self.alpha.op.op())
    }

    const fn reads_second_source(self) -> bool {
        self.color.source.reads_second_source()
            || self.color.destination.reads_second_source()
            || self.alpha.source.reads_second_source()
            || self.alpha.destination.reads_second_source()
    }
}

impl NamesNextStep for PipelineError {
    fn next_step(&self) -> NextStep {
        match self {
            Self::CreateLayout(result) | Self::Create(result) => next_step_after(*result),
            Self::BlendFormat(_) | Self::NoPipeline => NextStep::UpdateGraphicsDriver,
            Self::PushConstantRange { .. }
            | Self::SharedPushConstantStage(_)
            | Self::SharedPushConstantBytes { .. }
            | Self::SetCount { .. }
            | Self::StageDescriptors { .. }
            | Self::LayoutDescriptors { .. }
            | Self::Stage { .. }
            | Self::Binding { .. }
            | Self::PushConstants { .. }
            | Self::VertexInput(_)
            | Self::FragmentInput(_) => NextStep::ReportTheFailure,
        }
    }
}

fn require_disjoint_push_constant_bytes(ranges: &[PushConstantRange]) -> Result<(), PipelineError> {
    let shared = (ranges.iter().enumerate())
        .flat_map(|(index, first)| {
            (ranges.iter().skip(index + 1)).map(move |second| (first, second))
        })
        .find(|&(first, second)| first.shares_bytes_with(*second));
    match shared {
        Some((first, second)) => Err(PipelineError::SharedPushConstantBytes {
            first: first.offset,
            second: second.offset,
        }),
        None => Ok(()),
    }
}

fn require_push_constant_range(
    range: PushConstantRange,
    maximum: u32,
) -> Result<(), PipelineError> {
    let aligned = range.offset.is_multiple_of(4) && range.size.get().is_multiple_of(4);
    let inside = (range.offset.checked_add(range.size.get())).is_some_and(|end| end <= maximum);
    if aligned && inside && !range.stages.is_empty() {
        Ok(())
    } else {
        Err(PipelineError::PushConstantRange {
            offset: range.offset,
            size: range.size,
            maximum,
        })
    }
}

pub(crate) fn require_descriptor_limits(
    bindings: &[(DescriptorKind, ShaderStages)],
    limits: &vk::PhysicalDeviceLimits,
) -> Result<(), PipelineError> {
    let limited = (DescriptorKind::ALL.into_iter())
        .filter_map(|kind| kind.limits(limits).map(|maxima| (kind, maxima)));
    for (kind, (per_stage, per_layout)) in limited {
        let of_kind = (bindings.iter()).filter(|(declared, _)| declared.counts_against(kind));
        let count = of_kind.clone().count();
        if exceeds(count, per_layout) {
            return Err(PipelineError::LayoutDescriptors {
                kind,
                count,
                maximum: per_layout,
            });
        }
        for stage in ShaderStage::ALL {
            let count = (of_kind.clone())
                .filter(|(_, stages)| stages.contains(stage))
                .count();
            if exceeds(count, per_stage) {
                return Err(PipelineError::StageDescriptors {
                    stage,
                    kind,
                    count,
                    maximum: per_stage,
                });
            }
        }
    }
    Ok(())
}

fn exceeds(count: usize, maximum: u32) -> bool {
    usize::try_from(maximum).is_ok_and(|maximum| count > maximum)
}

fn require_interface(
    layout: &PipelineLayout,
    vertex: StageInterface<'_>,
    fragment: StageInterface<'_>,
) -> Result<(), PipelineError> {
    for (expected, shader) in [
        (ShaderStage::Vertex, vertex),
        (ShaderStage::Fragment, fragment),
    ] {
        let actual = shader.stage;
        if actual != expected {
            return Err(PipelineError::Stage { expected, actual });
        }
        for used in &shader.interface.bindings {
            layout.require_binding(actual, *used)?;
        }
        if let Some(size) = shader.interface.push_constant_size {
            layout.require_push_constants(actual, size)?;
        }
    }
    if let Some(location) = vertex.interface.inputs.first() {
        return Err(PipelineError::VertexInput(*location));
    }
    let unwritten = (fragment.interface.inputs)
        .difference(&vertex.interface.outputs)
        .next();
    unwritten.map_or(Ok(()), |location| {
        Err(PipelineError::FragmentInput(*location))
    })
}

fn require_blend(device: &Device, format: ColorFormat, blend: Blend) -> Result<(), Error> {
    if blend.reads_second_source()
        && !device
            .features()
            .contains(DeviceFeature::DualSourceBlending)
    {
        return Err(Error::FeatureNotEnabled(DeviceFeature::DualSourceBlending));
    }
    let features = device
        .physical_device()
        .optimal_tiling_features(format.format());
    if features.contains(vk::FormatFeatureFlags::COLOR_ATTACHMENT_BLEND) {
        Ok(())
    } else {
        Err(PipelineError::BlendFormat(format).into())
    }
}
