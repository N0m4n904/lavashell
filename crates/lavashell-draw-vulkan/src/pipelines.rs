// SPDX-License-Identifier: GPL-3.0-only
mod shapes;

use crate::blend_state::pipeline_blend;
use crate::drawn_pipelines::PersistablePipelineKey;
use crate::error::VulkanDrawError;
use crate::external_layouts::{EXTERNAL_PAIR, ExternalBuild, ExternalLayouts, ExternalRoute};
use crate::output_encode::OutputTexels;
use crate::program_modules::{PipelineShape, ProgramModules, ProgramWords, ValidatedProgram};
use crate::spirv_programs::words;
use crate::steps::Shading;
use lavashell_draw::{DrawError, MaskPrecision, ProgramId, ProgramLayer, RegisteredProgram};
use lavashell_draw_gpu::ProgramSupport;
use lavashell_draw_shaders::{
    BlendRoute, BlurStep, Brushing, COPY_ENTRY, COVER_VERTEX_ENTRY, DECODE_ENTRY, DualSource,
    ENCODE_ENTRY, HALVE_LEVEL_ENTRY, PLACE_LEVEL_ENTRY, Program, ProgramBrushing,
    SHADOW_MASK_ENTRY, ShaderGroup, ShaderProgram, ShaderTarget, VS_INDEXED_ENTRY,
};
use lavashell_vulkan::{
    AttachmentLoad, Blend, Device, GraphicsPipeline, PipelineCache, PipelineLayout, RenderPass,
    ShaderPrecision, ShaderStage,
};
use shapes::DrawLayouts;
pub(crate) use shapes::{
    LEVEL_FORMAT, PipelineShapes, RenderPasses, SINGLE_IMAGE_BINDING, SetLayouts, TargetFormat,
    WORKING_FORMAT, placed_set_layouts, render_pass,
};
use std::collections::HashMap;
use std::collections::hash_map::Entry;
use std::sync::Arc;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) enum PipelineKey {
    Draw(Brushing, BlendRoute, ShaderGroup, TargetFormat),
    Program(ProgramId, ProgramBrushing),
    External(ExternalRoute),
    Blur(BlurStep, TargetFormat),
    Encode(OutputTexels),
    Decode,
    Copy(TargetFormat),
    HalveLevel,
    PlaceLevel,
    ShadowMask(MaskPrecision),
}

pub(crate) struct Pipelines {
    cache: Arc<PipelineCache>,
    shapes: Arc<PipelineShapes>,
    external: ExternalLayouts,
    registered: HashMap<ProgramId, Arc<ValidatedProgram>>,
    modules: HashMap<ShaderProgram, ProgramModules>,
    built: HashMap<PipelineKey, Arc<GraphicsPipeline>>,
}

impl PipelineKey {
    pub(crate) const fn of_run(shading: Shading, route: BlendRoute, format: TargetFormat) -> Self {
        match shading {
            Shading::Built(brushing, group) => Self::Draw(brushing, route, group, format),
            Shading::Program(program, brushing) => Self::Program(program, brushing),
            Shading::External(brushing, sampling) => Self::External((brushing, sampling, route)),
        }
    }

    const fn program(self) -> ShaderProgram {
        match self {
            Self::Draw(_, _, group, _) => ShaderProgram::Draw(group),
            Self::Program(program, _) => ShaderProgram::Registered(program),
            Self::External(_) => ShaderProgram::External,
            Self::Blur(_, format) => ShaderProgram::Blur(format.blur_output()),
            Self::Encode(_) => ShaderProgram::Encode,
            Self::Decode => ShaderProgram::Decode,
            Self::Copy(_) => ShaderProgram::Copy,
            Self::HalveLevel | Self::PlaceLevel => ShaderProgram::Levels,
            Self::ShadowMask(_) => ShaderProgram::ShadowMask,
        }
    }

