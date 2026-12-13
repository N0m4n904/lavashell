// SPDX-License-Identifier: GPL-3.0-only
use lavashell_draw::BlendMode;

use super::*;
use crate::{BlendRoute, DualSource};

#[test]
fn a_covered_program_draws_single_source_over_with_and_without_dual_source_blending() {
    for dual_source in DualSource::ALL {
        assert_eq!(
            ProgramBrushing::Covered.route(dual_source),
            BlendRoute::SingleSource(BlendMode::SrcOver)
        );
    }
}

#[test]
fn unorm8_blur_omits_f16_rounding_and_compiles_every_blur_step() -> Result<(), DrawShaderError> {
    let target = ShaderTarget::webgpu(DualSource::Unsupported);
    let f16 = Program::parse_blur(BlurOutput::Float16, target)?;
    let unorm8 = Program::parse_blur(BlurOutput::Unorm8, target)?;
    for step in BlurStep::ALL {
        let entry = step.fragment_entry();
        let f16_wgsl = f16.entry_point(entry)?.write_wgsl()?;
        let unorm8_wgsl = unorm8.entry_point(entry)?.write_wgsl()?;
        assert!(f16_wgsl.contains("pack2x16float"), "{entry}");
        assert!(!unorm8_wgsl.contains("pack2x16float"), "{entry}");
        assert!(!unorm8_wgsl.contains("unpack2x16float"), "{entry}");
    }
    Ok(())
}

#[test]
fn shadow_mask_program_compiles_for_vulkan_and_webgpu() -> Result<(), DrawShaderError> {
    let vulkan = Program::parse_shadow_mask(ShaderTarget::VULKAN)?;
    let webgpu = Program::parse_shadow_mask(ShaderTarget::webgpu(DualSource::Unsupported))?;
    for entry in [COVER_VERTEX_ENTRY, SHADOW_MASK_ENTRY] {
        drop(vulkan.entry_point(entry)?);
        assert_ne!(webgpu.entry_point(entry)?.write_wgsl()?, "");
    }
    let fragment_wgsl = webgpu.entry_point(SHADOW_MASK_ENTRY)?.write_wgsl()?;
    assert!(fragment_wgsl.contains("pack2x16float"));
    Ok(())
}

mod constant_layouts;
mod image_bindings;
mod instance_layout;
mod lean_varyings;
