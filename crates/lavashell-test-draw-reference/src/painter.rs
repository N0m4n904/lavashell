// SPDX-License-Identifier: GPL-3.0-only
use crate::ExternalPixels;
use crate::ReferencePrecision;
use crate::ReferencePrograms;
use crate::blur::blur_region;
use crate::caches::FrameCaches;
use crate::coverage::{coverage_of_clip, coverage_of_primitive, coverage_of_region};
use lavashell_draw::{
    BlendMode, BlurPyramidPlan, Brush, ClipStack, DrawError, EnclosingGroup, ErasedProgramCall,
    GroupLayer, OutputHeadroom, Paint, PixelExtent, PixelRange, PixelRect, Placement, PrimitiveOp,
    PrimitivePaint, PrimitiveShape, RoundedRectShape, ShapeArena, UnitInterval, WorkingColor,
    WorkingImage, WorkingPixel,
};
use std::borrow::Cow;

mod glyphs;
mod image;
mod program;

#[derive(Clone, Copy, Debug)]
pub(crate) struct Painter<'p> {
    pub(crate) precision: ReferencePrecision,
    pub(crate) programs: &'p ReferencePrograms,
    pub(crate) external: &'p ExternalPixels,
    pub(crate) output_headroom: OutputHeadroom,
    pub(crate) caches: &'p FrameCaches,
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct GroupComposite<'plan> {
    pub(crate) group: EnclosingGroup,
    pub(crate) blur: Option<BlurPyramidPlan>,
    pub(crate) program: Option<&'plan ErasedProgramCall>,
    pub(crate) clip: Option<ClipStack>,
    pub(crate) placement: Placement,
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct OpenGroup<'image> {
    pub(crate) below: &'image WorkingImage,
    pub(crate) group: EnclosingGroup,
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct Backdrop<'shape> {
    pub(crate) region: &'shape RoundedRectShape,
    pub(crate) clip: Option<ClipStack>,
    pub(crate) placement: Placement,
    pub(crate) plan: BlurPyramidPlan,
    pub(crate) tint: Option<WorkingColor>,
    pub(crate) written: PixelRect,
}

pub(crate) struct PixelShading<Source, Blend> {
    pub(crate) source_at: Source,
    pub(crate) blend: Blend,
}

fn pixel_center(coordinate: u32) -> f64 {
    f64::from(coordinate) + 0.5
}

fn drawn_region(op: &PrimitiveOp, area: PixelRect, extent: PixelExtent) -> Option<PixelRange> {
    (op.visible_bounds())
        .and_then(|bounds| bounds.intersect(area))
        .and_then(|drawn| drawn.pixel_range(extent))
}

pub(crate) fn copy_area(image: &mut WorkingImage, source: &WorkingImage, area: PixelRect) {
    if let Some(region) = area.pixel_range(image.extent()) {
        for (x, y) in region.pixels() {
            *image.pixel_mut(x, y) = source.pixel(x, y);
        }
    }
}

