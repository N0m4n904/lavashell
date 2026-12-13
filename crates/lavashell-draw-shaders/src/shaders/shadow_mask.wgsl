// SPDX-License-Identifier: GPL-3.0-only

struct ShadowMaskConstants {
    caster: vec4<f32>,
    upper_corners: vec4<f32>,
    lower_corners: vec4<f32>,
    x_map: vec4<f32>,
    y_map: vec4<f32>,
    cell_offset: vec2<u32>,
    step: vec2<u32>,
};

var<push_constant> shadow_mask: ShadowMaskConstants;

@fragment
fn fs_shadow_mask(@builtin(position) position: vec4<f32>) -> @location(0) vec4<f32> {
    let pixel = max(vec2<u32>(floor(position.xy)), shadow_mask.cell_offset);
    let texel = vec2<f32>(pixel - shadow_mask.cell_offset);
    let device = shadow_mask.y_map.zw + texel * vec2<f32>(shadow_mask.step);
    let x = shadow_mask.x_map.x * device.x + shadow_mask.x_map.y;
    let y = shadow_mask.y_map.x * device.y + shadow_mask.y_map.y;
    let caster = RoundedCaster(
        shadow_mask.caster - vec4<f32>(x, y, x, y),
        shadow_mask.upper_corners.xy,
        shadow_mask.upper_corners.zw,
        shadow_mask.lower_corners.xy,
        shadow_mask.lower_corners.zw,
    );
    let half_width = 0.5 * abs(shadow_mask.x_map.x);
    let density = evaluate_shadow_density(
        caster,
        shadow_mask.x_map.z,
        shadow_mask.x_map.w,
        half_width,
    );
    let rounded = unpack2x16float(pack2x16float(vec2<f32>(density, 0.0))).x;
    return vec4<f32>(rounded, 0.0, 0.0, 1.0);
}
