// SPDX-License-Identifier: GPL-3.0-only
// https://dlmf.nist.gov/3.5#v
const GAUSS_LEGENDRE_NODES: vec4<f32> = vec4<f32>(
    0.1834346424956498, 0.525532409916329, 0.7966664774136267, 0.9602898564975363,
);
const GAUSS_LEGENDRE_WEIGHTS: vec4<f32> = vec4<f32>(
    0.362683783378362, 0.3137066458778873, 0.2223810344533745, 0.1012285362903763,
);
const SQRT_PI: f32 = 1.7724538509055159;
const SQRT_TAU: f32 = 2.5066282746310002;
const FRAC_1_SQRT_2: f32 = 0.7071067811865476;
const F32_MIN_POSITIVE: f32 = 0x1p-126f;
const F32_EPSILON: f32 = 0x1p-23f;
const FACTORIAL_NINE: f32 = 362880.0;
const GAUSSIAN_SEVENTH_DERIVATIVE_PEAK: f32 = 14.178;
const AVERAGING_SERIES_REMAINDER_PER_EIGHTH_POWER: f32 = GAUSSIAN_SEVENTH_DERIVATIVE_PEAK / FACTORIAL_NINE;
// https://personal.math.ubc.ca/~cbm/aands/page_299.htm
const ERF_ERROR_BOUND: f32 = 1.5e-7;
const SERIES_HALF_WIDTH_IN_SIGMAS_SQUARED_LIMIT: f32 = sqrt(sqrt(0.5 * ERF_ERROR_BOUND / AVERAGING_SERIES_REMAINDER_PER_EIGHTH_POWER));

struct RoundedCaster {
    edges: vec4<f32>,
    top_left: vec2<f32>,
    top_right: vec2<f32>,
    bottom_right: vec2<f32>,
    bottom_left: vec2<f32>,
};

struct ShadowAroundPixel {
    caster: RoundedCaster,
    reach: f32,
    inverse_sigma: f32,
    erf_scale: f32,
    gaussian_peak: f32,
    half_width: f32,
    half_width_in_sigmas_squared: f32,
};

struct ErfTerms {
    value: f32,
    gaussian: f32,
};

fn erf_terms(u: f32) -> ErfTerms {
    let magnitude = abs(u);
    let t = 1.0 / (1.0 + 0.3275911 * magnitude);
    let polynomial = ((((1.061405429 * t - 1.453152027) * t + 1.421413741) * t - 0.284496736) * t + 0.254829592) * t;
    let gaussian = exp(-magnitude * magnitude);
    return ErfTerms(sign(u) * (1.0 - polynomial * gaussian), gaussian);
}

fn erf_integral(u: f32) -> f32 {
    let terms = erf_terms(u);
    return u * terms.value + terms.gaussian / SQRT_PI;
}

fn cdf_within_reach(shadow: ShadowAroundPixel, distance: f32) -> f32 {
    if (distance >= shadow.reach) {
        return 1.0;
    }
    if (distance <= -shadow.reach) {
        return 0.0;
    }
    return 0.5 + 0.5 * erf_terms(distance * shadow.erf_scale).value;
}

fn gaussian_interval(shadow: ShadowAroundPixel, low: f32, high: f32) -> f32 {
    return cdf_within_reach(shadow, high) - cdf_within_reach(shadow, low);
}

fn pixel_averaged_cdf_by_series(shadow: ShadowAroundPixel, distance: f32) -> f32 {
    let terms = erf_terms(distance * shadow.erf_scale);
    let t = distance * shadow.inverse_sigma;
    let t_squared = t * t;
    let half_width_squared = shadow.half_width_in_sigmas_squared;
    let sixth_power_term = ((t_squared - 10.0) * t_squared + 15.0) / 5040.0;
    let fourth_power_terms = (t_squared - 3.0) / 120.0 + half_width_squared * sixth_power_term;
    let correction = t * half_width_squared * (1.0 / 6.0 + half_width_squared * fourth_power_terms);
    return 0.5 + 0.5 * terms.value - terms.gaussian / SQRT_TAU * correction;
}

