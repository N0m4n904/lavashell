// SPDX-License-Identifier: GPL-3.0-only
fn axis_corner_cut(
    raw_qx0: f32,
    raw_qx1: f32,
    raw_py0: f32,
    raw_py1: f32,
    rx: f32,
    ry: f32,
) -> f32 {
    let qx0 = clamp(raw_qx0, 0.0, rx);
    let qx1 = clamp(raw_qx1, qx0, rx);
    let py0 = clamp(raw_py0, 0.0, ry);
    let py1 = clamp(raw_py1, py0, ry);
    let box_area = (qx1 - qx0) * (py1 - py0);
    if (box_area <= 0.0) {
        return 0.0;
    }
    let inv_rx = 1.0 / rx;
    let inv_ry = 1.0 / ry;
    let one_minus_u1 = qx0 * inv_rx;
    let one_minus_v1 = py0 * inv_ry;
    let u1 = (rx - qx0) * inv_rx;
    let v1 = (ry - py0) * inv_ry;
    let inside1 = select(
        u1 * u1 <= one_minus_v1 * (1.0 + v1),
        v1 * v1 <= one_minus_u1 * (1.0 + u1),
        u1 >= v1,
    );
    if (inside1) {
        return 0.0;
    }
    let one_minus_u0 = qx1 * inv_rx;
    let one_minus_v0 = py1 * inv_ry;
    let u0 = (rx - qx1) * inv_rx;
    let v0 = (ry - py1) * inv_ry;
    let outside0 = select(
        u0 * u0 >= one_minus_v0 * (1.0 + v0),
        v0 * v0 >= one_minus_u0 * (1.0 + u0),
        u0 >= v0,
    );
    if (outside0) {
        return box_area;
    }
    let u_at_v0 = sqrt(max(0.0, one_minus_v0 * (1.0 + v0)));
    let q_at_v0 = rx * (v0 * v0 / (1.0 + u_at_v0));
    let hits_v0 = q_at_v0 > qx0;
    let q_lo = clamp(select(qx0, q_at_v0, hits_v0), qx0, qx1);
    var h1_raw = 0.0;
    if (!hits_v0) {
        let y_hi = sqrt(max(0.0, one_minus_u1 * (1.0 + u1)));
        h1_raw = select(
            ry * y_hi - (ry - py1),
            py1 - ry * (u1 * u1 / (1.0 + y_hi)),
            y_hi > 0.5,
        );
    }
    let u_at_v1 = sqrt(max(0.0, one_minus_v1 * (1.0 + v1)));
    let q_at_v1 = rx * (v1 * v1 / (1.0 + u_at_v1));
    let hits_v1 = q_at_v1 < qx1;
    let q_hi = clamp(select(qx1, q_at_v1, hits_v1), q_lo, qx1);
    let clipped_at_v1 = hits_v1 && q_at_v1 > q_lo;
    let box_h = py1 - py0;
    var h0_raw = box_h;
    if (!clipped_at_v1) {
        let y_lo = sqrt(max(0.0, one_minus_u0 * (1.0 + u0)));
        h0_raw = select(
            ry * y_lo - (ry - py1),
            py1 - ry * (u0 * u0 / (1.0 + y_lo)),
            y_lo > 0.5,
        );
    }
    let h0 = clamp(h0_raw, 0.0, box_h);
    let h1 = clamp(h1_raw, 0.0, h0);
    let flat_area = max(0.0, qx1 - q_hi) * box_h;
    let curve_w = max(0.0, q_hi - q_lo);
    var curved_area = 0.0;
    if (curve_w > 0.0) {
        let trap_area = 0.5 * (h0 + h1) * curve_w;
        let du = curve_w * inv_rx;
        let dy = max(0.0, h0 - h1) * inv_ry;
        let s = 0.5 * sqrt(du * du + dy * dy);
        var cap: f32;
        if (s <= 0.25) {
            let s2 = s * s;
            cap = s * s2 * (2.0 / 3.0 + s2 * (0.2 + s2 * (3.0 / 28.0 + s2 * (5.0 / 72.0 + s2 * (35.0 / 704.0)))));
        } else {
            let clamped = min(s, 1.0);
            cap = asin(clamped) - clamped * sqrt(max(0.0, 1.0 - clamped * clamped));
        }
        curved_area = trap_area + rx * ry * cap;
    }
    let inside = clamp(flat_area + curved_area, 0.0, box_area);
    return box_area - inside;
}

