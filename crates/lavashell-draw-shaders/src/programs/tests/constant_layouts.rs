// SPDX-License-Identifier: GPL-3.0-only
use super::{BlurOutput, DrawShaderError, Program, ShaderGroup, ShaderTarget};
use crate::blend_route::DualSource;
use crate::records::{
    BlurConstants, DecodeConstants, DrawConstants, EncodeConstants, LevelConstants,
    ShadowMaskConstants,
};
use naga::{AddressSpace, ArraySize, Handle, Module, ResourceBinding, Type, TypeInner, VectorSize};

// https://registry.khronos.org/OpenGL/specs/es/3.0/es_spec_3.0.pdf
const STD140_VECTOR_ALIGNMENT: u32 = 16;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Std140 {
    alignment: u32,
    size: u32,
}

const fn rounded_up(value: u32, alignment: u32) -> u32 {
    value.next_multiple_of(alignment)
}

fn std140(module: &Module, ty: Handle<Type>) -> Option<Std140> {
    match &module.types[ty].inner {
        TypeInner::Scalar(scalar) => {
            let size = u32::from(scalar.width);
            Some(Std140 {
                alignment: size,
                size,
            })
        }
        TypeInner::Vector { size, scalar } => {
            let width = u32::from(scalar.width);
            let (alignment, components) = match size {
                VectorSize::Bi => (2 * width, 2),
                VectorSize::Tri => (4 * width, 3),
                VectorSize::Quad => (4 * width, 4),
            };
            Some(Std140 {
                alignment,
                size: components * width,
            })
        }
        TypeInner::Array {
            base,
            size: ArraySize::Constant(count),
            stride,
        } => {
            let element = std140(module, *base)?;
            let alignment = rounded_up(element.alignment, STD140_VECTOR_ALIGNMENT);
            let std140_stride = rounded_up(element.size, alignment);
            (std140_stride == *stride).then_some(Std140 {
                alignment,
                size: std140_stride * count.get(),
            })
        }
        TypeInner::Struct { members, span } => {
            let mut end = 0;
            let mut alignment = STD140_VECTOR_ALIGNMENT;
            for member in members {
                let layout = std140(module, member.ty)?;
                if member.offset != rounded_up(end, layout.alignment) {
                    return None;
                }
                end = member.offset + layout.size;
                alignment = alignment.max(layout.alignment);
            }
            let size = rounded_up(end, alignment);
            (size == *span).then_some(Std140 { alignment, size })
        }
        _ => None,
    }
}

fn uniform_constants(program: &Program) -> Option<Handle<Type>> {
    (program.module().global_variables.iter())
        .map(|(_, variable)| variable)
        .find(|variable| variable.space == AddressSpace::Uniform)
        .map(|variable| variable.ty)
}

#[test]
fn every_constants_block_keeps_the_std140_layout_and_size_of_its_record()
-> Result<(), DrawShaderError> {
    let target = ShaderTarget::webgl2(
        ResourceBinding {
            group: 2,
            binding: 0,
        },
        DualSource::Unsupported,
    );
    let blocks = [
        (
            Program::parse_draw(ShaderGroup::full(), target)?,
            size_of::<DrawConstants>(),
        ),
        (
            Program::parse_blur(BlurOutput::Float16, target)?,
            size_of::<BlurConstants>(),
        ),
        (
            Program::parse_blur(BlurOutput::Unorm8, target)?,
            size_of::<BlurConstants>(),
        ),
        (Program::parse_levels(target)?, size_of::<LevelConstants>()),
        (
            Program::parse_shadow_mask(target)?,
            size_of::<ShadowMaskConstants>(),
        ),
        (Program::parse_encode(target)?, size_of::<EncodeConstants>()),
        (Program::parse_decode(target)?, size_of::<DecodeConstants>()),
    ];
    for (program, record_size) in blocks {
        let constants = uniform_constants(&program);
        let layout = constants.and_then(|ty| std140(program.module(), ty));
        let size = layout.map(|layout| usize::try_from(layout.size));
        assert!(
            matches!(size, Some(Ok(size)) if size == record_size),
            "{:?} {layout:?}",
            program.id()
        );
    }
    Ok(())
}
