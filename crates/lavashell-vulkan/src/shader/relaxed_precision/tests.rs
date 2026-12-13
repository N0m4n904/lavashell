// SPDX-License-Identifier: GPL-3.0-only
use crate::shader::{
    RelaxPrecisionError, ShaderError, ShaderPrecision, ShaderStage, ValidatedShaderWords,
};
use lavashell_test_ash::{
    RelaxedOpKind, RelaxedPrecisionAudit, UnreadableSpirv, inspect_relaxed_precision,
};

#[derive(Debug, thiserror::Error)]
enum TestError {
    #[error("the test shader is not WGSL")]
    Parse(#[source] naga::front::wgsl::ParseError),
    #[error(transparent)]
    Shader(#[from] ShaderError),
    #[error(transparent)]
    Read(#[from] UnreadableSpirv),
    #[error(transparent)]
    SpirvVal(#[from] lavashell_test_ash::SpirvValError),
}

fn compile_and_audit(source: &str, entry_point: &str) -> Result<RelaxedPrecisionAudit, TestError> {
    let module = naga::front::wgsl::parse_str(source).map_err(TestError::Parse)?;
    let words = ValidatedShaderWords::compile(&module, ShaderStage::Fragment, entry_point)?
        .with_precision(ShaderPrecision::RelaxedFragmentColor)?;
    lavashell_test_ash::validate_spirv_words(words.words())?;
    let audit = inspect_relaxed_precision(words.words())?;
    assert_eq!(audit.violations, Vec::new());
    Ok(audit)
}

#[test]
fn relaxing_a_vertex_shader_returns_not_fragment_shader_error() -> Result<(), TestError> {
    let source = "
        struct VertexOut {
            @builtin(position) position: vec4<f32>,
            @location(0) color: vec4<f32>,
        };
        @vertex
        fn vs_main(@builtin(vertex_index) idx: u32) -> VertexOut {
            let x = f32(idx);
            return VertexOut(vec4<f32>(x, 0.0, 0.0, 1.0), vec4<f32>(1.0, 0.5, 0.25, 1.0));
        }
    ";
    let module = naga::front::wgsl::parse_str(source).map_err(TestError::Parse)?;
    let compiled = ValidatedShaderWords::compile(&module, ShaderStage::Vertex, "vs_main")?;
    let result = compiled.with_precision(ShaderPrecision::RelaxedFragmentColor);
    assert!(matches!(
        result,
        Err(ShaderError::RelaxPrecision(
            RelaxPrecisionError::NotFragmentShader
        ))
    ));
    Ok(())
}

#[test]
fn blur_color_accumulation_relaxes_while_coordinates_and_buffer_loads_stay_full()
-> Result<(), TestError> {
    let source = "
        @group(0) @binding(0) var src_image: texture_2d<f32>;
        @group(0) @binding(1) var<storage, read> words: array<vec4<u32>>;
        @group(0) @binding(2) var src_sampler: sampler;

        fn weight(i: u32) -> f32 {
            let packed = bitcast<vec4<f32>>(words[i >> 2u]);
            return packed[i & 3u];
        }

        fn finish(color: vec4<f32>) -> vec4<f32> {
            return color;
        }

        @fragment
        fn fs_blur(@builtin(position) pos: vec4<f32>) -> @location(0) vec4<f32> {
            let base = vec2<i32>(floor(pos.xy));
            let center = vec2<f32>(base) + vec2<f32>(0.5);
            let inv_size = vec2<f32>(1.0) / vec2<f32>(textureDimensions(src_image));
            var sum = textureLoad(src_image, base, 0) * weight(0u);
            for (var d = 1u; d < 4u; d += 2u) {
                let w0 = weight(d);
                let w1 = weight(d + 1u);
                let w = w0 + w1;
                let delta = select(0.0, w1 / w, w > 0.0);
                let offset = vec2<f32>(f32(d) + delta, 0.0);
                sum += (textureSampleLevel(src_image, src_sampler, (center + offset) * inv_size, 0.0)
                    + textureSampleLevel(src_image, src_sampler, (center - offset) * inv_size, 0.0))
                    * w;
            }
            return finish(sum);
        }
    ";
    let audit = compile_and_audit(source, "fs_blur")?;
    assert!(audit.op_kinds.contains(&RelaxedOpKind::ImageSampleOrFetch));
    assert!(audit.op_kinds.contains(&RelaxedOpKind::ColorArithmetic));
    assert!(audit.op_kinds.contains(&RelaxedOpKind::FunctionCall));
    assert_eq!(audit.decorated_output_vars, 1);
    assert_eq!(audit.decorated_input_loads, 0);
    Ok(())
}

#[test]
fn shape_color_input_relaxes_while_packed_geometry_varyings_stay_full() -> Result<(), TestError> {
    let source = "
        struct ShapeFragment {
            @builtin(position) position: vec4<f32>,
            @location(0) @interpolate(flat) offset_opacity_clip: vec4<f32>,
            @location(1) @interpolate(flat) bounds: vec4<f32>,
            @location(2) @interpolate(flat) color: vec4<f32>,
        };

        fn coverage(frag: ShapeFragment) -> f32 {
            let local = floor(frag.position.xy) - frag.offset_opacity_clip.xy;
            let inside = local.x >= frag.bounds.x && local.y >= frag.bounds.y;
            let clip_ok = frag.offset_opacity_clip.w == 0.0 || inside;
            return select(0.0, 1.0, clip_ok);
        }

        fn source_color(frag: ShapeFragment) -> vec4<f32> {
            return frag.color * frag.offset_opacity_clip.z;
        }

        @fragment
        fn fs_shape(frag: ShapeFragment) -> @location(0) vec4<f32> {
            let cov = coverage(frag);
            if (cov <= 0.0) {
                return vec4<f32>(0.0);
            }
            return source_color(frag) * cov;
        }
    ";
    let audit = compile_and_audit(source, "fs_shape")?;
    assert_eq!(audit.decorated_input_loads, 1);
    assert!(audit.op_kinds.contains(&RelaxedOpKind::CompositeExtract));
    assert!(audit.op_kinds.contains(&RelaxedOpKind::ColorArithmetic));
    assert!(audit.op_kinds.contains(&RelaxedOpKind::FunctionCall));
    Ok(())
}

#[test]
fn ramp_uv_varying_named_color_stays_full_while_sampled_ramp_relaxes() -> Result<(), TestError> {
    let source = "
        @group(0) @binding(0) var ramp_image: texture_2d<f32>;
        @group(0) @binding(1) var linear_sampler: sampler;

        struct RampFragment {
            @builtin(position) position: vec4<f32>,
            @location(0) @interpolate(flat) offset_opacity_clip: vec4<f32>,
            @location(1) @interpolate(flat) color: vec4<f32>,
            @location(2) paint_at: vec2<f32>,
        };

        @fragment
        fn fs_ramp(frag: RampFragment) -> @location(0) vec4<f32> {
            let t = clamp(frag.paint_at.x, 0.0, 1.0);
            let uv = vec2<f32>(frag.color.x + t * frag.color.y, frag.color.z);
            return textureSampleLevel(ramp_image, linear_sampler, uv, 0.0)
                * frag.offset_opacity_clip.z;
        }
    ";
    let audit = compile_and_audit(source, "fs_ramp")?;
    assert_eq!(audit.decorated_input_loads, 0);
    assert!(audit.op_kinds.contains(&RelaxedOpKind::ImageSampleOrFetch));
    assert!(audit.op_kinds.contains(&RelaxedOpKind::ColorArithmetic));
    Ok(())
}

#[test]
fn unpremultiply_division_stays_full_while_dual_source_outputs_relax() -> Result<(), TestError> {
    let source = "
        enable dual_source_blending;
        @group(0) @binding(0) var tex: texture_2d<f32>;
        @group(0) @binding(1) var samp: sampler;

        struct DualOutput {
            @location(0) @blend_src(0) color: vec4<f32>,
            @location(0) @blend_src(1) kept: vec4<f32>,
        };

        @fragment
        fn fs_dual(@location(0) uv: vec2<f32>) -> DualOutput {
            let sampled = textureSampleLevel(tex, samp, uv, 0.0);
            let alpha = clamp(sampled.a, 0.0, 1.0);
            var unpre = vec3<f32>(0.0);
            if (alpha > 0.0001) {
                unpre = sampled.rgb / alpha;
            }
            let kept = vec4<f32>(1.0 - alpha);
            return DualOutput(vec4<f32>(unpre * alpha, alpha), kept);
        }
    ";
    let audit = compile_and_audit(source, "fs_dual")?;
    assert_eq!(audit.decorated_output_vars, 2);
    assert!(audit.op_kinds.contains(&RelaxedOpKind::ImageSampleOrFetch));
    Ok(())
}

#[test]
fn coordinate_taint_propagates_through_matrix_derivative_and_component_stores()
-> Result<(), TestError> {
    let source = "
        @group(0) @binding(0) var tex: texture_2d<f32>;
        @group(0) @binding(1) var samp: sampler;

        @fragment
        fn fs_taint(
            @location(0) packed_a: vec4<f32>,
            @location(1) packed_b: vec4<f32>,
        ) -> @location(0) vec4<f32> {
            let transform = mat2x2<f32>(packed_a.xy, packed_a.zw);
            let warped = transform * dpdx(packed_b.xy);
            var uv = vec2<f32>(0.0, 0.0);
            uv.x = warped.x + packed_b.z;
            uv.y = warped.y + packed_b.w;
            return textureSampleLevel(tex, samp, uv, 0.0) + packed_a * 0.25 + packed_b * 0.25;
        }
    ";
    let audit = compile_and_audit(source, "fs_taint")?;
    assert_eq!(audit.decorated_input_loads, 0);
    assert!(audit.op_kinds.contains(&RelaxedOpKind::ImageSampleOrFetch));
    Ok(())
}

#[test]
fn coordinate_taint_propagates_through_local_struct_variable_load() -> Result<(), TestError> {
    let source = "
        @group(0) @binding(0) var tex: texture_2d<f32>;
        @group(0) @binding(1) var samp: sampler;

        struct PackedFragment {
            @location(0) coords: vec4<f32>,
        };

        @fragment
        fn fs_local_struct(frag: PackedFragment) -> @location(0) vec4<f32> {
            var local_frag = frag;
            let uv = vec2<f32>(local_frag.coords.x, local_frag.coords.y);
            return textureSampleLevel(tex, samp, uv, 0.0) + local_frag.coords * 0.1;
        }
    ";
    let audit = compile_and_audit(source, "fs_local_struct")?;
    assert_eq!(audit.decorated_input_loads, 0);
    assert!(audit.op_kinds.contains(&RelaxedOpKind::ImageSampleOrFetch));
    Ok(())
}

#[test]
fn function_parameter_stays_full_when_second_call_site_passes_coordinate_tainted_value()
-> Result<(), TestError> {
    let source = "
        @group(0) @binding(0) var tex: texture_2d<f32>;
        @group(0) @binding(1) var samp: sampler;

        fn scale_color(value: vec4<f32>) -> vec4<f32> {
            return value * 0.5;
        }

        @fragment
        fn fs_multi_call(
            @location(0) @interpolate(flat) color: vec4<f32>,
            @location(1) @interpolate(flat) coords: vec4<f32>,
        ) -> @location(0) vec4<f32> {
            let from_color = scale_color(color);
            let from_coords = scale_color(coords);
            let sampled = textureSampleLevel(tex, samp, coords.xy, 0.0);
            return sampled + from_color + from_coords;
        }
    ";
    let audit = compile_and_audit(source, "fs_multi_call")?;
    assert_eq!(audit.decorated_input_loads, 1);
    assert!(audit.op_kinds.contains(&RelaxedOpKind::ImageSampleOrFetch));
    assert!(!audit.op_kinds.contains(&RelaxedOpKind::FunctionCall));
    assert!(!audit.op_kinds.contains(&RelaxedOpKind::ColorArithmetic));
    Ok(())
}