fn pixel_averaged_cdf_in_closed_form(shadow: ShadowAroundPixel, distance: f32) -> f32 {
    let u = distance * shadow.erf_scale;
    let half_width = shadow.half_width * shadow.erf_scale;
    return 0.5 + 0.25 * (erf_integral(u + half_width) - erf_integral(u - half_width)) / half_width;
}

fn pixel_averaged_cdf(shadow: ShadowAroundPixel, distance: f32) -> f32 {
    let reach = shadow.reach + shadow.half_width;
    if (distance >= reach) {
        return 1.0;
    }
    if (distance <= -reach) {
        return 0.0;
    }
    if (shadow.half_width_in_sigmas_squared <= SERIES_HALF_WIDTH_IN_SIGMAS_SQUARED_LIMIT) {
        return pixel_averaged_cdf_by_series(shadow, distance);
    }
    return pixel_averaged_cdf_in_closed_form(shadow, distance);
}

struct CurvedBandSides {
    left_fixed: bool,
    right_fixed: bool,
    left_x: f32,
    right_x: f32,
    left_cdf: f32,
    right_cdf: f32,
};

fn corner_inset(radius: vec2<f32>, depth: f32) -> f32 {
    let fraction = depth / radius.y;
    return radius.x - radius.x * sqrt(max(1.0 - fraction * fraction, 0.0));
}

fn side_inset(caster: RoundedCaster, at: f32, top: vec2<f32>, bottom: vec2<f32>) -> f32 {
    if (top.y > 0.0 && at < caster.edges.y + top.y) {
        return corner_inset(top, caster.edges.y + top.y - at);
    }
    if (bottom.y > 0.0 && at > caster.edges.w - bottom.y) {
        return corner_inset(bottom, at - (caster.edges.w - bottom.y));
    }
    return 0.0;
}

fn band_max_inset(edges: vec4<f32>, band: vec2<f32>, top: vec2<f32>, bottom: vec2<f32>) -> f32 {
    var inset = 0.0;
    if (top.y > 0.0 && band.x < edges.y + top.y) {
        inset = max(inset, corner_inset(top, edges.y + top.y - band.x));
    }
    if (bottom.y > 0.0 && band.y > edges.w - bottom.y) {
        inset = max(inset, corner_inset(bottom, band.y - (edges.w - bottom.y)));
    }
    return inset;
}

fn band_min_inset(edges: vec4<f32>, band: vec2<f32>, top: vec2<f32>, bottom: vec2<f32>) -> f32 {
    let top_limit = edges.y + top.y;
    let bottom_limit = edges.w - bottom.y;
    if (top.y > 0.0 && band.y <= top_limit) {
        return corner_inset(top, top_limit - band.y);
    }
    if (bottom.y > 0.0 && band.x >= bottom_limit && !(top.y > 0.0 && band.x < top_limit)) {
        return corner_inset(bottom, band.x - bottom_limit);
    }
    return 0.0;
}

fn x_span(caster: RoundedCaster, at: f32) -> vec2<f32> {
    return vec2<f32>(
        caster.edges.x + side_inset(caster, at, caster.top_left, caster.bottom_left),
        caster.edges.z - side_inset(caster, at, caster.top_right, caster.bottom_right),
    );
}

fn curved_node(shadow: ShadowAroundPixel, sides: CurvedBandSides, at: f32, weight: f32) -> f32 {
    var left_x = sides.left_x;
    if (!sides.left_fixed) {
        left_x = shadow.caster.edges.x + side_inset(shadow.caster, at, shadow.caster.top_left, shadow.caster.bottom_left);
    }
    var right_x = sides.right_x;
    if (!sides.right_fixed) {
        right_x = shadow.caster.edges.z - side_inset(shadow.caster, at, shadow.caster.top_right, shadow.caster.bottom_right);
    }
    if (right_x <= left_x) {
        return 0.0;
    }
    var left_cdf = sides.left_cdf;
    if (!sides.left_fixed) {
        left_cdf = pixel_averaged_cdf(shadow, left_x);
    }
    var right_cdf = sides.right_cdf;
    if (!sides.right_fixed) {
        right_cdf = pixel_averaged_cdf(shadow, right_x);
    }
    let share = right_cdf - left_cdf;
    if (share == 0.0) {
        return 0.0;
    }
    let offset = at * shadow.inverse_sigma;
    return weight * share * exp(-0.5 * offset * offset);
}