    const fn vertex_entry(self) -> &'static str {
        match self {
            Self::Draw(brushing, ..) => brushing.vertex_entry(),
            Self::Program(..) | Self::External(_) => VS_INDEXED_ENTRY,
            Self::Blur(..)
            | Self::Encode(_)
            | Self::Decode
            | Self::Copy(_)
            | Self::HalveLevel
            | Self::PlaceLevel
            | Self::ShadowMask(_) => COVER_VERTEX_ENTRY,
        }
    }

    fn fragment_entry(self, dual_source: DualSource) -> &'static str {
        match self {
            Self::Draw(brushing, route, _, _) => brushing.fragment_entry(route),
            Self::Program(_, brushing) => brushing.fragment_entry(brushing.route(dual_source)),
            Self::External((brushing, _, route)) => brushing.fragment_entry(route),
            Self::Blur(step, _) => step.fragment_entry(),
            Self::Encode(_) => ENCODE_ENTRY,
            Self::Decode => DECODE_ENTRY,
            Self::Copy(_) => COPY_ENTRY,
            Self::HalveLevel => HALVE_LEVEL_ENTRY,
            Self::PlaceLevel => PLACE_LEVEL_ENTRY,
            Self::ShadowMask(_) => SHADOW_MASK_ENTRY,
        }
    }

    const fn fragment_precision(self) -> ShaderPrecision {
        match self {
            Self::Draw(_, _, _, format) | Self::Blur(_, format) => format.fragment_precision(),
            Self::Program(..)
            | Self::External(_)
            | Self::Encode(_)
            | Self::Decode
            | Self::Copy(_)
            | Self::HalveLevel
            | Self::PlaceLevel
            | Self::ShadowMask(_) => ShaderPrecision::Full,
        }
    }
}

fn words_of(
    program: ShaderProgram,
    registered: &HashMap<ProgramId, Arc<ValidatedProgram>>,
) -> Result<ProgramWords, DrawError> {
    let target = ShaderTarget::VULKAN;
    let parsed =
        |program: Result<Program, _>| program.map(Arc::new).map_err(VulkanDrawError::Shaders);
    Ok(match program {
        ShaderProgram::Draw(group) => {
            ProgramWords::Separate(parsed(Program::parse_draw(group, target))?)
        }
        ShaderProgram::Blur(output) => {
            ProgramWords::Separate(parsed(Program::parse_blur(output, target))?)
        }
        ShaderProgram::Encode => ProgramWords::Separate(parsed(Program::parse_encode(target))?),
        ShaderProgram::Decode => ProgramWords::Separate(parsed(Program::parse_decode(target))?),
        ShaderProgram::Copy => ProgramWords::Separate(parsed(Program::parse_copy(target))?),
        ShaderProgram::Levels => ProgramWords::Separate(parsed(Program::parse_levels(target))?),
        ShaderProgram::ShadowMask => {
            ProgramWords::Separate(parsed(Program::parse_shadow_mask(target))?)
        }
        ShaderProgram::External => {
            ProgramWords::Combining(parsed(Program::parse_external(target))?, EXTERNAL_PAIR)
        }
        ShaderProgram::Registered(id) => ProgramWords::Validated(Arc::clone(
            (registered.get(&id)).ok_or(DrawError::UnregisteredProgram { program: id })?,
        )),
    })
}

fn compiled(
    modules: &mut HashMap<ShaderProgram, ProgramModules>,
    program: ShaderProgram,
    compile: impl FnOnce() -> Result<ProgramModules, DrawError>,
) -> Result<&mut ProgramModules, DrawError> {
    Ok(match modules.entry(program) {
        Entry::Occupied(compiled) => compiled.into_mut(),
        Entry::Vacant(missing) => missing.insert(compile()?),
    })
}

fn validate_registered(
    layouts: &DrawLayouts,
    dual_source: DualSource,
    id: ProgramId,
    registered: &RegisteredProgram,
) -> Result<ValidatedProgram, VulkanDrawError> {
    let program = Program::parse_registered(
        id,
        registered.wgsl(),
        registered.input(),
        ShaderTarget::VULKAN,
    )?;
    let vertex_entry = VS_INDEXED_ENTRY;
    let vertex = words(&program, ShaderStage::Vertex, vertex_entry)?;
    let fragments = (ProgramBrushing::of_input(registered.input()).iter())
        .map(|&brushing| {
            let entry_point = PipelineKey::Program(id, brushing).fragment_entry(dual_source);
            let fragment = words(&program, ShaderStage::Fragment, entry_point)?;
            (layouts.of_program(id, brushing, dual_source))
                .require_shaders(&vertex, &fragment)
                .map_err(|source| VulkanDrawError::ProgramInterface {
                    program: ShaderProgram::Registered(id),
                    entry_point,
                    source,
                })?;
            Ok((entry_point, fragment))
        })
        .collect::<Result<_, VulkanDrawError>>()?;
    Ok(ValidatedProgram::new(
        ShaderProgram::Registered(id),
        vertex_entry,
        vertex,
        fragments,
    ))
}

