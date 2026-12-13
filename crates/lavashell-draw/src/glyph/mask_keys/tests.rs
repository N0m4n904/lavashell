// SPDX-License-Identifier: GPL-3.0-only
use super::{MaskPrecision, PathMaskMode, PathMaskSpec, ShadowMaskPlan};
use crate::blend::BlendMode;
use crate::color::WorkingColor;
use crate::geometry::{AffineTransform, CornerRadii, PixelRect, RoundedRect};
use crate::path::{FillRule, FlatSegment};
use crate::scalar::PositiveScalar;
use crate::shadow::{RoundedShadow, ShadowInterior, ShadowParameters};
use crate::shape::{CanonicalGeometry, CanonicalPath, PathShape};
use crate::{DrawError, GlyphMaskPixels};
use std::hash::{DefaultHasher, Hash, Hasher};
use std::sync::{Arc, OnceLock};

#[derive(Debug, thiserror::Error)]
enum MaskKeyTestFailure {
    #[error(transparent)]
    Draw(#[from] DrawError),
    #[error("the test expected {0}")]
    Missing(&'static str),
    #[error("unexpected mask pixel format for precision {0:?}")]
    UnexpectedPixels(MaskPrecision),
}

fn hash_of<T: Hash>(value: &T) -> u64 {
    let mut hasher = DefaultHasher::new();
    value.hash(&mut hasher);
    hasher.finish()
}

fn triangle_at(offset_x: f64, offset_y: f64) -> Result<PathShape, DrawError> {
    let segments: Arc<[FlatSegment]> = Arc::from([
        FlatSegment::new([offset_x, offset_y], [offset_x + 12.0, offset_y + 4.0])?,
        FlatSegment::new(
            [offset_x + 12.0, offset_y + 4.0],
            [offset_x + 4.0, offset_y + 14.0],
        )?,
        FlatSegment::new([offset_x + 4.0, offset_y + 14.0], [offset_x, offset_y])?,
    ]);
    PathShape::of_segments(segments, FillRule::NonZero)?.ok_or(DrawError::GeometryOverflow)
}

#[test]
fn path_mask_keys_match_across_integer_offsets_and_signed_zero() -> Result<(), DrawError> {
    let positive_zero = triangle_at(0.0, 0.0)?;
    let negative_zero = triangle_at(-0.0, -0.0)?;
    let shifted_integer = triangle_at(24.0, -18.0)?;
    let shifted_fraction = triangle_at(24.25, -18.0)?;
    for precision in MaskPrecision::ALL {
        let positive_spec =
            PathMaskSpec::of(&positive_zero, 256, precision).ok_or(DrawError::GeometryOverflow)?;
        let negative_spec =
            PathMaskSpec::of(&negative_zero, 256, precision).ok_or(DrawError::GeometryOverflow)?;
        let integer_spec = PathMaskSpec::of(&shifted_integer, 256, precision)
            .ok_or(DrawError::GeometryOverflow)?;
        let fraction_spec = PathMaskSpec::of(&shifted_fraction, 256, precision)
            .ok_or(DrawError::GeometryOverflow)?;
        assert_eq!(positive_spec.key(), negative_spec.key());
        assert_eq!(hash_of(&positive_spec.key()), hash_of(&negative_spec.key()));
        assert_eq!(positive_spec.key(), integer_spec.key());
        assert_eq!(hash_of(&positive_spec.key()), hash_of(&integer_spec.key()));
        assert_ne!(positive_spec.key(), fraction_spec.key());
    }
    let unorm8 = PathMaskSpec::of(&positive_zero, 256, MaskPrecision::Unorm8)
        .ok_or(DrawError::GeometryOverflow)?;
    let float16 = PathMaskSpec::of(&positive_zero, 256, MaskPrecision::Float16)
        .ok_or(DrawError::GeometryOverflow)?;
    assert_ne!(unorm8.key(), float16.key());
    Ok(())
}

#[test]
fn canonical_rotated_path_masks_share_one_padded_zero_bordered_key_across_angles()
-> Result<(), MaskKeyTestFailure> {
    let base = triangle_at(2.0, 3.0)?;
    let segments = Arc::clone(base.shared_segments());
    let geometry = CanonicalGeometry::from_segments(Arc::clone(&segments))?
        .ok_or(MaskKeyTestFailure::Missing("canonical geometry"))?;
    for precision in MaskPrecision::ALL {
        let specs: Vec<_> = [0.37, 1.2, 2.5]
            .into_iter()
            .map(|angle| {
                let to_device = AffineTransform::translation(20.0 + angle, 15.0)?
                    .concat(AffineTransform::rotation(angle)?)?;
                let transformed_bounds = geometry
                    .transformed_bounds(to_device)?
                    .ok_or(MaskKeyTestFailure::Missing("transformed bounds"))?;
                let shape = PathShape::from_validated_canonical(
                    CanonicalPath::new(Arc::clone(&geometry), to_device),
                    Arc::new(OnceLock::new()),
                    transformed_bounds,
                    FillRule::NonZero,
                );
                PathMaskSpec::of(&shape, 256, precision)
                    .ok_or(MaskKeyTestFailure::Missing("canonical path mask spec"))
            })
            .collect::<Result<_, _>>()?;
        for spec in &specs {
            assert!(matches!(spec.mode(), PathMaskMode::Affine { .. }));
            assert_eq!(spec.key(), specs[0].key());
            assert_eq!(hash_of(&spec.key()), hash_of(&specs[0].key()));
        }
        let mask = specs[0]
            .rasterize()?
            .ok_or(MaskKeyTestFailure::Missing("rasterized mask"))?;
        let width = usize::try_from(mask.extent().width())
            .ok()
            .ok_or(MaskKeyTestFailure::Missing("width index"))?;
        let height = usize::try_from(mask.extent().height())
            .ok()
            .ok_or(MaskKeyTestFailure::Missing("height index"))?;
        match (precision, mask.pixels()) {
            (MaskPrecision::Unorm8, GlyphMaskPixels::R8(texels)) => {
                for x in 0..width {
                    assert_eq!(texels[x], 0_u8);
                    assert_eq!(texels[(height - 1) * width + x], 0_u8);
                }
                for y in 0..height {
                    assert_eq!(texels[y * width], 0_u8);
                    assert_eq!(texels[y * width + (width - 1)], 0_u8);
                }
            }
            (MaskPrecision::Float16, GlyphMaskPixels::R16F(texels)) => {
                for x in 0..width {
                    assert_eq!(texels[x], 0_u16);
                    assert_eq!(texels[(height - 1) * width + x], 0_u16);
                }
                for y in 0..height {
                    assert_eq!(texels[y * width], 0_u16);
                    assert_eq!(texels[y * width + (width - 1)], 0_u16);
                }
            }
            _ => return Err(MaskKeyTestFailure::UnexpectedPixels(precision)),
        }
    }
    Ok(())
}

#[test]
fn out_of_range_path_and_shadow_bounds_return_none_without_error() -> Result<(), DrawError> {
    let far_path = triangle_at(20_000.0, 20_000.0)?;
    assert!(PathMaskSpec::of(&far_path, 256, MaskPrecision::Float16).is_none());
    assert!(PathMaskSpec::of(&far_path, 256, MaskPrecision::Unorm8).is_none());
    let far_shadow = RoundedShadow {
        caster: RoundedRect::new(
            PixelRect::from_edges(20_000.0, 20_000.0, 20_040.0, 20_040.0)?,
            CornerRadii::uniform(6.0)?,
        ),
        sigma: PositiveScalar::new(6.0)?,
        color: WorkingColor::from_srgb_u8(0, 0, 0, 128),
        interior: ShadowInterior::Drawn,
    };
    let (params, _caster) =
        ShadowParameters::lowered(&far_shadow, AffineTransform::IDENTITY, BlendMode::SrcOver)?;
    assert!(ShadowMaskPlan::of(&params, 512, MaskPrecision::Float16).is_none());
    assert!(ShadowMaskPlan::of(&params, 512, MaskPrecision::Unorm8).is_none());
    Ok(())
}

#[test]
fn centered_shadow_grid_shares_key_across_subpixel_shifts_for_both_formats()
-> Result<(), MaskKeyTestFailure> {
    let shifted_a = RoundedShadow {
        caster: RoundedRect::new(
            PixelRect::from_edges(20.0, 20.0, 68.0, 56.0)?,
            CornerRadii::uniform(8.0)?,
        ),
        sigma: PositiveScalar::new(48.0)?,
        color: WorkingColor::from_srgb_u8(255, 255, 255, 200),
        interior: ShadowInterior::Drawn,
    };
    let shifted_b = RoundedShadow {
        caster: RoundedRect::new(
            PixelRect::from_edges(20.37, 20.61, 68.37, 56.61)?,
            CornerRadii::uniform(8.0)?,
        ),
        ..shifted_a
    };
    let params_a =
        ShadowParameters::lowered(&shifted_a, AffineTransform::IDENTITY, BlendMode::SrcOver)?.0;
    let params_b =
        ShadowParameters::lowered(&shifted_b, AffineTransform::IDENTITY, BlendMode::SrcOver)?.0;
    for precision in MaskPrecision::ALL {
        let plan_a = ShadowMaskPlan::of(&params_a, 1024, precision)
            .ok_or(MaskKeyTestFailure::Missing("centered plan a"))?;
        let plan_b = ShadowMaskPlan::of(&params_b, 1024, precision)
            .ok_or(MaskKeyTestFailure::Missing("centered plan b"))?;
        assert!(plan_a.step()[0] > 1 && plan_a.step()[1] > 1);
        assert_eq!(plan_a.key(), plan_b.key());
    }
    Ok(())
}

#[test]
fn translated_scaled_paths_share_mask_keys_across_integer_and_subpixel_scroll_offsets()
-> Result<(), DrawError> {
    use super::AtlasMaskKey;
    use crate::geometry::VectorPoint;
    use crate::paint::Paint;
    use crate::path::{PathCommand, PathContour, PathData};
    use crate::primitive::{LoweringScope, PathCache, PrimitiveOp, PrimitiveShape};
    use crate::scene::PrimitiveCommand;
    use crate::shape::ShapeArena;

    let p = |x: f64, y: f64| VectorPoint::new(x, y);
    let icon = Arc::new(PathData::from_contours(vec![PathContour::new(vec![
        PathCommand::MoveTo(p(3.0, 6.0)?),
        PathCommand::LineTo(p(21.0, 12.0)?),
        PathCommand::LineTo(p(6.0, 21.0)?),
        PathCommand::Close,
    ])]));
    let command = PrimitiveCommand::FillPath {
        path: Arc::clone(&icon),
        rule: FillRule::NonZero,
        paint: Paint::solid(WorkingColor::from_srgb_u8(240, 240, 240, 255)),
    };
    let mut shapes = ShapeArena::default();
    let mut cache = PathCache::default();
    let scale = 2.0 * (16.0 / 24.0);

    let mut lower_at = |dx: f64, dy: f64| -> Result<(AtlasMaskKey, [i32; 2], bool), DrawError> {
        let transform =
            AffineTransform::translation(dx, dy)?.concat(AffineTransform::scale(scale, scale)?)?;
        let scope = LoweringScope {
            transform,
            ..LoweringScope::ROOT
        };
        let op = PrimitiveOp::lower(&command, scope, &mut shapes, &mut cache)?
            .ok_or(DrawError::GeometryOverflow)?;
        let PrimitiveShape::Path(path) = op.shape() else {
            return Err(DrawError::GeometryOverflow);
        };
        let spec = PathMaskSpec::of(path, 256, MaskPrecision::Float16)
            .ok_or(DrawError::GeometryOverflow)?;
        Ok((
            spec.key(),
            spec.origin(),
            matches!(spec.mode(), PathMaskMode::Direct),
        ))
    };

    let (first_key, first_origin, first_direct) = lower_at(100.0, 200.0)?;
    let (second_key, second_origin, second_direct) = lower_at(100.0, 540.0)?;
    assert!(first_direct);
    assert!(second_direct);
    assert_eq!(first_key, second_key);
    assert_eq!(hash_of(&first_key), hash_of(&second_key));
    assert_ne!(first_origin, second_origin);

    let (subpixel_one_key, subpixel_one_origin, subpixel_one_direct) = lower_at(100.13, 200.27)?;
    let (subpixel_two_key, subpixel_two_origin, subpixel_two_direct) = lower_at(100.67, 204.91)?;
    assert!(!subpixel_one_direct);
    assert!(!subpixel_two_direct);
    assert_eq!(subpixel_one_key, subpixel_two_key);
    assert_eq!(hash_of(&subpixel_one_key), hash_of(&subpixel_two_key));
    assert_eq!(subpixel_one_origin, subpixel_two_origin);

    for [sx, sy] in [[-1.0, 1.0], [1.0, -1.0], [-1.0, -1.0]] {
        let mut lower_reflected =
            |dx: f64, dy: f64| -> Result<(AtlasMaskKey, [i32; 2], bool), DrawError> {
                let transform = AffineTransform::translation(dx, dy)?
                    .concat(AffineTransform::scale(sx, sy)?)?;
                let scope = LoweringScope {
                    transform,
                    ..LoweringScope::ROOT
                };
                let op = PrimitiveOp::lower(&command, scope, &mut shapes, &mut cache)?
                    .ok_or(DrawError::GeometryOverflow)?;
                let PrimitiveShape::Path(path) = op.shape() else {
                    return Err(DrawError::GeometryOverflow);
                };
                let spec = PathMaskSpec::of(path, 256, MaskPrecision::Float16)
                    .ok_or(DrawError::GeometryOverflow)?;
                Ok((
                    spec.key(),
                    spec.origin(),
                    matches!(spec.mode(), PathMaskMode::Direct),
                ))
            };
        let (zero_key, zero_origin, zero_direct) = lower_reflected(0.0, 0.0)?;
        let (shifted_key, shifted_origin, shifted_direct) = lower_reflected(80.0, 40.0)?;
        assert!(zero_direct);
        assert!(shifted_direct);
        assert_eq!(zero_key, shifted_key);
        assert_eq!(hash_of(&zero_key), hash_of(&shifted_key));
        assert_ne!(zero_origin, shifted_origin);
    }
    Ok(())
}