const SHADOW_BANDS: u32 = 5u;

fn gauss_legendre_node(index: u32) -> f32 {
    let low = select(GAUSS_LEGENDRE_NODES.x, GAUSS_LEGENDRE_NODES.y, index == 1u);
    let high = select(GAUSS_LEGENDRE_NODES.z, GAUSS_LEGENDRE_NODES.w, index == 3u);
    return select(low, high, index >= 2u);
}

fn gauss_legendre_weight(index: u32) -> f32 {
    let low = select(GAUSS_LEGENDRE_WEIGHTS.x, GAUSS_LEGENDRE_WEIGHTS.y, index == 1u);
    let high = select(GAUSS_LEGENDRE_WEIGHTS.z, GAUSS_LEGENDRE_WEIGHTS.w, index == 3u);
    return select(low, high, index >= 2u);
}

fn curved_window_integral(shadow: ShadowAroundPixel, sides: CurvedBandSides, low: f32, high: f32) -> f32 {
    if (high <= low) {
        return 0.0;
    }
    let middle = 0.5 * (low + high);
    let half = 0.5 * (high - low);
    var sum = 0.0;
    for (var index = 0u; index < 4u; index++) {
        let offset = half * gauss_legendre_node(index);
        let weight = gauss_legendre_weight(index);
        sum += curved_node(shadow, sides, middle - offset, weight)
            + curved_node(shadow, sides, middle + offset, weight);
    }
    return sum * (half * shadow.gaussian_peak);
}

fn curved_band_density(shadow: ShadowAroundPixel, sides: CurvedBandSides, band: vec2<f32>) -> f32 {
    let pixel_row = clamp(0.0, band.x, band.y);
    var density = 0.0;
    for (var part = 0u; part < 2u; part++) {
        let low = select(band.x, pixel_row, part == 1u);
        let high = select(pixel_row, band.y, part == 1u);
        density += curved_window_integral(shadow, sides, low, high);
    }
    return density;
}

struct ShadowBandWindow {
    rows: vec2<f32>,
    left_edge_cdf: f32,
    right_edge_cdf: f32,
    full_share: f32,
    x_reach: f32,
};

fn shadow_band_density(
    shadow: ShadowAroundPixel,
    window: ShadowBandWindow,
    band: vec2<f32>,
    straight_middle: bool,
) -> f32 {
    let clipped = vec2<f32>(max(band.x, window.rows.x), min(band.y, window.rows.y));
    if (clipped.y <= clipped.x) {
        return 0.0;
    }
    if (straight_middle) {
        return window.full_share * gaussian_interval(shadow, clipped.x, clipped.y);
    }
    let caster = shadow.caster.edges;
    let left_max = band_max_inset(caster, clipped, shadow.caster.top_left, shadow.caster.bottom_left);
    let right_max = band_max_inset(caster, clipped, shadow.caster.top_right, shadow.caster.bottom_right);
    let left_constant_zero = caster.x + left_max <= -window.x_reach;
    let right_constant_one = caster.z - right_max >= window.x_reach;
    if (left_constant_zero && right_constant_one) {
        return gaussian_interval(shadow, clipped.x, clipped.y);
    }
    if (left_max == 0.0 && right_max == 0.0) {
        return window.full_share * gaussian_interval(shadow, clipped.x, clipped.y);
    }
    var left_min = 0.0;
    if (left_max > 0.0) {
        left_min = band_min_inset(caster, clipped, shadow.caster.top_left, shadow.caster.bottom_left);
    }
    var right_min = 0.0;
    if (right_max > 0.0) {
        right_min = band_min_inset(caster, clipped, shadow.caster.top_right, shadow.caster.bottom_right);
    }
    if (caster.x + left_min >= window.x_reach || caster.z - right_min <= -window.x_reach || caster.x + left_min >= caster.z - right_min) {
        return 0.0;
    }
    let left_fixed = left_constant_zero || left_max == 0.0;
    let right_fixed = right_constant_one || right_max == 0.0;
    let left_cdf = select(window.left_edge_cdf, 0.0, left_constant_zero);
    let right_cdf = select(window.right_edge_cdf, 1.0, right_constant_one);
    if (left_fixed && right_fixed) {
        return (right_cdf - left_cdf) * gaussian_interval(shadow, clipped.x, clipped.y);
    }
    let sides = CurvedBandSides(
        left_fixed,
        right_fixed,
        select(caster.x, -window.x_reach, left_constant_zero),
        select(caster.z, window.x_reach, right_constant_one),
        left_cdf,
        right_cdf,
    );
    return curved_band_density(shadow, sides, clipped);
}

