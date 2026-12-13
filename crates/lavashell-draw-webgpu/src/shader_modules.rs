// SPDX-License-Identifier: GPL-3.0-only
use crate::error::WebGpuDrawError;
use lavashell_draw::{DrawError, ProgramLayer};
use lavashell_draw_shaders::{Program, ShaderProgram, ShaderTarget};
use lavashell_webgpu::{ShaderEntry, ShaderModule, WebGpuDevice};
use std::collections::HashMap;
use std::collections::hash_map::Entry;

struct ProgramModules {
    program: Program,
    vertices: HashMap<&'static str, ShaderModule>,
    fragments: HashMap<&'static str, ShaderModule>,
}

pub(crate) struct ShaderModules<'compile> {
    device: &'compile WebGpuDevice,
    target: ShaderTarget,
    registered: &'compile ProgramLayer,
    programs: HashMap<ShaderProgram, ProgramModules>,
}

pub(crate) struct StageEntries<'modules> {
    pub(crate) vertex: ShaderEntry<'modules>,
    pub(crate) fragment: ShaderEntry<'modules>,
}

fn module_of(
    device: &WebGpuDevice,
    program: &Program,
    entry_point: &str,
) -> Result<ShaderModule, WebGpuDrawError> {
    let source = program.entry_point(entry_point)?.write_wgsl()?;
    Ok(ShaderModule::from_wgsl(device, &source))
}

fn parse(
    program: ShaderProgram,
    target: ShaderTarget,
    registered: &ProgramLayer,
) -> Result<Program, DrawError> {
    let parsed = match program {
        ShaderProgram::Draw(group) => Program::parse_draw(group, target),
        ShaderProgram::External => Program::parse_external(target),
        ShaderProgram::Blur(output) => Program::parse_blur(output, target),
        ShaderProgram::Encode => Program::parse_encode(target),
        ShaderProgram::Decode => Program::parse_decode(target),
        ShaderProgram::Copy => Program::parse_copy(target),
        ShaderProgram::Levels => Program::parse_levels(target),
        ShaderProgram::ShadowMask => Program::parse_shadow_mask(target),
        ShaderProgram::Registered(id) => {
            let body = (registered.programs())
                .find_map(|(registered_id, body)| (registered_id == id).then_some(body))
                .ok_or(DrawError::UnregisteredProgram { program: id })?;
            Program::parse_registered(id, body.wgsl(), body.input(), target)
        }
    };
    Ok(parsed.map_err(WebGpuDrawError::Shaders)?)
}

impl<'compile> ShaderModules<'compile> {
    pub(crate) fn new(
        device: &'compile WebGpuDevice,
        target: ShaderTarget,
        registered: &'compile ProgramLayer,
    ) -> Self {
        Self {
            device,
            target,
            registered,
            programs: HashMap::new(),
        }
    }

    pub(crate) fn prepare(
        &mut self,
        program: ShaderProgram,
        vertex_entry: &'static str,
        fragment_entry: &'static str,
    ) -> Result<(), DrawError> {
        let modules = match self.programs.entry(program) {
            Entry::Occupied(known) => known.into_mut(),
            Entry::Vacant(missing) => {
                let parsed = parse(program, self.target, self.registered)?;
                missing.insert(ProgramModules {
                    program: parsed,
                    vertices: HashMap::new(),
                    fragments: HashMap::new(),
                })
            }
        };
        if !modules.vertices.contains_key(vertex_entry) {
            let vertex = module_of(self.device, &modules.program, vertex_entry)?;
            modules.vertices.extend([(vertex_entry, vertex)]);
        }
        if !modules.fragments.contains_key(fragment_entry) {
            let fragment = module_of(self.device, &modules.program, fragment_entry)?;
            modules.fragments.extend([(fragment_entry, fragment)]);
        }
        Ok(())
    }

    pub(crate) fn entries(
        &self,
        program: ShaderProgram,
        vertex_entry: &'static str,
        fragment_entry: &'static str,
    ) -> Result<StageEntries<'_>, WebGpuDrawError> {
        let unprepared = |entry_point| WebGpuDrawError::UnpreparedShaderModule {
            program,
            entry_point,
        };
        let modules = self
            .programs
            .get(&program)
            .ok_or_else(|| unprepared(fragment_entry))?;
        let vertex =
            (modules.vertices.get(vertex_entry)).ok_or_else(|| unprepared(vertex_entry))?;
        let fragment =
            (modules.fragments.get(fragment_entry)).ok_or_else(|| unprepared(fragment_entry))?;
        Ok(StageEntries {
            vertex: ShaderEntry {
                module: vertex,
                entry_point: vertex_entry,
            },
            fragment: ShaderEntry {
                module: fragment,
                entry_point: fragment_entry,
            },
        })
    }
}
