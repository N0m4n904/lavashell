// SPDX-License-Identifier: GPL-3.0-only
#![forbid(unsafe_code)]

use lavashell_draw::{
    ProgramLayer, ProgramRegisteredTwice, ReadsCoverage, ReadsLayer, register_program,
};
use lavashell_draw_shaders::{BlurOutput, DrawShaderError, Program, ShaderGroup, ShaderTarget};
use lavashell_store::Store;

#[derive(Debug, thiserror::Error)]
pub enum ProgramsFailure {
    #[error(transparent)]
    Program(#[from] DrawShaderError),
    #[error(transparent)]
    Registry(#[from] ProgramRegisteredTwice),
    #[error("the glass crate registers no programs")]
    NoGlassPrograms,
}

struct ConstantCoverage;

impl lavashell_draw::Program for ConstantCoverage {
    type Parameters = [f32; 4];
    type Element = ();
    type Reads = ReadsCoverage;
}

struct ConstantLayer;

impl lavashell_draw::Program for ConstantLayer {
    type Parameters = [f32; 4];
    type Element = ();
    type Reads = ReadsLayer;
}

const CONSTANT_PROGRAM_BODY: &str = "
fn run_program(local: vec2<f32>) -> vec4<f32> {
    return vec4<f32>(local, 0.0, 1.0);
}
";

fn parse_registered_programs(
    register: impl FnOnce(&mut Store),
    target: ShaderTarget,
) -> Result<Vec<Program>, ProgramsFailure> {
    let mut registered = Store::default();
    register(&mut registered);
    let programs = ProgramLayer::registered_in(&registered)?;
    Ok((programs.programs())
        .map(|(id, program)| Program::parse_registered(id, program.wgsl(), program.input(), target))
        .collect::<Result<_, _>>()?)
}

pub fn composed_draws(target: ShaderTarget) -> Result<Vec<Program>, DrawShaderError> {
    ShaderGroup::every()
        .map(|group| Program::parse_draw(group, target))
        .collect()
}

pub fn constant_programs(target: ShaderTarget) -> Result<Vec<Program>, ProgramsFailure> {
    parse_registered_programs(
        |registered| {
            register_program::<ConstantCoverage>(registered, CONSTANT_PROGRAM_BODY);
            register_program::<ConstantLayer>(registered, CONSTANT_PROGRAM_BODY);
        },
        target,
    )
}

pub fn every_program(target: ShaderTarget) -> Result<Vec<Program>, ProgramsFailure> {
    let glass = parse_registered_programs(lavashell_draw_glass::register::register, target)?;
    if glass.is_empty() {
        return Err(ProgramsFailure::NoGlassPrograms);
    }
    let built_in = [
        Program::parse_external(target),
        Program::parse_blur(BlurOutput::Float16, target),
        Program::parse_blur(BlurOutput::Unorm8, target),
        Program::parse_encode(target),
        Program::parse_decode(target),
        Program::parse_copy(target),
        Program::parse_levels(target),
        Program::parse_shadow_mask(target),
    ]
    .into_iter()
    .collect::<Result<Vec<_>, _>>()?;
    Ok(built_in
        .into_iter()
        .chain(composed_draws(target)?)
        .chain(constant_programs(target)?)
        .chain(glass)
        .collect())
}
