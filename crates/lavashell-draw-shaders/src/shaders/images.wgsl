// SPDX-License-Identifier: GPL-3.0-only

fn image_texel(place: vec4<u32>, readable: vec4<u32>, texel: vec2<f32>) -> vec4<f32> {
    let low = vec2<i32>(readable.xy);
    let high = vec2<i32>(readable.zw) - vec2<i32>(1);
    return textureLoad(brush_image, vec2<i32>(place.xy) + clamp(vec2<i32>(texel), low, high), 0);
}

fn image_level(header: u32, level: u32) -> vec4<u32> {
    return frame_word(header + 2u + level);
}

fn readable_in_level(header: u32, level: u32) -> vec4<u32> {
    if (level == 0u) {
        return frame_word(header + 1u);
    }
    return vec4<u32>(vec2<u32>(0u), image_level(header, level).zw);
}

fn image_bilinear(header: u32, level: u32, at: vec2<f32>) -> vec4<f32> {
    let base = image_level(header, 0u);
    let place = image_level(header, level);
    let readable = readable_in_level(header, level);
    let position = at * vec2<f32>(place.zw) / vec2<f32>(base.zw) - vec2<f32>(0.5);
    let below = floor(position);
    let across = position - below;
    let upper_left = image_texel(place, readable, below);
    let upper_right = image_texel(place, readable, below + vec2<f32>(1.0, 0.0));
    let lower_left = image_texel(place, readable, below + vec2<f32>(0.0, 1.0));
    let lower_right = image_texel(place, readable, below + vec2<f32>(1.0));
    let upper = upper_left + (upper_right - upper_left) * across.x;
    let lower = lower_left + (lower_right - lower_left) * across.x;
    return upper + (lower - upper) * across.y;
}

fn image_area(header: u32, level: u32, at: vec2<f32>, footprint: f32) -> vec4<f32> {
    let base = image_level(header, 0u);
    let place = image_level(header, level);
    let readable = readable_in_level(header, level);
    let scale = vec2<f32>(place.zw) / vec2<f32>(base.zw);
    let half_side = clamp(footprint * scale, vec2<f32>(1.0), vec2<f32>(4.0)) * 0.5;
    let low = at * scale - half_side;
    let high = at * scale + half_side;
    let first = floor(low);
    var sum = vec4<f32>(0.0);
    for (var row = 0; row < 5; row++) {
        for (var column = 0; column < 5; column++) {
            let texel = first + vec2<f32>(f32(column), f32(row));
            let covered = max(min(high, texel + vec2<f32>(1.0)) - max(low, texel), vec2<f32>(0.0));
            sum += image_texel(place, readable, texel) * (covered.x * covered.y);
        }
    }
    let side = high - low;
    return sum / (side.x * side.y);
}

fn image_mipmapped(header: u32, at: vec2<f32>) -> vec4<f32> {
    let codes = frame_word(header);
    let detail = bitcast<f32>(codes.z);
    let level = u32(clamp(floor(detail) - 1.0, 0.0, f32(codes.y - 1u)));
    return image_area(header, level, at, exp2(detail));
}

fn image_source(fragment: IndexedFragment) -> vec4<f32> {
    let at = paint_position(
        fragment.paint_index.y,
        local_position(fragment.position, fragment.offset_opacity_clip.xy),
    );
    let header = fragment.paint_index.x;
    var sampled = vec4<f32>(0.0);
    switch frame_word(header).x {
        case SAMPLING_NEAREST: {
            sampled = image_texel(image_level(header, 0u), frame_word(header + 1u), floor(at));
        }
        case SAMPLING_LINEAR: {
            sampled = image_bilinear(header, 0u, at);
        }
        default: {
            sampled = image_mipmapped(header, at);
        }
    }
    return sampled * fragment.offset_opacity_clip.z;
}

fn shade_image(fragment: IndexedFragment) -> Shaded {
    let coverage = covered_or_discarded(vec4<f32>(indexed_coverage(fragment)));
    return Shaded(coverage, image_source(fragment));
}

fn shade_glyph_image(fragment: IndexedFragment) -> Shaded {
    let coverage = masked_coverage(
        indexed_coverage(fragment),
        fragment.shape,
        local_position(fragment.position, fragment.offset_opacity_clip.xy),
    );
    return Shaded(coverage, image_source(fragment));
}

@fragment
fn fs_image_over(fragment: IndexedFragment) -> @location(0) vec4<f32> {
    let coverage = indexed_coverage(fragment);
    if (coverage <= 0.0) {
        return vec4<f32>(0.0);
    }
    return image_source(fragment) * coverage;
}

@fragment
fn fs_image_single(fragment: IndexedFragment) -> @location(0) vec4<f32> {
    let shaded = shade_image(fragment);
    return shaded.source * shaded.coverage;
}

@fragment
fn fs_image_dual(fragment: IndexedFragment) -> DualOutput {
    let shaded = shade_image(fragment);
    return dual_output(shaded);
}

@fragment
fn fs_image_read(fragment: IndexedFragment) -> @location(0) vec4<f32> {
    let shaded = shade_image(fragment);
    return read_output(shaded, pixel_of(fragment.position));
}

@fragment
fn fs_glyph_image_over(fragment: IndexedFragment) -> @location(0) vec4<f32> {
    let coverage = masked_coverage_over(
        indexed_coverage(fragment),
        fragment.shape,
        local_position(fragment.position, fragment.offset_opacity_clip.xy),
    );
    if (all(coverage <= vec4<f32>(0.0))) {
        return vec4<f32>(0.0);
    }
    return image_source(fragment) * coverage;
}

@fragment
fn fs_glyph_image_single(fragment: IndexedFragment) -> @location(0) vec4<f32> {
    let shaded = shade_glyph_image(fragment);
    return shaded.source * shaded.coverage;
}

@fragment
fn fs_glyph_image_dual(fragment: IndexedFragment) -> DualOutput {
    let shaded = shade_glyph_image(fragment);
    return dual_output(shaded);
}

@fragment
fn fs_glyph_image_read(fragment: IndexedFragment) -> @location(0) vec4<f32> {
    let shaded = shade_glyph_image(fragment);
    return read_output(shaded, pixel_of(fragment.position));
}
