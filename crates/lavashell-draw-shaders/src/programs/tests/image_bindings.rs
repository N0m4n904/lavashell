// SPDX-License-Identifier: GPL-3.0-only
use super::{
    BlurOutput, DrawShaderError, Program, ShaderProgram, ShaderResource, ShaderTarget, TextureSlot,
};
use crate::blend_route::DualSource;
use naga::ResourceBinding;
use std::collections::HashSet;

const PROGRAMS_WITHOUT_ARGUMENTS: [ShaderProgram; 8] = [
    ShaderProgram::External,
    ShaderProgram::Blur(BlurOutput::Float16),
    ShaderProgram::Blur(BlurOutput::Unorm8),
    ShaderProgram::Encode,
    ShaderProgram::Decode,
    ShaderProgram::Copy,
    ShaderProgram::Levels,
    ShaderProgram::ShadowMask,
];

fn bound_globals(program: &Program) -> Vec<(String, ResourceBinding)> {
    (program.module().global_variables.iter())
        .filter_map(|(_, global)| Some((global.name.clone()?, global.binding?)))
        .collect()
}

#[test]
fn every_program_binds_each_resource_at_its_own_place() {
    for program in PROGRAMS_WITHOUT_ARGUMENTS {
        let resources: Vec<ShaderResource> = (program.frame_tables().iter())
            .map(|slot| slot.resource)
            .chain(program.images().iter().map(|image| image.resource))
            .chain([ShaderResource::UniformConstants])
            .collect();
        let places: HashSet<_> = resources
            .iter()
            .map(|resource| resource.binding())
            .collect();
        assert_eq!(places.len(), resources.len(), "{program:?}");
    }
}

#[test]
fn a_parsed_program_binds_its_images_where_the_resource_table_places_them()
-> Result<(), DrawShaderError> {
    let target = ShaderTarget::webgpu(DualSource::Unsupported);
    let external = Program::parse_external(target)?;
    let bound = bound_globals(&external);
    for (variable, resource) in [
        ("layer_image", ShaderResource::Texture(TextureSlot::Layer)),
        ("mask_image", ShaderResource::Texture(TextureSlot::Mask)),
        ("linear_sampler", ShaderResource::LinearSampler),
        ("external_image", ShaderResource::ExternalImage),
        ("external_sampler", ShaderResource::ExternalSampler),
    ] {
        assert!(
            bound.contains(&(variable.to_owned(), resource.binding())),
            "{variable} in {bound:?}"
        );
    }
    let copy = Program::parse_copy(target)?;
    assert!(bound_globals(&copy).contains(&(
        "source_image".to_owned(),
        ShaderResource::SourceImage.binding()
    )));
    Ok(())
}
