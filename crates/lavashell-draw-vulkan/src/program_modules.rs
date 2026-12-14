// SPDX-License-Identifier: GPL-3.0-only
use crate::error::{BackendStep, VulkanDrawError};
use crate::spirv_programs::{combining_fragment_module, fragment_module, stage_module};
use lavashell_draw_shaders::{Program, ShaderProgram};
use lavashell_vulkan::{
    Blend, Device, GraphicsPipeline, GraphicsPipelineSpec, ImageSamplerPair, PipelineCacheRef,
    PipelineLayout, RenderPass, ShaderModule, ShaderPrecision, ShaderStage, ValidatedShaderWords,
};
use std::collections::HashMap;
use std::collections::hash_map::Entry;
use std::sync::Arc;

pub(crate) struct ValidatedProgram {
    program: ShaderProgram,
    vertex_entry: &'static str,
    vertex: ValidatedShaderWords,
    fragments: HashMap<&'static str, ValidatedShaderWords>,
}

#[derive(Clone)]
pub(crate) enum ProgramWords {
    Separate(Arc<Program>),
    Combining(Arc<Program>, ImageSamplerPair),
    Validated(Arc<ValidatedProgram>),
}

#[derive(Clone, Copy)]
pub(crate) struct PipelineShape<'shape> {
    pub(crate) pass: &'shape Arc<RenderPass>,
    pub(crate) layout: &'shape Arc<PipelineLayout>,
    pub(crate) vertex: &'static str,
    pub(crate) entry: &'static str,
    pub(crate) precision: ShaderPrecision,
    pub(crate) blend: Option<Blend>,
}

pub(crate) struct ProgramModules {
    words: ProgramWords,
    vertices: HashMap<&'static str, ShaderModule>,
    fragments: HashMap<(&'static str, ShaderPrecision), ShaderModule>,
}

impl ValidatedProgram {
    pub(crate) fn new(
        program: ShaderProgram,
        vertex_entry: &'static str,
        vertex: ValidatedShaderWords,
        fragments: HashMap<&'static str, ValidatedShaderWords>,
    ) -> Self {
        Self {
            program,
            vertex_entry,
            vertex,
            fragments,
        }
    }

    fn vertex_module(
        &self,
        device: &Arc<Device>,
        entry_point: &'static str,
    ) -> Result<ShaderModule, VulkanDrawError> {
        if entry_point != self.vertex_entry {
            return Err(VulkanDrawError::UncheckedEntryPoint {
                program: self.program,
                entry_point,
            });
        }
        ShaderModule::new(device, &self.vertex)
            .map_err(VulkanDrawError::compile(self.program, self.vertex_entry))
    }

    fn fragment_module(
        &self,
        device: &Arc<Device>,
        entry_point: &'static str,
        precision: ShaderPrecision,
    ) -> Result<ShaderModule, VulkanDrawError> {
        let words =
            (self.fragments.get(entry_point)).ok_or(VulkanDrawError::UncheckedEntryPoint {
                program: self.program,
                entry_point,
            })?;
        let compile_err = VulkanDrawError::compile(self.program, entry_point);
        match precision {
            ShaderPrecision::Full => ShaderModule::new(device, words).map_err(compile_err),
            ShaderPrecision::RelaxedFragmentColor => {
                let relaxed = words
                    .clone()
                    .with_precision(precision)
                    .map_err(|error| compile_err(error.into()))?;
                ShaderModule::new(device, &relaxed).map_err(compile_err)
            }
        }
    }
}

impl ProgramWords {
    fn vertex_module(
        &self,
        device: &Arc<Device>,
        entry_point: &'static str,
    ) -> Result<ShaderModule, VulkanDrawError> {
        match self {
            Self::Separate(program) | Self::Combining(program, _) => {
                stage_module(device, program, ShaderStage::Vertex, entry_point)
            }
            Self::Validated(validated) => validated.vertex_module(device, entry_point),
        }
    }

    fn fragment_module(
        &self,
        device: &Arc<Device>,
        entry_point: &'static str,
        precision: ShaderPrecision,
    ) -> Result<ShaderModule, VulkanDrawError> {
        match self {
            Self::Separate(program) => fragment_module(device, program, entry_point, precision),
            Self::Combining(program, pair) => {
                combining_fragment_module(device, program, entry_point, *pair, precision)
            }
            Self::Validated(validated) => validated.fragment_module(device, entry_point, precision),
        }
    }
}

impl ProgramModules {
    pub(crate) fn new(words: ProgramWords) -> Self {
        Self {
            words,
            vertices: HashMap::new(),
            fragments: HashMap::new(),
        }
    }

    pub(crate) const fn words(&self) -> &ProgramWords {
        &self.words
    }

    pub(crate) fn build(
        &mut self,
        cache: PipelineCacheRef<'_>,
        shape: PipelineShape<'_>,
    ) -> Result<Arc<GraphicsPipeline>, VulkanDrawError> {
        let vertex = match self.vertices.entry(shape.vertex) {
            Entry::Occupied(compiled) => compiled.into_mut(),
            Entry::Vacant(missing) => {
                missing.insert(self.words.vertex_module(cache.device(), shape.vertex)?)
            }
        };
        let fragment = match self.fragments.entry((shape.entry, shape.precision)) {
            Entry::Occupied(compiled) => compiled.into_mut(),
            Entry::Vacant(missing) => missing.insert(self.words.fragment_module(
                cache.device(),
                shape.entry,
                shape.precision,
            )?),
        };
        let spec = GraphicsPipelineSpec {
            cache,
            vertex,
            fragment,
            blend: shape.blend,
        };
        GraphicsPipeline::new(shape.pass, shape.layout, spec)
            .map_err(VulkanDrawError::at(BackendStep::CreatePipelines))
    }
}
