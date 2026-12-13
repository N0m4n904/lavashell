// SPDX-License-Identifier: GPL-3.0-only
use crate::blend_state::{dual_source_of, pipeline_blend};
use crate::error::WebGpuDrawError;
use crate::layouts::Layouts;
use crate::output_encode::OutputTexels;
use crate::shader_modules::ShaderModules;
use crate::steps::Shading;
use lavashell_draw::{BlendMode, DrawError, MaskPrecision, ProgramId, ProgramLayer};
use lavashell_draw_gpu::ProgramSupport;
use lavashell_draw_shaders::{
    BlendRoute, BlurOutput, BlurStep, Brushing, COVER_VERTEX_ENTRY, Coverage, DECODE_ENTRY,
    DualSource, ENCODE_ENTRY, FILL_ENTRY, HALVE_LEVEL_ENTRY, MenuGroup, PLACE_LEVEL_ENTRY,
    Partition, ProgramBrushing, SHADOW_MASK_ENTRY, ShaderGroup, ShaderProgram, ShaderTarget,
    VS_INDEXED_ENTRY,
};
use lavashell_enum_values::FlagSet;
use lavashell_webgpu::{
    ColorTarget, PipelineLayout, PrimitiveTopology, RenderPipeline, RenderPipelineDescription,
    TextureFormat, WebGpuDevice,
};
use std::collections::{HashMap, HashSet};
use std::sync::Arc;

pub(crate) const WORKING_FORMAT: TextureFormat = TextureFormat::Rgba16Float;
pub(crate) const BLUR_FORMAT: TextureFormat = TextureFormat::Rgba16Float;
pub(crate) const LEVEL_FORMAT: TextureFormat = TextureFormat::Rgba32Float;

const fn blur_output(format: TextureFormat) -> BlurOutput {
    match format {
        TextureFormat::Rgba16Float | TextureFormat::R16Float | TextureFormat::Rgba32Float => {
            BlurOutput::Float16
        }
        TextureFormat::Rgba8Unorm
        | TextureFormat::Rgba8UnormSrgb
        | TextureFormat::Bgra8Unorm
        | TextureFormat::R8Unorm => BlurOutput::Unorm8,
    }
}

