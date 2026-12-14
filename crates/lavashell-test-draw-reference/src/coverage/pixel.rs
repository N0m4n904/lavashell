// SPDX-License-Identifier: GPL-3.0-only
use super::edge::AnalyticEdge;
use super::field::{FieldRegion, FieldResolution};
use super::shadow::{DeviceRowDensity, device_row};
use super::sweep::{RowEdge, RowSweep};
use lavashell_draw::{
    ClipOutline, ClipSide, ClipStack, ConvexOutline, FieldShape, FillRule, PathShape, PixelRect,
    Placement, RoundedRectShape, ShadowParameters, ShapeArena, whole_number_at_or_below,
};
use std::ops::Range;

const SWEEP_WITH_EVERY_FIELD_CLEAR: usize = 0;

#[derive(Clone, Debug)]
enum RegionOutline {
    Convex(ConvexOutline),
    Rings {
        outlines: Vec<ConvexOutline>,
        bounds: PixelRect,
    },
    Path(PathShape),
}

#[derive(Clone, Debug)]
pub(crate) struct CoverageRegion {
    outline: RegionOutline,
    side: ClipSide,
    to_local: [f64; 2],
}

impl CoverageRegion {
    #[must_use]
    pub(crate) fn convex(shape: &RoundedRectShape, side: ClipSide) -> Self {
        Self::of_outline(RegionOutline::Convex(ConvexOutline::of(shape)), side)
    }

    #[must_use]
    pub(crate) fn path(path: &PathShape, side: ClipSide) -> Self {
        Self::of_outline(RegionOutline::Path(path.clone()), side)
    }

    pub(super) fn rings(rings: &[&RoundedRectShape], side: ClipSide) -> Option<Self> {
        let outlines: Vec<_> = rings.iter().map(|ring| ConvexOutline::of(ring)).collect();
        let bounds = (outlines.iter())
            .map(ConvexOutline::bounds)
            .reduce(PixelRect::union)?;
        Some(Self::of_outline(
            RegionOutline::Rings { outlines, bounds },
            side,
        ))
    }

    const fn of_outline(outline: RegionOutline, side: ClipSide) -> Self {
        Self {
            outline,
            side,
            to_local: [0.0, 0.0],
        }
    }

    pub(crate) fn moved_to_local(self, to_local: [f64; 2]) -> Self {
        Self { to_local, ..self }
    }

    fn bounds(&self) -> PixelRect {
        let bounds = match &self.outline {
            RegionOutline::Convex(outline) => outline.bounds(),
            RegionOutline::Rings { bounds, .. } => *bounds,
            RegionOutline::Path(path) => path.bounds(),
        };
        bounds.translated(self.to_local)
    }

    fn inside_bounds(&self) -> Option<PixelRect> {
        (self.side == ClipSide::Inside).then(|| self.bounds())
    }

    pub(super) const fn is_convex(&self) -> bool {
        matches!(
            self.outline,
            RegionOutline::Convex(_) | RegionOutline::Rings { .. }
        )
    }

    pub(super) fn holds_at(&self, winding: i32) -> bool {
        let rule = match &self.outline {
            RegionOutline::Convex(_) | RegionOutline::Rings { .. } => FillRule::EvenOdd,
            RegionOutline::Path(path) => path.rule(),
        };
        rule.is_inside(winding) == (self.side == ClipSide::Inside)
    }

    pub(super) fn push_edges(
        &self,
        region: usize,
        (top, bottom): (f64, f64),
        edges: &mut Vec<RowEdge>,
    ) {
        let [x, y] = self.to_local;
        let mut push = |low: f64, high: f64, edge: AnalyticEdge, winding: i32| {
            let (low, high) = (low + y, high + y);
            if low < bottom && high > top {
                edges.push(RowEdge {
                    edge: edge.translated([x, y]),
                    low,
                    high,
                    region,
                    winding,
                });
            }
        };
        let convex = match &self.outline {
            RegionOutline::Convex(outline) => std::slice::from_ref(outline),
            RegionOutline::Rings { outlines, .. } => outlines.as_slice(),
            RegionOutline::Path(path) => {
                for &segment in path.segments() {
                    let (low, high) = segment.y_range();
                    if low < high {
                        push(
                            low,
                            high,
                            AnalyticEdge::of_segment(segment),
                            segment.winding(),
                        );
                    }
                }
                return;
            }
        };
        for piece in convex.iter().flat_map(ConvexOutline::pieces) {
            let (low, high) = piece.rows();
            push(low, high, AnalyticEdge::of_outline(piece.edge()), 1);
        }
    }
}