fn axis_rrect_corner_cut(
    bounds: vec4<f32>,
    clipped: vec4<f32>,
    row_radii: vec4<f32>,
    is_right: bool,
    is_bottom: bool,
) -> f32 {
    let radii = select(row_radii.xy, row_radii.zw, is_right != is_bottom);
    if (radii.x <= 0.0 || radii.y <= 0.0) {
        return 0.0;
    }
    let min_x = select(bounds.x, bounds.z - radii.x, is_right);
    let max_x = select(bounds.x + radii.x, bounds.z, is_right);
    let min_y = select(bounds.y, bounds.w - radii.y, is_bottom);
    let max_y = select(bounds.y + radii.y, bounds.w, is_bottom);
    let corner = intersect_rects(clipped, vec4<f32>(min_x, min_y, max_x, max_y));
    if (is_empty_rect(corner)) {
        return 0.0;
    }
    let raw_qx0 = select(corner.x - bounds.x, bounds.z - corner.z, is_right);
    let raw_qx1 = select(corner.z - bounds.x, bounds.z - corner.x, is_right);
    let raw_py0 = select(corner.y - bounds.y, bounds.w - corner.w, is_bottom);
    let raw_py1 = select(corner.w - bounds.y, bounds.w - corner.y, is_bottom);
    return axis_corner_cut(raw_qx0, raw_qx1, raw_py0, raw_py1, radii.x, radii.y);
}

fn axis_rrect_area(at: u32, origin: vec2<f32>, domain: vec4<f32>) -> f32 {
    let bounds = outline_bounds(at, origin);
    let clipped = intersect_rects(domain, bounds);
    if (is_empty_rect(clipped)) {
        return 0.0;
    }
    let top_radii = frame_floats_at(at + 1u);
    let bottom_radii = frame_floats_at(at + 2u);
    let left_inset = max(top_radii.x, bottom_radii.z);
    let right_inset = max(top_radii.z, bottom_radii.x);
    let in_left = clipped.x < bounds.x + left_inset;
    let in_right = clipped.z > bounds.z - right_inset;
    if (!in_left && !in_right) {
        return domain_area(clipped);
    }
    let top_inset = max(top_radii.y, top_radii.w);
    let bottom_inset = max(bottom_radii.w, bottom_radii.y);
    let in_top = clipped.y < bounds.y + top_inset;
    let in_bottom = clipped.w > bounds.w - bottom_inset;
    if (!in_top && !in_bottom) {
        return domain_area(clipped);
    }
    var area = domain_area(clipped);
    let x_mask = select(0u, 5u, in_left) | select(0u, 10u, in_right);
    let y_mask = select(0u, 3u, in_top) | select(0u, 12u, in_bottom);
    var pending = x_mask & y_mask;
    let corners = countOneBits(pending);
    for (var i = 0u; i < corners; i++) {
        let corner = countTrailingZeros(pending);
        pending &= pending - 1u;
        let is_bottom = corner >= 2u;
        let row_radii = select(top_radii, bottom_radii, is_bottom);
        area -= axis_rrect_corner_cut(bounds, clipped, row_radii, (corner & 1u) != 0u, is_bottom);
    }
    return max(0.0, area);
}

fn axis_shape_area(shape: vec4<u32>, origin: vec2<f32>, domain: vec4<f32>) -> f32 {
    let is_band = shape.x == SHAPE_AXIS_BAND;
    let is_cutout = shape.x == SHAPE_AXIS_CUTOUT;
    var area = select(0.0, domain_area(domain), is_cutout);
    let passes = select(1u, 2u, is_band);
    for (var pass_index = 0u; pass_index < passes; pass_index++) {
        let subtract = is_cutout || pass_index == 1u;
        let record = select(shape.y, shape.z, subtract);
        let part = axis_rrect_area(record, origin, domain);
        area += select(part, -part, subtract);
    }
    return max(0.0, area);
}