fn shadow_density(shadow: ShadowAroundPixel) -> f32 {
    let caster = shadow.caster.edges;
    let rows = vec2<f32>(max(-shadow.reach, caster.y), min(shadow.reach, caster.w));
    if (rows.y <= rows.x) {
        return 0.0;
    }
    let left_edge_cdf = pixel_averaged_cdf(shadow, caster.x);
    let right_edge_cdf = pixel_averaged_cdf(shadow, caster.z);
    let full_share = right_edge_cdf - left_edge_cdf;
    if (full_share == 0.0) {
        return 0.0;
    }
    let window = ShadowBandWindow(
        rows,
        left_edge_cdf,
        right_edge_cdf,
        full_share,
        shadow.reach + shadow.half_width,
    );
    let both_top_corners_end = caster.y + min(shadow.caster.top_left.y, shadow.caster.top_right.y);
    let straight_top = caster.y + max(shadow.caster.top_left.y, shadow.caster.top_right.y);
    let straight_bottom = caster.w - max(shadow.caster.bottom_left.y, shadow.caster.bottom_right.y);
    let both_bottom_corners_start = caster.w - min(shadow.caster.bottom_left.y, shadow.caster.bottom_right.y);
    let middle_top = min(straight_top, straight_bottom);
    let middle_bottom = max(straight_top, straight_bottom);
    var density = 0.0;
    for (var band = 0u; band < SHADOW_BANDS; band++) {
        let band_low = select(
            select(
                select(caster.y, both_top_corners_end, band == 1u),
                middle_top,
                band == 2u,
            ),
            select(middle_bottom, both_bottom_corners_start, band == 4u),
            band >= 3u,
        );
        let band_high = select(
            select(
                select(both_top_corners_end, middle_top, band == 1u),
                middle_bottom,
                band == 2u,
            ),
            select(both_bottom_corners_start, caster.w, band == 4u),
            band >= 3u,
        );
        let straight_middle = band == 2u && straight_top <= straight_bottom;
        density += shadow_band_density(shadow, window, vec2<f32>(band_low, band_high), straight_middle);
    }
    return clamp(density, 0.0, 1.0);
}

fn step_at(distance: f32) -> f32 {
    return 0.5 + 0.5 * sign(distance);
}

fn pixel_averaged_step(distance: f32, half_width: f32) -> f32 {
    if (half_width > 0.0) {
        return saturate(0.5 + 0.5 * distance / half_width);
    }
    return step_at(distance);
}

fn sharp_caster_density(caster: RoundedCaster, half_width: f32) -> f32 {
    let y_share = step_at(caster.edges.w) - step_at(caster.edges.y);
    let span = x_span(caster, 0.0);
    let x_share = pixel_averaged_step(span.y, half_width) - pixel_averaged_step(span.x, half_width);
    return clamp(y_share * x_share, 0.0, 1.0);
}

fn blur_is_finer_than_f32_resolves(sigma: f32, half_width: f32) -> bool {
    return sigma < max(F32_MIN_POSITIVE, half_width * F32_EPSILON);
}

fn evaluate_shadow_density(caster: RoundedCaster, sigma: f32, reach: f32, half_width: f32) -> f32 {
    if (blur_is_finer_than_f32_resolves(sigma, half_width)) {
        return sharp_caster_density(caster, half_width);
    }
    let inverse_sigma = 1.0 / sigma;
    let half_width_in_sigmas = half_width * inverse_sigma;
    return shadow_density(ShadowAroundPixel(
        caster,
        reach,
        inverse_sigma,
        inverse_sigma * FRAC_1_SQRT_2,
        inverse_sigma / SQRT_TAU,
        half_width,
        half_width_in_sigmas * half_width_in_sigmas,
    ));
}