#[derive(Clone, Debug)]
pub(crate) struct PixelCoverage {
    local_from_device: [f64; 2],
    bounds: Vec<PixelRect>,
    regions: Vec<CoverageRegion>,
    fields: Vec<FieldRegion>,
    density: Option<ShadowParameters>,
}

impl PixelCoverage {
    pub(crate) fn new(
        mut regions: Vec<CoverageRegion>,
        field: Option<&FieldShape>,
        density: Option<ShadowParameters>,
        clip: Option<ClipStack>,
        placement: Placement,
        shapes: &ShapeArena,
    ) -> Result<Self, lavashell_draw::DrawError> {
        let local_from_device = placement.offset().map(|offset| -f64::from(offset));
        let stacks = [(clip, [0.0, 0.0]), (placement.clip(), local_from_device)]
            .into_iter()
            .filter_map(|(stack, local_from_stack)| Some((stack?, local_from_stack)));
        let mut fields: Vec<FieldRegion> = (field.into_iter())
            .map(|field| FieldRegion::new(field, ClipSide::Inside, [0.0, 0.0], shapes))
            .collect::<Result<_, _>>()?;
        let mut bounds = Vec::new();
        for (stack, to_local) in stacks {
            bounds.extend(
                stack
                    .bounds()
                    .map(|stack_bounds| stack_bounds.translated(to_local)),
            );
            let convex = (shapes
                .clip_shapes(stack)
                .ok_or(lavashell_draw::DrawError::MissingShape)?
                .iter())
            .map(|shape| CoverageRegion::convex(shape, ClipSide::Inside).moved_to_local(to_local));
            regions.extend(convex);
            for clip in shapes.outline_clips(stack) {
                let side = clip.side();
                match clip.outline() {
                    ClipOutline::RoundedRect(shape) => regions.push(
                        CoverageRegion::convex(
                            shapes
                                .shape(*shape)
                                .ok_or(lavashell_draw::DrawError::MissingShape)?,
                            side,
                        )
                        .moved_to_local(to_local),
                    ),
                    ClipOutline::Path(path) => {
                        regions.push(CoverageRegion::path(path, side).moved_to_local(to_local));
                    }
                    ClipOutline::Field(field) => {
                        fields.push(FieldRegion::new(field, side, to_local, shapes)?);
                    }
                }
            }
        }
        bounds.extend(regions.iter().filter_map(CoverageRegion::inside_bounds));
        Ok(Self {
            local_from_device,
            bounds,
            regions,
            fields,
            density,
        })
    }

    #[must_use]
    pub(crate) fn row(&self, y: u32) -> CoverageRow<'_> {
        let pixel_row = PixelRect::pixel(0, y).translated(self.local_from_device);
        let (top, bottom) = (self.bounds.iter()).fold(
            (pixel_row.min_y(), pixel_row.max_y()),
            |(top, bottom), bounds| (top.max(bounds.min_y()), bottom.min(bounds.max_y())),
        );
        let mut row = CoverageRow {
            coverage: self,
            y,
            density: (self.density.as_ref()).map(|density| device_row(density, pixel_row)),
            sweeps: Vec::new(),
            columns: 0..0,
            column_sweeps: Vec::new(),
        };
        if bottom > top {
            row.divide_into_sweeps((top, bottom), pixel_row.min_y());
        }
        row
    }

    fn regions_under(
        &self,
        keys: &[FieldResolution],
    ) -> Option<(Vec<&CoverageRegion>, Vec<PixelRect>)> {
        let mut regions: Vec<&CoverageRegion> = self.regions.iter().collect();
        let mut bounds = Vec::new();
        for (field, key) in self.fields.iter().zip(keys) {
            match key {
                FieldResolution::Clear if field.side() == ClipSide::Inside => return None,
                FieldResolution::Member(member) => {
                    let region = field.member_region(*member)?;
                    bounds.extend(region.inside_bounds());
                    regions.push(region);
                }
                FieldResolution::Blended => bounds.extend(field.bounds()),
                FieldResolution::Clear => {}
            }
        }
        Some((regions, bounds))
    }

    fn field_columns(&self) -> Range<u32> {
        let device_from_local = self.local_from_device.map(|at| -at);
        let reached = (self.fields.iter())
            .map(|field| field.reached().translated(device_from_local))
            .reduce(PixelRect::union);
        reached.map_or(0..0, |reached| {
            let covered = reached.covered_pixels();
            let column =
                |at: f64| whole_number_at_or_below(at.max(0.0), u32::MAX).unwrap_or(u32::MAX);
            column(covered.min_x())..column(covered.max_x())
        })
    }
}