const fn shadow_mask_texture_format(precision: MaskPrecision) -> TextureFormat {
    match precision {
        MaskPrecision::Unorm8 => TextureFormat::R8Unorm,
        MaskPrecision::Float16 => TextureFormat::R16Float,
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) enum PipelineKey {
    Draw(Brushing, BlendRoute, ShaderGroup),
    Program(ProgramId, ProgramBrushing),
    Blur(BlurStep),
    Encode(OutputTexels),
    Decode,
    Fill,
    HalveLevel,
    PlaceLevel,
    ShadowMask(MaskPrecision),
}

pub struct WebGpuPipelines {
    device: Arc<WebGpuDevice>,
    layouts: Layouts,
    dual_source: DualSource,
    partition: Partition,
    registered: HashSet<ProgramId>,
    compiled: HashMap<PipelineKey, RenderPipeline>,
}

impl PipelineKey {
    pub(crate) fn of_run(shading: Shading, route: BlendRoute) -> Self {
        match shading {
            Shading::Built(brushing, group) => Self::Draw(brushing, route, group),
            Shading::Program(program, brushing) => Self::Program(program, brushing),
            Shading::External(_, sampling) => match sampling {},
        }
    }

    const fn program(self) -> ShaderProgram {
        match self {
            Self::Draw(_, _, group) => ShaderProgram::Draw(group),
            Self::Program(program, _) => ShaderProgram::Registered(program),
            Self::Blur(_) => ShaderProgram::Blur(blur_output(BLUR_FORMAT)),
            Self::Encode(_) => ShaderProgram::Encode,
            Self::Decode | Self::Fill => ShaderProgram::Decode,
            Self::HalveLevel | Self::PlaceLevel => ShaderProgram::Levels,
            Self::ShadowMask(_) => ShaderProgram::ShadowMask,
        }
    }

    fn route(self, dual_source: DualSource) -> Option<BlendRoute> {
        match self {
            Self::Draw(_, route, _) => Some(route),
            Self::Program(_, brushing) => Some(brushing.route(dual_source)),
            Self::Blur(_)
            | Self::Encode(_)
            | Self::Decode
            | Self::Fill
            | Self::HalveLevel
            | Self::PlaceLevel
            | Self::ShadowMask(_) => None,
        }
    }

    const fn vertex_entry(self) -> &'static str {
        match self {
            Self::Draw(brushing, ..) => brushing.vertex_entry(),
            Self::Program(..) => VS_INDEXED_ENTRY,
            Self::Blur(_)
            | Self::Encode(_)
            | Self::Decode
            | Self::Fill
            | Self::HalveLevel
            | Self::PlaceLevel
            | Self::ShadowMask(_) => COVER_VERTEX_ENTRY,
        }
    }

    fn fragment_entry(self, dual_source: DualSource) -> &'static str {
        match self {
            Self::Draw(brushing, route, _) => brushing.fragment_entry(route),
            Self::Program(_, brushing) => brushing.fragment_entry(brushing.route(dual_source)),
            Self::Blur(step) => step.fragment_entry(),
            Self::Encode(_) => ENCODE_ENTRY,
            Self::Decode => DECODE_ENTRY,
            Self::Fill => FILL_ENTRY,
            Self::HalveLevel => HALVE_LEVEL_ENTRY,
            Self::PlaceLevel => PLACE_LEVEL_ENTRY,
            Self::ShadowMask(_) => SHADOW_MASK_ENTRY,
        }
    }

    const fn target_format(self) -> TextureFormat {
        match self {
            Self::Draw(..) | Self::Program(..) | Self::Decode | Self::Fill | Self::PlaceLevel => {
                WORKING_FORMAT
            }
            Self::Blur(_) => BLUR_FORMAT,
            Self::HalveLevel => LEVEL_FORMAT,
            Self::Encode(texels) => texels.format(),
            Self::ShadowMask(precision) => shadow_mask_texture_format(precision),
        }
    }

    fn layout(self, layouts: &Layouts, dual_source: DualSource) -> &PipelineLayout {
        match self {
            Self::Draw(brushing, route, group) => {
                layouts.draw(Shading::Built(brushing, group), route)
            }
            Self::Program(program, brushing) => layouts.draw(
                Shading::Program(program, brushing),
                brushing.route(dual_source),
            ),
            Self::Blur(_) => layouts.blur(),
            Self::Encode(_) | Self::Decode | Self::Fill | Self::HalveLevel | Self::PlaceLevel => {
                layouts.single_source()
            }
            Self::ShadowMask(_) => layouts.constants_only(),
        }
    }
}

fn blend_routes(dual_source: DualSource) -> Vec<BlendRoute> {
    let mut routes = Vec::new();
    for mode in BlendMode::ALL {
        for coverage in Coverage::ALL {
            let route = dual_source.route(mode, coverage);
            if !routes.contains(&route) {
                routes.push(route);
            }
        }
    }
    routes
}

fn brushing_routes(
    brushing: Brushing,
    base: &[BlendRoute],
) -> impl Iterator<Item = BlendRoute> + '_ {
    let overwrite = matches!(brushing, Brushing::Shape | Brushing::Ramp | Brushing::Layer)
        .then_some(BlendRoute::Overwrite);
    base.iter().copied().chain(overwrite)
}

fn every_key(
    dual_source: DualSource,
    partition: &Partition,
    programs: &ProgramLayer,
) -> Vec<PipelineKey> {
    let routes = &blend_routes(dual_source);
    let groups: &Vec<ShaderGroup> = &partition.members().iter().map(MenuGroup::group).collect();
    let draws = Brushing::ALL.into_iter().flat_map(|brushing| {
        brushing_routes(brushing, routes).flat_map(move |route| {
            (groups.iter()).map(move |&group| PipelineKey::Draw(brushing, route, group))
        })
    });
    let registered = programs.programs().flat_map(|(id, program)| {
        (ProgramBrushing::of_input(program.input()).iter())
            .map(move |&brushing| PipelineKey::Program(id, brushing))
    });
    draws
        .chain(registered)
        .chain(BlurStep::ALL.map(PipelineKey::Blur))
        .chain(OutputTexels::ALL.map(PipelineKey::Encode))
        .chain(MaskPrecision::ALL.map(PipelineKey::ShadowMask))
        .chain([
            PipelineKey::Decode,
            PipelineKey::Fill,
            PipelineKey::HalveLevel,
            PipelineKey::PlaceLevel,
        ])
        .collect()
}