impl Painter<'_> {
    pub(super) fn store(self, pixel: WorkingPixel) -> Result<WorkingPixel, DrawError> {
        (self.precision.half_float_rounding())
            .map_or(Ok(pixel), |rounding| rounding.quantize_pixel(pixel))
    }

    fn coverage(self, covered: UnitInterval) -> Result<UnitInterval, DrawError> {
        (self.precision.half_float_rounding())
            .map_or(Ok(covered), |rounding| rounding.quantize_coverage(covered))
    }

    pub(super) fn fragment(
        self,
        source: WorkingPixel,
        covered: UnitInterval,
    ) -> Result<(WorkingPixel, UnitInterval), DrawError> {
        Ok((self.store(source)?, self.coverage(covered)?))
    }

    pub(crate) fn fill(
        self,
        image: &mut WorkingImage,
        area: PixelRect,
        color: WorkingColor,
    ) -> Result<(), DrawError> {
        if let Some(region) = area.pixel_range(image.extent()) {
            image.fill(&region, self.store(color.to_premultiplied())?);
        }
        Ok(())
    }

    pub(crate) fn draw_op(
        self,
        image: &mut WorkingImage,
        open_groups: &[OpenGroup<'_>],
        op: &PrimitiveOp,
        shapes: &ShapeArena,
        area: PixelRect,
    ) -> Result<(), DrawError> {
        match op.paint() {
            PrimitivePaint::Image(brush) => self.draw_image(image, op, shapes, area, brush),
            PrimitivePaint::Program(call) => {
                self.run_program(image, open_groups, op, shapes, area, call)
            }
            PrimitivePaint::Brushed(Paint {
                brush: Brush::Solid(color),
                ..
            }) => {
                let source = color.to_premultiplied();
                self.draw_shape(image, op, shapes, area, |_x, _y| Ok(source))
            }
            PrimitivePaint::Brushed(Paint {
                brush: Brush::Gradient(spec),
                ..
            }) => {
                let paint_from_device = op.paint_from_device()?;
                self.draw_shape(image, op, shapes, area, |x, y| {
                    let (x, y) = paint_from_device.apply(x, y);
                    Ok(spec.evaluate_at(x, y))
                })
            }
        }
    }

    fn draw_shape(
        self,
        image: &mut WorkingImage,
        op: &PrimitiveOp,
        shapes: &ShapeArena,
        area: PixelRect,
        source_at: impl Fn(f64, f64) -> Result<WorkingPixel, DrawError>,
    ) -> Result<(), DrawError> {
        let shading = PixelShading {
            source_at: |x, y| source_at(pixel_center(x), pixel_center(y)),
            blend: |source, pixel, covered| {
                let (source, covered) = self.fragment(source, covered)?;
                Ok(op.blend_over(source, pixel, covered))
            },
        };
        self.draw_shaded(image, op, shapes, area, &shading)
    }

    fn draw_shaded<Source, Blend>(
        self,
        image: &mut WorkingImage,
        op: &PrimitiveOp,
        shapes: &ShapeArena,
        area: PixelRect,
        shading: &PixelShading<Source, Blend>,
    ) -> Result<(), DrawError>
    where
        Source: Fn(u32, u32) -> Result<WorkingPixel, DrawError>,
        Blend: Fn(WorkingPixel, WorkingPixel, UnitInterval) -> Result<WorkingPixel, DrawError>,
    {
        match op.shape() {
            PrimitiveShape::Glyphs(glyphs) => {
                self.draw_glyphs(image, op, glyphs, shapes, area, shading)
            }
            _ => self.draw_covered(image, op, shapes, area, |x, y, pixel, covered| {
                let source = (shading.source_at)(x, y)?;
                (shading.blend)(source, pixel, UnitInterval::clamped(covered)?)
            }),
        }
    }

    pub(super) fn draw_covered(
        self,
        image: &mut WorkingImage,
        op: &PrimitiveOp,
        shapes: &ShapeArena,
        area: PixelRect,
        write: impl Fn(u32, u32, WorkingPixel, f64) -> Result<WorkingPixel, DrawError>,
    ) -> Result<(), DrawError> {
        let Some(region) = drawn_region(op, area, image.extent()) else {
            return Ok(());
        };
        let coverage = coverage_of_primitive(op, shapes)?;
        for y in region.rows.clone() {
            let row = coverage.row(y);
            for x in region.columns.clone() {
                let covered = row.at(x);
                if covered > 0.0 {
                    let pixel = image.pixel_mut(x, y);
                    *pixel = self.store(write(x, y, *pixel, covered)?)?;
                }
            }
        }
        Ok(())
    }

    pub(crate) fn blur_backdrop(
        self,
        image: &mut WorkingImage,
        open_groups: &[OpenGroup<'_>],
        backdrop: &Backdrop<'_>,
        shapes: &ShapeArena,
    ) -> Result<(), DrawError> {
        let Some(range) = backdrop.written.pixel_range(image.extent()) else {
            return Ok(());
        };
        let beneath = self.beneath(image, open_groups, shapes)?;
        let blurred = blur_region(&beneath, backdrop.plan, &range)?;
        let coverage =
            coverage_of_region(backdrop.region, backdrop.clip, backdrop.placement, shapes)?;
        let tint = backdrop.tint.map(WorkingColor::to_premultiplied);
        for y in range.rows.clone() {
            let row = coverage.row(y);
            for x in range.columns.clone() {
                let covered = row.at(x);
                if covered > 0.0 {
                    let backdrop = blurred.pixel(x, y);
                    let tinted = tint.map_or(backdrop, |tint| {
                        BlendMode::SrcOver.apply_full(tint, backdrop)
                    });
                    let (tinted, covered) =
                        self.fragment(tinted, UnitInterval::clamped(covered)?)?;
                    let pixel = image.pixel_mut(x, y);
                    *pixel = self.store(BlendMode::Src.apply(tinted, *pixel, covered.get()))?;
                }
            }
        }
        Ok(())
    }

    pub(crate) fn beneath<'image>(
        self,
        image: &'image WorkingImage,
        open_groups: &[OpenGroup<'image>],
        shapes: &ShapeArena,
    ) -> Result<Cow<'image, WorkingImage>, DrawError> {
        let whole = PixelRect::from_extent(image.extent());
        (open_groups.iter().rev())
            .take_while(|open| open.group.layer() == GroupLayer::StartsFromBelow)
            .try_fold(Cow::Borrowed(image), |content, open| {
                let mut closed = open.below.clone();
                let composite = GroupComposite {
                    group: open.group,
                    blur: None,
                    program: None,
                    clip: None,
                    placement: Placement::ROOT,
                };
                self.composite(&mut closed, &content, composite, shapes, whole)?;
                Ok(Cow::Owned(closed))
            })
    }

    pub(crate) fn composite(
        self,
        destination: &mut WorkingImage,
        source: &WorkingImage,
        composite: GroupComposite<'_>,
        shapes: &ShapeArena,
        area: PixelRect,
    ) -> Result<(), DrawError> {
        let Some(range) = area.pixel_range(destination.extent()) else {
            return Ok(());
        };
        let filtered = (composite.program)
            .map(|call| self.filter_layer(source, call, &range))
            .transpose()?;
        let source = filtered.as_ref().unwrap_or(source);
        let blurred = (composite.blur)
            .map(|plan| blur_region(source, plan, &range))
            .transpose()?;
        let clipped = composite.clip.is_some() || composite.placement.clip().is_some();
        let clip = clipped
            .then(|| coverage_of_clip(composite.clip, composite.placement, shapes))
            .transpose()?;
        for y in range.rows.clone() {
            let clip_row = clip.as_ref().map(|clip| clip.row(y));
            for x in range.columns.clone() {
                let layer = self.store(
                    blurred
                        .as_ref()
                        .map_or_else(|| source.pixel(x, y), |blurred| blurred.pixel(x, y)),
                )?;
                let pixel = destination.pixel_mut(x, y);
                let group = composite.group;
                let drawn =
                    (group.layer()).composite(group.blend(), group.opacity(), layer, *pixel);
                let clipped = clip_row.as_ref().map_or(Ok(drawn), |row| {
                    let covered = self.coverage(UnitInterval::clamped(row.at(x))?)?;
                    Ok::<_, DrawError>(pixel.lerp(drawn, covered.get()))
                })?;
                *pixel = self.store(clipped)?;
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests;
