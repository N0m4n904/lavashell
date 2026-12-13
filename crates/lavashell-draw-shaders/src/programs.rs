// SPDX-License-Identifier: GPL-3.0-only
mod entries;

pub use entries::{
    BlurOutput, BlurStep, Brushing, COPY_ENTRY, COVER_VERTEX_ENTRY, DECODE_ENTRY, ENCODE_ENTRY,
    ExternalBrushing, FILL_ENTRY, HALVE_LEVEL_ENTRY, PLACE_LEVEL_ENTRY, ProgramBrushing,
    SHADOW_MASK_ENTRY, VS_INDEXED_ENTRY,
};
pub(crate) use entries::{
    VS_GLYPH_ENTRY, VS_GLYPH_RAMP_ENTRY, VS_LAYER_ENTRY, VS_RAMP_ENTRY, VS_SHAPE_ENTRY,
};

use crate::bindings::{ShaderResource, TextureSlot};
use crate::entry_point_module::EntryPointModule;
use crate::error::DrawShaderError;
use crate::frame_tables::{FrameTable, FrameTableSlot};
use crate::image_declarations::{ImageDeclaration, image_declarations};
use crate::prelude::wgsl_prelude;
use crate::shader_composer::draw_source;
use crate::shader_groups::ShaderGroup;
use crate::target::ShaderTarget;
use lavashell_draw::{ProgramId, ProgramInput};
use naga::Module;
use naga::front::wgsl;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ShaderProgram {
    Draw(ShaderGroup),
    External,
    Blur(BlurOutput),
    Encode,
    Decode,
    Copy,
    Levels,
    ShadowMask,
    Registered(ProgramId),
}

const DRAWN_FRAME_TABLES: [FrameTableSlot; 2] = [
    FrameTableSlot {
        table: FrameTable::Words,
        resource: ShaderResource::FrameWords,
    },
    FrameTableSlot {
        table: FrameTable::InstanceOrder,
        resource: ShaderResource::InstanceOrder,
    },
];

const BLUR_FRAME_TABLES: [FrameTableSlot; 1] = [FrameTableSlot {
    table: FrameTable::Words,
    resource: ShaderResource::SourceWords,
}];

const DRAWN_IMAGES: [ImageDeclaration; 5] = [
    ImageDeclaration::texture("layer_image", ShaderResource::Texture(TextureSlot::Layer)),
    ImageDeclaration::texture(
        "destination_image",
        ShaderResource::Texture(TextureSlot::Destination),
    ),
    ImageDeclaration::texture("mask_image", ShaderResource::Texture(TextureSlot::Mask)),
    ImageDeclaration::texture("brush_image", ShaderResource::Texture(TextureSlot::Image)),
    ImageDeclaration::sampler("linear_sampler", ShaderResource::LinearSampler),
];

const EXTERNAL_IMAGES: [ImageDeclaration; 7] = [
    DRAWN_IMAGES[0],
    DRAWN_IMAGES[1],
    DRAWN_IMAGES[2],
    DRAWN_IMAGES[3],
    DRAWN_IMAGES[4],
    ImageDeclaration::texture("external_image", ShaderResource::ExternalImage),
    ImageDeclaration::sampler("external_sampler", ShaderResource::ExternalSampler),
];

const SOURCE_IMAGE: [ImageDeclaration; 1] = [ImageDeclaration::texture(
    "source_image",
    ShaderResource::SourceImage,
)];
const BLUR_IMAGES: [ImageDeclaration; 2] = [
    ImageDeclaration::texture("source_image", ShaderResource::SourceImage),
    ImageDeclaration::sampler("source_sampler", ShaderResource::SourceSampler),
];
const WORKING_IMAGE: [ImageDeclaration; 1] = [ImageDeclaration::texture(
    "working_image",
    ShaderResource::SourceImage,
)];
const OUTPUT_IMAGE: [ImageDeclaration; 1] = [ImageDeclaration::texture(
    "output_image",
    ShaderResource::SourceImage,
)];
const SOURCE_LEVEL: [ImageDeclaration; 1] = [ImageDeclaration::texture(
    "source_level",
    ShaderResource::SourceImage,
)];

impl ShaderProgram {
    const fn frame_tables(self) -> &'static [FrameTableSlot] {
        match self {
            Self::Draw(_) | Self::External | Self::Registered(_) => &DRAWN_FRAME_TABLES,
            Self::Blur(_) => &BLUR_FRAME_TABLES,
            Self::Encode | Self::Decode | Self::Copy | Self::Levels | Self::ShadowMask => &[],
        }
    }

    const fn images(self) -> &'static [ImageDeclaration] {
        match self {
            Self::Draw(_) | Self::Registered(_) => &DRAWN_IMAGES,
            Self::External => &EXTERNAL_IMAGES,
            Self::Blur(_) => &BLUR_IMAGES,
            Self::Copy => &SOURCE_IMAGE,
            Self::Encode => &WORKING_IMAGE,
            Self::Decode => &OUTPUT_IMAGE,
            Self::Levels => &SOURCE_LEVEL,
            Self::ShadowMask => &[],
        }
    }
}