impl Pipelines {
    pub(crate) fn new(
        cache: &Arc<PipelineCache>,
        programs: &ProgramLayer,
    ) -> Result<Self, VulkanDrawError> {
        let shapes = PipelineShapes::new(cache.device())?;
        let registered = (programs.programs())
            .map(|(id, registered)| {
                let draws = &shapes.layouts.draws;
                let validated = validate_registered(draws, shapes.dual_source, id, registered)?;
                Ok((id, Arc::new(validated)))
            })
            .collect::<Result<_, VulkanDrawError>>()?;
        Ok(Self::with_shapes(
            cache,
            Arc::new(shapes),
            registered,
            HashMap::new(),
        ))
    }

    pub(crate) fn sharing_shapes(&self, cache: &Arc<PipelineCache>) -> Self {
        let modules = (self.modules.iter())
            .map(|(&program, existing)| (program, ProgramModules::new(existing.words().clone())))
            .collect();
        Self::with_shapes(cache, Arc::clone(&self.shapes), HashMap::new(), modules)
    }

    pub(crate) const fn cache(&self) -> &Arc<PipelineCache> {
        &self.cache
    }

    fn with_shapes(
        cache: &Arc<PipelineCache>,
        shapes: Arc<PipelineShapes>,
        registered: HashMap<ProgramId, Arc<ValidatedProgram>>,
        modules: HashMap<ShaderProgram, ProgramModules>,
    ) -> Self {
        Self {
            cache: Arc::clone(cache),
            shapes,
            external: ExternalLayouts::default(),
            registered,
            modules,
            built: HashMap::new(),
        }
    }

    pub(crate) fn device(&self) -> &Arc<Device> {
        self.cache.device()
    }

    pub(crate) const fn shapes(&self) -> &Arc<PipelineShapes> {
        &self.shapes
    }

    pub(crate) fn prepare(
        &mut self,
        keys: impl IntoIterator<Item = PipelineKey>,
    ) -> Result<(), DrawError> {
        for key in keys {
            if !self.built.contains_key(&key) {
                let pipeline = self.build(key)?;
                self.built.extend([(key, pipeline)]);
            }
        }
        Ok(())
    }

    pub(crate) fn built(
        &self,
        keys: impl IntoIterator<Item = PipelineKey>,
    ) -> Vec<(PipelineKey, Arc<GraphicsPipeline>)> {
        (keys.into_iter())
            .filter_map(|key| Some((key, Arc::clone(self.built.get(&key)?))))
            .collect()
    }

    pub(crate) fn is_built(&self, key: PipelineKey) -> bool {
        self.built.contains_key(&key)
    }

    pub(crate) fn supports_persistable(&self, key: PersistablePipelineKey) -> bool {
        match key {
            PersistablePipelineKey::Draw(_, route, _, format) => {
                let route_supported = !matches!(route, BlendRoute::DualSource(_))
                    || self.shapes.dual_source == DualSource::Supported;
                route_supported && self.shapes.passes_for(format).is_some()
            }
            PersistablePipelineKey::Copy(format) => self.shapes.passes_for(format).is_some(),
            PersistablePipelineKey::Encode(texels) => self
                .device()
                .physical_device()
                .renders_into(texels.format()),
            PersistablePipelineKey::Blur(..)
            | PersistablePipelineKey::Decode
            | PersistablePipelineKey::HalveLevel
            | PersistablePipelineKey::PlaceLevel
            | PersistablePipelineKey::ShadowMask(_) => true,
        }
    }

    pub(crate) fn adopt(&mut self, prebuilt: Vec<(PipelineKey, Arc<GraphicsPipeline>)>) {
        for (key, pipeline) in prebuilt {
            if !self.built.contains_key(&key) {
                self.built.extend([(key, pipeline)]);
            }
        }
    }

    fn modules(&mut self, program: ShaderProgram) -> Result<&mut ProgramModules, DrawError> {
        let Self {
            registered,
            modules,
            ..
        } = self;
        compiled(modules, program, || {
            Ok(ProgramModules::new(words_of(program, registered)?))
        })
    }

