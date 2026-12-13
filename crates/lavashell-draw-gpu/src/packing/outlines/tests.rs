// SPDX-License-Identifier: GPL-3.0-only
mod clip_stripping;
mod exact_containment;

use super::*;
use crate::packing::test_support::{PackedSpecialized, pack_specialized};
use lavashell_draw::{
    AffineTransform, CornerRadii, CornerRadius, GlyphFaceId, GlyphMask, GlyphMaskKey,
    GlyphMaskKind, GlyphMaskPixels, GlyphMasks, GlyphPositioning, GlyphRun, GradientExtend,
    GradientKind, GradientSpec, GradientStop, GradientStops, InterpolationSpace, LeafDraft, Paint,
    PathData, PixelExtent, PixelRect, PositionedGlyph, PositiveScalar, RoundedRect, RunGlyph,
    ScalarError, UnitInterval, VectorPoint, WorkingColor,
};
use lavashell_error_chain::erased_failure::ErasedFailure;
use lavashell_error_chain::next_step::{NamesNextStep, NextStep};
use std::sync::Arc;

fn fill_of(radii: CornerRadii, transform: AffineTransform) -> Result<OutlineFill, GpuDrawError> {
    let rect = PixelRect::from_edges(10.25, 20.5, 130.75, 96.125)?;
    let shape = RoundedRectShape::new(RoundedRect::new(rect, radii), transform)?;
    let outline = ConvexOutline::of(&shape);
    Ok(OutlineLayout::of(&shape, &outline)?.fill())
}

fn sharp() -> Result<CornerRadii, DrawError> {
    CornerRadii::uniform(0.0)
}

#[test]
fn a_sharp_rect_under_a_scale_and_a_translation_fills_its_bounds_as_a_sharp_rect()
-> Result<(), GpuDrawError> {
    let placed =
        AffineTransform::translation(7.5, -3.25)?.concat(AffineTransform::scale(1.5, -2.0)?)?;
    for transform in [AffineTransform::IDENTITY, placed] {
        assert_eq!(fill_of(sharp()?, transform)?, OutlineFill::Sharp);
    }
    Ok(())
}

#[test]
fn a_rect_with_one_rounded_corner_keeps_its_rounded_outline() -> Result<(), GpuDrawError> {
    let zero = CornerRadius::elliptical(0.0, 0.0)?;
    let radii = CornerRadii::new(zero, zero, CornerRadius::elliptical(4.0, 2.0)?, zero);
    assert_eq!(
        fill_of(radii, AffineTransform::IDENTITY)?,
        OutlineFill::Rounded
    );
    Ok(())
}

#[test]
fn a_rotated_sharp_rect_keeps_its_rounded_outline() -> Result<(), GpuDrawError> {
    assert_eq!(
        fill_of(sharp()?, AffineTransform::rotation(0.3)?)?,
        OutlineFill::Rounded
    );
    Ok(())
}

#[test]
fn a_single_band_short_of_the_bounds_keeps_the_rounded_outline() {
    assert_eq!(
        outline_fill([0.0, 0.0, 8.0, 8.0], &[[0.0, 0.5, 8.0, 8.0]]),
        OutlineFill::Rounded
    );
}

fn solid() -> Paint {
    Paint::solid(WorkingColor::from_srgb_u8(200, 120, 60, 255))
}

fn gradient() -> Result<Paint, DrawError> {
    let stops = GradientStops::new(
        GradientStop::new(
            UnitInterval::ZERO,
            WorkingColor::from_srgb_u8(240, 80, 40, 255),
        ),
        vec![GradientStop::new(
            UnitInterval::ONE,
            WorkingColor::from_srgb_u8(40, 120, 240, 255),
        )],
    )?;
    Ok(Paint::gradient(Arc::new(GradientSpec::new(
        GradientKind::Linear {
            start: VectorPoint::new(0.0, 0.0)?,
            end: VectorPoint::new(200.0, 200.0)?,
        },
        stops,
        GradientExtend::Clamp,
        InterpolationSpace::Oklab,
    )?)))
}

fn rounded_rect(edges: [f64; 4], radius: f64) -> Result<RoundedRect, DrawError> {
    let [left, top, right, bottom] = edges;
    Ok(RoundedRect::new(
        PixelRect::from_edges(left, top, right, bottom)?,
        CornerRadii::uniform(radius)?,
    ))
}

fn pack_scene(
    record: impl FnOnce(&mut LeafDraft) -> Result<(), DrawError>,
) -> Result<PackedSpecialized, GpuDrawError> {
    pack_specialized(256, record)
}

#[derive(Debug, thiserror::Error)]
enum OutlinePackTestFailure {
    #[error(transparent)]
    Draw(#[from] DrawError),
    #[error(transparent)]
    Scalar(#[from] ScalarError),
    #[error(transparent)]
    Gpu(#[from] GpuDrawError),
    #[error("glyph face ids ran out")]
    FaceIdsUsedUp,
    #[error("glyph run had no glyphs")]
    EmptyGlyphRun,
}

#[derive(Debug, thiserror::Error)]
#[error("unexpected glyph mask key {0}")]
struct UnexpectedGlyphMaskKey(u32);

impl NamesNextStep for UnexpectedGlyphMaskKey {
    fn next_step(&self) -> NextStep {
        NextStep::ReportTheFailure
    }
}

struct RectGlyphMasks {
    glyph: u32,
    width: u32,
    height: u32,
}

impl GlyphMasks for RectGlyphMasks {
    fn outline(&self, key: &GlyphMaskKey) -> Result<Option<PathData>, ErasedFailure> {
        if key.glyph != self.glyph {
            return Err(ErasedFailure::of(UnexpectedGlyphMaskKey(key.glyph)));
        }
        Ok(None)
    }

    fn rasterize(&self, key: &GlyphMaskKey) -> Result<Option<GlyphMask>, ErasedFailure> {
        if key.glyph != self.glyph {
            return Ok(None);
        }
        let extent = PixelExtent::new(self.width, self.height).map_err(ErasedFailure::of)?;
        let levels = vec![255; extent.pixel_count()];
        GlyphMask::new(0, 0, extent, GlyphMaskPixels::R8(levels))
            .map(Some)
            .map_err(ErasedFailure::of)
    }
}

fn glyph_run_of_size(
    origin_x: f64,
    origin_y: f64,
    width: u32,
    height: u32,
) -> Result<Arc<GlyphRun>, OutlinePackTestFailure> {
    let face = GlyphFaceId::next().ok_or(OutlinePackTestFailure::FaceIdsUsedUp)?;
    let size = PositiveScalar::new(f64::from(height))?;
    let glyph_id = 1;
    let glyph = PositionedGlyph {
        glyph: RunGlyph {
            face,
            glyph: glyph_id,
            size,
        },
        origin: VectorPoint::new(origin_x, origin_y)?,
        ink: PixelRect::from_origin_size(origin_x, origin_y, f64::from(width), f64::from(height))?,
    };
    GlyphRun::new(
        vec![glyph],
        GlyphPositioning::QuarterPixel,
        GlyphMaskKind::Grayscale,
        Arc::new(RectGlyphMasks {
            glyph: glyph_id,
            width,
            height,
        }),
    )?
    .map(Arc::new)
    .ok_or(OutlinePackTestFailure::EmptyGlyphRun)
}