pub struct Program {
    id: ShaderProgram,
    target: ShaderTarget,
    module: Module,
}

impl Program {
    pub fn parse_draw(group: ShaderGroup, target: ShaderTarget) -> Result<Self, DrawShaderError> {
        Self::parse(ShaderProgram::Draw(group), target, &[&draw_source(group)])
    }

    pub fn parse_external(target: ShaderTarget) -> Result<Self, DrawShaderError> {
        Self::parse(
            ShaderProgram::External,
            target,
            &[
                &draw_source(ShaderGroup::full()),
                include_str!("shaders/pq_transfer.wgsl"),
                include_str!("shaders/hlg_transfer.wgsl"),
                include_str!("shaders/external.wgsl"),
            ],
        )
    }

    pub fn parse_blur(output: BlurOutput, target: ShaderTarget) -> Result<Self, DrawShaderError> {
        let finish = match output {
            BlurOutput::Float16 => include_str!("shaders/blur_finish_f16.wgsl"),
            BlurOutput::Unorm8 => include_str!("shaders/blur_finish_unorm8.wgsl"),
        };
        Self::parse(
            ShaderProgram::Blur(output),
            target,
            &[
                include_str!("shaders/cover.wgsl"),
                finish,
                include_str!("shaders/blur.wgsl"),
            ],
        )
    }

    pub fn parse_encode(target: ShaderTarget) -> Result<Self, DrawShaderError> {
        Self::parse(
            ShaderProgram::Encode,
            target,
            &[
                include_str!("shaders/cover.wgsl"),
                include_str!("shaders/color.wgsl"),
                include_str!("shaders/rows.wgsl"),
                include_str!("shaders/pq_transfer.wgsl"),
                include_str!("shaders/encode.wgsl"),
            ],
        )
    }

    pub fn parse_decode(target: ShaderTarget) -> Result<Self, DrawShaderError> {
        Self::parse(
            ShaderProgram::Decode,
            target,
            &[
                include_str!("shaders/cover.wgsl"),
                include_str!("shaders/color.wgsl"),
                include_str!("shaders/rows.wgsl"),
                include_str!("shaders/srgb_transfer.wgsl"),
                include_str!("shaders/pq_transfer.wgsl"),
                include_str!("shaders/decode.wgsl"),
            ],
        )
    }

    pub fn parse_copy(target: ShaderTarget) -> Result<Self, DrawShaderError> {
        Self::parse(
            ShaderProgram::Copy,
            target,
            &[
                include_str!("shaders/cover.wgsl"),
                include_str!("shaders/copy.wgsl"),
            ],
        )
    }

    pub fn parse_levels(target: ShaderTarget) -> Result<Self, DrawShaderError> {
        Self::parse(
            ShaderProgram::Levels,
            target,
            &[
                include_str!("shaders/cover.wgsl"),
                include_str!("shaders/levels.wgsl"),
            ],
        )
    }

    pub fn parse_shadow_mask(target: ShaderTarget) -> Result<Self, DrawShaderError> {
        Self::parse(
            ShaderProgram::ShadowMask,
            target,
            &[
                include_str!("shaders/cover.wgsl"),
                include_str!("shaders/shadow_density.wgsl"),
                include_str!("shaders/shadow_mask.wgsl"),
            ],
        )
    }

    pub fn parse_registered(
        program: ProgramId,
        body: &str,
        input: ProgramInput,
        target: ShaderTarget,
    ) -> Result<Self, DrawShaderError> {
        let reading = match input {
            ProgramInput::Absent => include_str!("shaders/program_coverage.wgsl"),
            ProgramInput::Image => include_str!("shaders/program_image.wgsl"),
        };
        Self::parse(
            ShaderProgram::Registered(program),
            target,
            &[
                &draw_source(ShaderGroup::full()),
                include_str!("shaders/program.wgsl"),
                reading,
                body,
            ],
        )
    }

    fn parse(
        program: ShaderProgram,
        target: ShaderTarget,
        sources: &[&str],
    ) -> Result<Self, DrawShaderError> {
        let source = format!(
            "{}\n{}\n{}\n{}",
            sources.join("\n"),
            target.frame_storage.declarations(program.frame_tables()),
            image_declarations(program.images()),
            wgsl_prelude(target)?
        );
        let mut module =
            wgsl::parse_str(&source).map_err(|source| DrawShaderError::ParseProgram {
                program,
                source: Box::new(source),
            })?;
        target.adapt_module(&mut module);
        Ok(Self {
            id: program,
            target,
            module,
        })
    }

    #[must_use]
    pub const fn id(&self) -> ShaderProgram {
        self.id
    }

    #[must_use]
    pub const fn module(&self) -> &Module {
        &self.module
    }

    pub fn entry_point(&self, entry_point: &str) -> Result<EntryPointModule, DrawShaderError> {
        EntryPointModule::compile(self.id, self.target, &self.module, entry_point)
    }
}

#[cfg(test)]
mod tests;