    fn build_shape(
        &mut self,
        key: PipelineKey,
        pass: &Arc<RenderPass>,
        layout: &Arc<PipelineLayout>,
        blend: Option<Blend>,
    ) -> Result<Arc<GraphicsPipeline>, DrawError> {
        let shape = PipelineShape {
            pass,
            layout,
            vertex: key.vertex_entry(),
            entry: key.fragment_entry(self.shapes.dual_source),
            precision: key.fragment_precision(),
            blend,
        };
        let cache = Arc::clone(&self.cache);
        Ok(self.modules(key.program())?.build(&cache, shape)?)
    }

    fn build(&mut self, key: PipelineKey) -> Result<Arc<GraphicsPipeline>, DrawError> {
        let shapes = Arc::clone(&self.shapes);
        let layouts = &shapes.layouts;
        let dual_source = shapes.dual_source;
        match key {
            PipelineKey::Draw(brushing, route, group, format) => {
                let passes =
                    (shapes.passes_for(format)).ok_or_else(|| format.unsupported_error())?;
                let layout = Arc::clone(layouts.draws.of(Shading::Built(brushing, group), route));
                self.build_shape(key, &passes.loading, &layout, pipeline_blend(route))
            }
            PipelineKey::Program(program, brushing) => {
                let layout = Arc::clone(layouts.draws.of_program(program, brushing, dual_source));
                let blend = pipeline_blend(brushing.route(dual_source));
                self.build_shape(key, &shapes.working.loading, &layout, blend)
            }
            PipelineKey::External((_brushing, sampling, route)) => {
                let build = ExternalBuild {
                    device: self.cache.device(),
                    frame: &shapes.sets.frame,
                    constants: &shapes.draw_constants,
                };
                let layout = Arc::clone(self.external.pipeline_layout(&build, sampling)?);
                self.build_shape(key, &shapes.working.loading, &layout, pipeline_blend(route))
            }
            PipelineKey::Blur(_, format) => {
                let layout = Arc::clone(&layouts.blur);
                self.build_shape(key, shapes.blur_pass_for(format), &layout, None)
            }
            PipelineKey::Encode(texels) => {
                let pass = render_pass(self.cache.device(), texels.format(), AttachmentLoad::Load)?;
                let layout = Arc::clone(&layouts.encode);
                self.build_shape(key, &pass, &layout, None)
            }
            PipelineKey::Decode => {
                let layout = Arc::clone(&layouts.decode);
                self.build_shape(key, &shapes.working.loading, &layout, None)
            }
            PipelineKey::Copy(format) => {
                let passes =
                    (shapes.passes_for(format)).ok_or_else(|| format.unsupported_error())?;
                let layout = Arc::clone(&layouts.copy);
                self.build_shape(key, &passes.loading, &layout, None)
            }
            PipelineKey::HalveLevel => {
                let layout = Arc::clone(&layouts.levels);
                self.build_shape(key, &shapes.level_pass, &layout, None)
            }
            PipelineKey::PlaceLevel => {
                let layout = Arc::clone(&layouts.levels);
                self.build_shape(key, &shapes.working.loading, &layout, None)
            }
            PipelineKey::ShadowMask(precision) => {
                let layout = Arc::clone(&layouts.shadow_mask);
                self.build_shape(key, shapes.shadow_mask_pass(precision), &layout, None)
            }
        }
    }

    pub(crate) fn pipeline(
        &self,
        key: PipelineKey,
    ) -> Result<&Arc<GraphicsPipeline>, VulkanDrawError> {
        (self.built.get(&key)).ok_or(VulkanDrawError::PipelineNotPrepared {
            program: key.program(),
            entry_point: key.fragment_entry(self.shapes.dual_source),
        })
    }

    pub(crate) fn run(
        &self,
        shading: Shading,
        route: BlendRoute,
        format: TargetFormat,
    ) -> Result<&Arc<GraphicsPipeline>, VulkanDrawError> {
        self.pipeline(PipelineKey::of_run(shading, route, format))
    }

    pub(crate) const fn external(&self) -> &ExternalLayouts {
        &self.external
    }
}

impl ProgramSupport for Pipelines {
    fn draws_program(&self, program: ProgramId) -> bool {
        self.registered.contains_key(&program)
    }
}

#[cfg(test)]
mod tests;