struct KeyedSweep {
    keys: Vec<FieldResolution>,
    bounds: Vec<PixelRect>,
    sweep: Option<RowSweep>,
}

pub(crate) struct CoverageRow<'coverage> {
    coverage: &'coverage PixelCoverage,
    y: u32,
    density: Option<DeviceRowDensity<'coverage>>,
    sweeps: Vec<KeyedSweep>,
    columns: Range<u32>,
    column_sweeps: Vec<usize>,
}

impl CoverageRow<'_> {
    fn divide_into_sweeps(&mut self, band: (f64, f64), row_top: f64) {
        let coverage = self.coverage;
        let keyed = |keys: Vec<FieldResolution>| {
            let Some((regions, bounds)) = coverage.regions_under(&keys) else {
                return KeyedSweep {
                    keys,
                    bounds: Vec::new(),
                    sweep: None,
                };
            };
            let (top, bottom) = (bounds.iter()).fold(band, |(top, bottom), bounds| {
                (top.max(bounds.min_y()), bottom.min(bounds.max_y()))
            });
            KeyedSweep {
                keys,
                sweep: (bottom > top).then(|| RowSweep::new(&regions, (top, bottom))),
                bounds,
            }
        };
        self.sweeps = vec![keyed(vec![FieldResolution::Clear; coverage.fields.len()])];
        self.columns = coverage.field_columns();
        for x in self.columns.clone() {
            let local = [f64::from(x) + coverage.local_from_device[0], row_top];
            let keys: Vec<_> = (coverage.fields.iter())
                .map(|field| field.resolution_at(local))
                .collect();
            let known = self.sweeps.iter().position(|sweep| sweep.keys == keys);
            let at = known.unwrap_or_else(|| {
                self.sweeps.push(keyed(keys));
                self.sweeps.len() - 1
            });
            self.column_sweeps.push(at);
        }
    }

    #[must_use]
    pub(crate) fn at(&self, x: u32) -> f64 {
        let coverage = self.coverage;
        let pixel = PixelRect::pixel(x, self.y).translated(coverage.local_from_device);
        let at = (x.checked_sub(self.columns.start))
            .and_then(|column| usize::try_from(column).ok())
            .and_then(|column| self.column_sweeps.get(column).copied())
            .unwrap_or(SWEEP_WITH_EVERY_FIELD_CLEAR);
        let Some(KeyedSweep {
            keys,
            bounds,
            sweep: Some(sweep),
        }) = self.sweeps.get(at)
        else {
            return 0.0;
        };
        let (left, right) = (coverage.bounds.iter().chain(bounds))
            .fold((pixel.min_x(), pixel.max_x()), |(left, right), bounds| {
                (left.max(bounds.min_x()), right.min(bounds.max_x()))
            });
        if right <= left {
            return 0.0;
        }
        let area = sweep.area_within(left, right);
        if area == 0.0 {
            return 0.0;
        }
        let corner = [pixel.min_x(), pixel.min_y()];
        let shared = (coverage.fields.iter().zip(keys))
            .filter(|(_, key)| **key == FieldResolution::Blended)
            .fold(area, |area, (field, _)| area * field.share_at(corner));
        (self.density.as_ref()).map_or(shared, |density| density.over_pixel(pixel) * shared)
    }
}
