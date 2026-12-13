// SPDX-License-Identifier: GPL-3.0-only

fn shadow_density_over_pixel(record: u32, origin: vec2<f32>) -> f32 {
    let x_row = frame_floats_at(record);
    let y_row = frame_floats_at(record + 1u);
    let corners = frame_floats_at(record + 3u);
    let lower_corners = frame_floats_at(record + 4u);
    let center = vec3<f32>(origin + vec2<f32>(0.5), 1.0);
    let x = dot(x_row.xyz, center);
    let y = dot(y_row.xyz, center);
    let caster = RoundedCaster(
        frame_floats_at(record + 2u) - vec4<f32>(x, y, x, y),
        corners.xy,
        corners.zw,
        lower_corners.xy,
        lower_corners.zw,
    );
    let half_width = 0.5 * (abs(x_row.x) + abs(x_row.y));
    return evaluate_shadow_density(caster, x_row.w, y_row.w, half_width);
}
