// SPDX-License-Identifier: GPL-3.0-only
use crate::error::{BackendStep, WebGpuDrawError};
use crate::steps::Shading;
use lavashell_draw_shaders::{BlendRoute, FRAME_GROUP, ShaderResource, TEXTURE_GROUP, TextureSlot};
use lavashell_enum_values::FlagSet;
use lavashell_webgpu::{
    AddressMode, BindGroupLayout, BindGroupLayoutEntry, BindingLayout, BufferBindingKind,
    BufferOffset, Filter, PipelineLayout, SampledTextureKind, Sampler, SamplerBindingKind,
    SamplerDescription, ShaderStage, ShaderStages, WebGpuDevice,
};

pub(crate) struct BindGroupLayouts {
    pub(crate) frame: BindGroupLayout,
    pub(crate) textures: BindGroupLayout,
    pub(crate) blur: BindGroupLayout,
    pub(crate) single_source: BindGroupLayout,
    pub(crate) constants_only: BindGroupLayout,
}

struct PipelineLayouts {
    untextured: PipelineLayout,
    textured: PipelineLayout,
    blur: PipelineLayout,
    single_source: PipelineLayout,
    constants_only: PipelineLayout,
}

pub(crate) struct Layouts {
    pub(crate) groups: BindGroupLayouts,
    pub(crate) linear_sampler: Sampler,
    pipelines: PipelineLayouts,
}

const fn entry(
    resource: ShaderResource,
    visibility: ShaderStages,
    layout: BindingLayout,
) -> BindGroupLayoutEntry {
    BindGroupLayoutEntry {
        binding: resource.binding().binding,
        visibility,
        layout,
    }
}

const READ_ONLY_STORAGE: BindingLayout = BindingLayout::Buffer {
    kind: BufferBindingKind::ReadOnlyStorage,
    offset: BufferOffset::Fixed,
};

const DYNAMIC_UNIFORM: BindingLayout = BindingLayout::Buffer {
    kind: BufferBindingKind::Uniform,
    offset: BufferOffset::Dynamic,
};

const UNFILTERED_TEXTURE: BindingLayout =
    BindingLayout::SampledTexture(SampledTextureKind::UnfilterableFloat);

const FILTERED_TEXTURE: BindingLayout = BindingLayout::SampledTexture(SampledTextureKind::Float);

const FILTERING_SAMPLER: BindingLayout = BindingLayout::Sampler(SamplerBindingKind::Filtering);

impl BindGroupLayouts {
    fn new(device: &WebGpuDevice) -> Result<Self, WebGpuDrawError> {
        let all_stages = ShaderStages::new(ShaderStage::ALL);
        let fragment = ShaderStages::new([ShaderStage::Fragment]);
        let constants = |visibility| {
            entry(
                ShaderResource::UniformConstants,
                visibility,
                DYNAMIC_UNIFORM,
            )
        };
        let source = entry(ShaderResource::SourceImage, fragment, UNFILTERED_TEXTURE);
        let slot_layout = |slot| match slot {
            TextureSlot::Destination => UNFILTERED_TEXTURE,
            TextureSlot::Layer | TextureSlot::Mask | TextureSlot::Image => FILTERED_TEXTURE,
        };
        let slot_stages = |slot| match slot {
            TextureSlot::Mask => all_stages,
            TextureSlot::Layer | TextureSlot::Destination | TextureSlot::Image => fragment,
        };
        let textures: Vec<_> = (TextureSlot::ALL.into_iter())
            .map(|slot| {
                entry(
                    ShaderResource::Texture(slot),
                    slot_stages(slot),
                    slot_layout(slot),
                )
            })
            .chain([entry(
                ShaderResource::LinearSampler,
                fragment,
                FILTERING_SAMPLER,
            )])
            .collect();
        let layout = |entries: &[BindGroupLayoutEntry]| {
            BindGroupLayout::new(device, entries)
                .map_err(WebGpuDrawError::at(BackendStep::CreateLayouts))
        };
        Ok(Self {
            frame: layout(&[
                entry(ShaderResource::FrameWords, all_stages, READ_ONLY_STORAGE),
                entry(ShaderResource::InstanceOrder, all_stages, READ_ONLY_STORAGE),
                constants(all_stages),
            ])?,
            textures: layout(&textures)?,
            blur: layout(&[
                entry(ShaderResource::SourceImage, fragment, FILTERED_TEXTURE),
                entry(ShaderResource::SourceWords, fragment, READ_ONLY_STORAGE),
                constants(fragment),
                entry(ShaderResource::SourceSampler, fragment, FILTERING_SAMPLER),
            ])?,
            single_source: layout(&[source, constants(fragment)])?,
            constants_only: layout(&[constants(fragment)])?,
        })
    }
}

fn pipeline_layout(
    device: &WebGpuDevice,
    placed: &[(u32, &BindGroupLayout)],
) -> Result<PipelineLayout, WebGpuDrawError> {
    let in_group_order = (0..)
        .take(placed.len())
        .map(|group| {
            (placed.iter())
                .find(|(at, _)| *at == group)
                .map(|(_, layout)| *layout)
                .ok_or(WebGpuDrawError::UnplacedBindGroup { group })
        })
        .collect::<Result<Vec<_>, _>>()?;
    Ok(PipelineLayout::new(device, &in_group_order))
}

impl Layouts {
    pub(crate) fn new(device: &WebGpuDevice) -> Result<Self, WebGpuDrawError> {
        let groups = BindGroupLayouts::new(device)?;
        let pipelines = PipelineLayouts {
            untextured: pipeline_layout(device, &[(FRAME_GROUP, &groups.frame)])?,
            textured: pipeline_layout(
                device,
                &[
                    (FRAME_GROUP, &groups.frame),
                    (TEXTURE_GROUP, &groups.textures),
                ],
            )?,
            blur: pipeline_layout(
                device,
                &[(ShaderResource::SourceImage.binding().group, &groups.blur)],
            )?,
            single_source: pipeline_layout(
                device,
                &[(
                    ShaderResource::SourceImage.binding().group,
                    &groups.single_source,
                )],
            )?,
            constants_only: pipeline_layout(device, &[(FRAME_GROUP, &groups.constants_only)])?,
        };
        let linear_sampler = Sampler::new(
            device,
            SamplerDescription {
                filter: Filter::Linear,
                address: AddressMode::ClampToEdge,
            },
        );
        Ok(Self {
            groups,
            linear_sampler,
            pipelines,
        })
    }

    pub(crate) fn draw(&self, shading: Shading, route: BlendRoute) -> &PipelineLayout {
        if shading.samples_textures(route) {
            &self.pipelines.textured
        } else {
            &self.pipelines.untextured
        }
    }

    pub(crate) const fn blur(&self) -> &PipelineLayout {
        &self.pipelines.blur
    }

    pub(crate) const fn single_source(&self) -> &PipelineLayout {
        &self.pipelines.single_source
    }

    pub(crate) const fn constants_only(&self) -> &PipelineLayout {
        &self.pipelines.constants_only
    }
}