async fn compile_pipeline(
    device: &WebGpuDevice,
    layouts: &Layouts,
    modules: &ShaderModules<'_>,
    dual_source: DualSource,
    key: PipelineKey,
) -> Result<(PipelineKey, RenderPipeline), WebGpuDrawError> {
    let program = key.program();
    let vertex_entry = key.vertex_entry();
    let entry_point = key.fragment_entry(dual_source);
    let entries = modules.entries(program, vertex_entry, entry_point)?;
    let targets = [ColorTarget {
        format: key.target_format(),
        blend: key.route(dual_source).and_then(pipeline_blend),
    }];
    let description = RenderPipelineDescription {
        layout: key.layout(layouts, dual_source),
        vertex: entries.vertex,
        fragment: entries.fragment,
        targets: &targets,
        topology: PrimitiveTopology::TriangleList,
    };
    let pipeline = (RenderPipeline::new(device, description).await)
        .map_err(WebGpuDrawError::compile(program, entry_point))?;
    Ok((key, pipeline))
}

impl WebGpuPipelines {
    pub async fn compile(
        device: &Arc<WebGpuDevice>,
        programs: &ProgramLayer,
    ) -> Result<Self, DrawError> {
        let dual_source = dual_source_of(device);
        let partition = Partition::full();
        let layouts = Layouts::new(device)?;
        let keys = every_key(dual_source, &partition, programs);
        let target = ShaderTarget::webgpu(dual_source);
        let mut modules = ShaderModules::new(device, target, programs);
        for key in &keys {
            modules.prepare(
                key.program(),
                key.vertex_entry(),
                key.fragment_entry(dual_source),
            )?;
        }
        let compiling = (keys.iter())
            .map(|&key| compile_pipeline(device, &layouts, &modules, dual_source, key));
        let compiled = (crate::join_all::join_all(compiling).await.into_iter())
            .collect::<Result<HashMap<_, _>, _>>()?;
        Ok(Self {
            device: Arc::clone(device),
            layouts,
            dual_source,
            partition,
            registered: programs.programs().map(|(id, _)| id).collect(),
            compiled,
        })
    }

    pub(crate) const fn device(&self) -> &Arc<WebGpuDevice> {
        &self.device
    }

    pub(crate) const fn layouts(&self) -> &Layouts {
        &self.layouts
    }

    pub(crate) const fn dual_source(&self) -> DualSource {
        self.dual_source
    }

    pub(crate) const fn partition(&self) -> &Partition {
        &self.partition
    }

    pub(crate) fn pipeline(&self, key: PipelineKey) -> Result<&RenderPipeline, WebGpuDrawError> {
        (self.compiled.get(&key)).ok_or(WebGpuDrawError::PipelineNotCompiled {
            program: key.program(),
            entry_point: key.fragment_entry(self.dual_source),
        })
    }

    pub(crate) fn run(
        &self,
        shading: Shading,
        route: BlendRoute,
    ) -> Result<&RenderPipeline, WebGpuDrawError> {
        self.pipeline(PipelineKey::of_run(shading, route))
    }
}

impl ProgramSupport for WebGpuPipelines {
    fn draws_program(&self, program: ProgramId) -> bool {
        self.registered.contains(&program)
    }
}

#[cfg(test)]
mod tests {
    use super::{PipelineKey, blend_routes, brushing_routes, every_key};
    use lavashell_draw::ProgramLayer;
    use lavashell_draw_shaders::{BlendRoute, Brushing, DualSource, Partition, ShaderGroup};

    #[test]
    fn layer_brushing_precompiles_overwrite_pipeline_keys() {
        let base = blend_routes(DualSource::Supported);
        let layer_routes: Vec<BlendRoute> = brushing_routes(Brushing::Layer, &base).collect();
        assert!(layer_routes.contains(&BlendRoute::Overwrite));

        let partition = Partition::full();
        let keys = every_key(DualSource::Supported, &partition, &ProgramLayer::default());
        assert!(keys.contains(&PipelineKey::Draw(
            Brushing::Layer,
            BlendRoute::Overwrite,
            ShaderGroup::full(),
        )));
    }
}
