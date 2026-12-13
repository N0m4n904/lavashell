// SPDX-License-Identifier: GPL-3.0-only
use super::{density_over_pixel, pixel_half_width, shadow_row};
use lavashell_draw::{
    AffineTransform, CornerRadii, CornerRadius, DrawError, LoweringScope, MaskPrecision, PathCache,
    PixelRect, PositiveScalar, PrimitiveCommand, PrimitiveOp, PrimitiveShape, RoundedRect,
    RoundedShadow, SHADOW_REACH_SIGMAS, ShadowInterior, ShadowMaskPlan, ShadowParameters,
    ShapeArena, WorkingColor, whole_number_at_or_below, widen_u32_to_usize,
};
use std::f64::consts::SQRT_2;

#[derive(Debug, thiserror::Error)]
enum ShadowCoverageTestFailure {
    #[error(transparent)]
    Draw(#[from] DrawError),
    #[error("the test expected {0}")]
    Missing(&'static str),
}

fn lower_shadow(
    shadow: &RoundedShadow,
    transform: AffineTransform,
) -> Result<ShadowParameters, ShadowCoverageTestFailure> {
    let mut shapes = ShapeArena::default();
    let scope = LoweringScope {
        transform,
        ..LoweringScope::ROOT
    };
    let op = PrimitiveOp::lower(
        &PrimitiveCommand::RoundedShadow(*shadow),
        scope,
        &mut shapes,
        &mut PathCache::default(),
    )?
    .ok_or(ShadowCoverageTestFailure::Missing("lowered shadow"))?;
    match op.shape() {
        PrimitiveShape::Shadow { params, .. } => Ok(*params),
        _ => Err(ShadowCoverageTestFailure::Missing("shadow shape")),
    }
}

fn shadow_of(
    edges: [f64; 4],
    radius: f64,
    sigma: f64,
) -> Result<ShadowParameters, ShadowCoverageTestFailure> {
    let [min_x, min_y, max_x, max_y] = edges;
    let shadow = RoundedShadow {
        caster: RoundedRect::new(
            PixelRect::from_edges(min_x, min_y, max_x, max_y)?,
            CornerRadii::uniform(radius)?,
        ),
        sigma: PositiveScalar::new(sigma)?,
        color: WorkingColor::from_srgb_u8(0, 0, 0, 255),
        interior: ShadowInterior::Drawn,
    };
    lower_shadow(&shadow, AffineTransform::IDENTITY)
}

fn density_at(parameters: &ShadowParameters, x: f64, y: f64) -> f64 {
    let (local_x, local_y) = parameters.local_from_device().apply(x, y);
    shadow_row(parameters, local_y, 0.0).map_or(0.0, |row| row.density(local_x))
}

fn pixel_averaged_density(parameters: &ShadowParameters, x: f64, y: f64) -> f64 {
    let (local_x, local_y) = parameters.local_from_device().apply(x, y);
    shadow_row(parameters, local_y, pixel_half_width(parameters))
        .map_or(0.0, |row| row.density(local_x))
}

#[test]
fn rounded_shadow_at_radius_100_sigmas_is_one_inside_half_on_the_edge_and_zero_outside()
-> Result<(), ShadowCoverageTestFailure> {
    let shadow = shadow_of([20.0, 20.0, 140.0, 140.0], 50.0, 0.5)?;
    let center = density_at(&shadow, 80.0, 80.0);
    assert!((center - 1.0).abs() < 1e-5, "center {center}");
    let edge = density_at(&shadow, 20.0, 80.0);
    assert!((edge - 0.5).abs() < 1e-3, "edge {edge}");
    let on_arc = 70.0 - 50.0 * std::f64::consts::FRAC_1_SQRT_2;
    let arc = density_at(&shadow, on_arc, on_arc);
    assert!((arc - 0.5).abs() < 0.02, "arc {arc}");
    let outside = density_at(&shadow, 20.0, 20.0);
    assert!(outside < 1e-6, "outside {outside}");
    Ok(())
}

#[test]
fn rounded_shadow_on_a_corner_row_keeps_one_minus_both_edge_tails_within_1e_9()
-> Result<(), ShadowCoverageTestFailure> {
    let sigma = 4.0;
    let shadow = shadow_of([0.0, 0.0, 200.0, 20.0], 10.0, sigma)?;
    let tail = 0.5 * libm::erfc(10.0 / (SQRT_2 * sigma));
    let density = density_at(&shadow, 100.0, 10.0);
    assert!(
        (density - (1.0 - 2.0 * tail)).abs() < 1e-9,
        "density {density}, tail {tail}"
    );
    Ok(())
}

#[test]
fn rounded_shadow_with_sigma_of_a_thousandth_pixel_covers_a_half_covered_pixel_by_half_within_1e_5()
-> Result<(), ShadowCoverageTestFailure> {
    let shadow = shadow_of([10.5, 10.0, 90.0, 90.0], 8.0, 1e-3)?;
    let density = density_over_pixel(&shadow, PixelRect::pixel(10, 50));
    assert!((density - 0.5).abs() < 1e-5, "density {density}");
    Ok(())
}

#[test]
fn rounded_shadow_with_a_reach_below_the_ulp_of_its_row_keeps_its_caster_within_1e_5()
-> Result<(), ShadowCoverageTestFailure> {
    let shadow = shadow_of([10.5, 1000.0, 90.0, 1080.0], 8.0, 1e-15)?;
    let inside = density_over_pixel(&shadow, PixelRect::pixel(50, 1040));
    assert!((inside - 1.0).abs() < 1e-5, "inside {inside}");
    let half_covered = density_over_pixel(&shadow, PixelRect::pixel(10, 1040));
    assert!(
        (half_covered - 0.5).abs() < 1e-5,
        "half covered {half_covered}"
    );
    Ok(())
}

#[test]
fn rounded_shadow_with_a_sigma_too_fine_for_f64_covers_pixels_like_its_sharp_caster()
-> Result<(), ShadowCoverageTestFailure> {
    for sigma in [1e-40, f64::MIN_POSITIVE / 2.0, 5e-324] {
        let shadow = shadow_of([10.5, 10.0, 90.0, 90.0], 8.0, sigma)?;
        let over_pixels = [(50, 50), (10, 50), (5, 50), (50, 9)]
            .map(|(x, y)| density_over_pixel(&shadow, PixelRect::pixel(x, y)));
        assert_eq!(over_pixels, [1.0, 0.5, 0.0, 0.0], "sigma {sigma}");
        let both_tails_cut_at_reach = libm::erfc(SHADOW_REACH_SIGMAS / SQRT_2);
        for (x, y) in [(10.5, 50.0), (50.0, 10.0)] {
            let on_edge = density_at(&shadow, x, y);
            assert!(
                (on_edge - 0.5).abs() <= both_tails_cut_at_reach,
                "sigma {sigma}, on edge at ({x}, {y}): {on_edge}"
            );
        }
    }
    Ok(())
}

fn assert_shadow_grid_bilinear_accuracy(
    params: &ShadowParameters,
    plan: &ShadowMaskPlan,
    precision: MaskPrecision,
    sigma: f64,
    quantum: f64,
) -> Result<(), ShadowCoverageTestFailure> {
    let [origin_x, origin_y] = plan.origin();
    let [step_x, step_y] = plan.step().map(f64::from);
    let width = usize::try_from(plan.extent().width())
        .ok()
        .ok_or(ShadowCoverageTestFailure::Missing("grid width"))?;
    let height = usize::try_from(plan.extent().height())
        .ok()
        .ok_or(ShadowCoverageTestFailure::Missing("grid height"))?;
    let mut grid = vec![0.0_f64; width * height];
    for row in 0..height {
        let row_index = u32::try_from(row)
            .ok()
            .ok_or(ShadowCoverageTestFailure::Missing("row"))?;
        let y = origin_y + f64::from(row_index) * step_y;
        for col in 0..width {
            let col_index = u32::try_from(col)
                .ok()
                .ok_or(ShadowCoverageTestFailure::Missing("col"))?;
            let x = origin_x + f64::from(col_index) * step_x;
            grid[row * width + col] = pixel_averaged_density(params, x, y);
        }
    }
    let max_x = plan.extent().width() - 1;
    let max_y = plan.extent().height() - 1;
    let sample = |x: f64, y: f64| -> Result<f64, ShadowCoverageTestFailure> {
        let gx = ((x - origin_x) / step_x).clamp(0.0, f64::from(max_x));
        let gy = ((y - origin_y) / step_y).clamp(0.0, f64::from(max_y));
        let x0 = whole_number_at_or_below(gx, max_x)
            .ok_or(ShadowCoverageTestFailure::Missing("grid x index"))?;
        let y0 = whole_number_at_or_below(gy, max_y)
            .ok_or(ShadowCoverageTestFailure::Missing("grid y index"))?;
        let x1 = (x0 + 1).min(max_x);
        let y1 = (y0 + 1).min(max_y);
        let fx = gx - f64::from(x0);
        let fy = gy - f64::from(y0);
        let at = |c: u32, r: u32| grid[widen_u32_to_usize(r) * width + widen_u32_to_usize(c)];
        let top = at(x0, y0) * (1.0 - fx) + at(x1, y0) * fx;
        let bottom = at(x0, y1) * (1.0 - fx) + at(x1, y1) * fx;
        Ok(top * (1.0 - fy) + bottom * fy)
    };
    let bounds = params.bounds().covered_pixels();
    let mut y = bounds.min_y() + 0.5;
    while y < bounds.max_y() {
        let mut x = bounds.min_x() + 0.5;
        while x < bounds.max_x() {
            let interpolated = sample(x, y)?;
            let exact = pixel_averaged_density(params, x, y);
            assert!(
                (interpolated - exact).abs() <= 0.5 * quantum + 1e-6,
                "bilinear error at ({x}, {y}) precision={precision:?} sigma={sigma} step={:?}: interpolated={interpolated} exact={exact}",
                plan.step()
            );
            x += 1.0;
        }
        y += 1.0;
    }
    Ok(())
}

#[test]
fn shadow_mask_grid_step_bounds_bilinear_interpolation_error_against_direct_density()
-> Result<(), ShadowCoverageTestFailure> {
    assert_eq!(
        MaskPrecision::for_srgb_shadow(WorkingColor::from_srgb_u8(0, 0, 0, 200)),
        MaskPrecision::Unorm8
    );
    assert_eq!(
        MaskPrecision::for_srgb_shadow(WorkingColor::from_srgb_u8(255, 255, 255, 200)),
        MaskPrecision::Float16
    );
    let unorm_quantum = 1.0 / f64::from(u8::MAX);
    let f16_quantum = f64::from(half::f16::EPSILON) * 0.5;
    let cases = [
        (
            PixelRect::from_edges(10.25, 14.5, 58.25, 50.5)?,
            CornerRadii::uniform(12.0)?,
            24.0,
            AffineTransform::IDENTITY,
            [3, 3],
            [1, 1],
        ),
        (
            PixelRect::from_edges(40.0, 40.0, 88.0, 64.0)?,
            CornerRadii::new(
                CornerRadius::elliptical(12.0, 8.0)?,
                CornerRadius::elliptical(6.0, 14.0)?,
                CornerRadius::elliptical(16.0, 4.0)?,
                CornerRadius::elliptical(2.0, 10.0)?,
            ),
            48.0,
            AffineTransform::IDENTITY,
            [6, 6],
            [2, 2],
        ),
        (
            PixelRect::from_edges(20.0, 20.0, 44.0, 44.0)?,
            CornerRadii::uniform(6.0)?,
            12.0,
            AffineTransform::scale(2.0, 2.0)?,
            [3, 3],
            [1, 1],
        ),
        (
            PixelRect::from_edges(10.0, 10.0, 50.0, 40.0)?,
            CornerRadii::uniform(8.0)?,
            2.0,
            AffineTransform::IDENTITY,
            [1, 1],
            [1, 1],
        ),
    ];
    for (rect, radii, sigma, transform, expected_unorm_step, expected_f16_step) in cases {
        let shadow = RoundedShadow {
            caster: RoundedRect::new(rect, radii),
            sigma: PositiveScalar::new(sigma)?,
            color: WorkingColor::from_srgb_u8(0, 0, 0, 200),
            interior: ShadowInterior::Drawn,
        };
        let params = lower_shadow(&shadow, transform)?;
        let unorm_plan = ShadowMaskPlan::of(&params, 1024, MaskPrecision::Unorm8)
            .ok_or(ShadowCoverageTestFailure::Missing("unorm shadow plan"))?;
        let float_plan = ShadowMaskPlan::of(&params, 1024, MaskPrecision::Float16)
            .ok_or(ShadowCoverageTestFailure::Missing("float shadow plan"))?;
        assert_ne!(unorm_plan.key(), float_plan.key());
        assert_eq!(unorm_plan.step(), expected_unorm_step);
        assert_eq!(float_plan.step(), expected_f16_step);
        assert_shadow_grid_bilinear_accuracy(
            &params,
            &unorm_plan,
            MaskPrecision::Unorm8,
            sigma,
            unorm_quantum,
        )?;
        assert_shadow_grid_bilinear_accuracy(
            &params,
            &float_plan,
            MaskPrecision::Float16,
            sigma,
            f16_quantum,
        )?;
    }
    Ok(())
}
