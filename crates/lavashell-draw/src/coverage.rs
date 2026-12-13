// SPDX-License-Identifier: GPL-3.0-only
use crate::clip::ClipSide;
use crate::geometry::PixelRect;
use crate::path::{FillRule, FlatSegment};
use crate::placement::Placement;
use crate::scalar::whole_number_at_or_below;
use crate::shadow::{DeviceRowDensity, ShadowParameters};
use crate::shape::{
    ClipOutline, ClipStack, FieldResolution, FieldShape, PathShape, RoundedRectShape, ShapeArena,
};
use std::iter;
use std::ops::Range;

mod edge;
mod field;
mod outline;
mod polynomial;

use field::FieldRegion;

pub use edge::{BranchSide, EdgeLine, EllipseBranch, OutlineEdge};
pub use outline::{ConvexOutline, OutlinePiece};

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
pub struct CoverageRegion {
    outline: RegionOutline,
    side: ClipSide,
    to_local: [f64; 2],
}

impl CoverageRegion {
    #[must_use]
    pub fn convex(shape: &RoundedRectShape, side: ClipSide) -> Self {
        Self::of_outline(RegionOutline::Convex(ConvexOutline::of(shape)), side)
    }

    #[must_use]
    pub fn path(path: &PathShape, side: ClipSide) -> Self {
        Self::of_outline(RegionOutline::Path(path.clone()), side)
    }

    fn rings(rings: &[&RoundedRectShape], side: ClipSide) -> Option<Self> {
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

    fn moved_to_local(self, to_local: [f64; 2]) -> Self {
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

    const fn is_convex(&self) -> bool {
        matches!(
            self.outline,
            RegionOutline::Convex(_) | RegionOutline::Rings { .. }
        )
    }

    fn holds_at(&self, winding: i32) -> bool {
        let rule = match &self.outline {
            RegionOutline::Convex(_) | RegionOutline::Rings { .. } => FillRule::EvenOdd,
            RegionOutline::Path(path) => path.rule(),
        };
        rule.is_inside(winding) == (self.side == ClipSide::Inside)
    }

    fn push_edges(&self, region: usize, (top, bottom): (f64, f64), edges: &mut Vec<RowEdge>) {
        let [x, y] = self.to_local;
        let mut push = |low: f64, high: f64, edge: OutlineEdge, winding: i32| {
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
                            OutlineEdge::of_segment(segment),
                            segment.winding(),
                        );
                    }
                }
                return;
            }
        };
        for piece in convex.iter().flat_map(ConvexOutline::pieces) {
            let (low, high) = piece.rows();
            push(low, high, piece.edge(), 1);
        }
    }
}

#[derive(Clone, Copy, Debug)]
struct RowEdge {
    edge: OutlineEdge,
    low: f64,
    high: f64,
    region: usize,
    winding: i32,
}

#[derive(Clone, Debug)]
pub struct PixelCoverage {
    local_from_device: [f64; 2],
    bounds: Vec<PixelRect>,
    regions: Vec<CoverageRegion>,
    fields: Vec<FieldRegion>,
    density: Option<ShadowParameters>,
}

impl PixelCoverage {
    #[must_use]
    pub fn new(
        mut regions: Vec<CoverageRegion>,
        field: Option<&FieldShape>,
        density: Option<ShadowParameters>,
        clip: Option<ClipStack>,
        placement: Placement,
        shapes: &ShapeArena,
    ) -> Self {
        let local_from_device = placement.offset().map(|offset| -f64::from(offset));
        let stacks = [(clip, [0.0, 0.0]), (placement.clip(), local_from_device)]
            .into_iter()
            .filter_map(|(stack, local_from_stack)| Some((stack?, local_from_stack)));
        let mut fields: Vec<FieldRegion> = (field.into_iter())
            .map(|field| FieldRegion::new(field, ClipSide::Inside, [0.0, 0.0], shapes))
            .collect();
        let mut bounds = Vec::new();
        for (stack, to_local) in stacks {
            bounds.extend(
                stack
                    .bounds()
                    .map(|stack_bounds| stack_bounds.translated(to_local)),
            );
            let convex = (shapes.clip_shapes(stack).iter()).map(|shape| {
                CoverageRegion::convex(shape, ClipSide::Inside).moved_to_local(to_local)
            });
            regions.extend(convex);
            for clip in shapes.outline_clips(stack) {
                let side = clip.side();
                match clip.outline() {
                    ClipOutline::RoundedRect(shape) => regions.push(
                        CoverageRegion::convex(shapes.shape(*shape), side).moved_to_local(to_local),
                    ),
                    ClipOutline::Path(path) => {
                        regions.push(CoverageRegion::path(path, side).moved_to_local(to_local));
                    }
                    ClipOutline::Field(field) => {
                        fields.push(FieldRegion::new(field, side, to_local, shapes));
                    }
                }
            }
        }
        bounds.extend(regions.iter().filter_map(CoverageRegion::inside_bounds));
        Self {
            local_from_device,
            bounds,
            regions,
            fields,
            density,
        }
    }

    #[must_use]
    pub fn row(&self, y: u32) -> CoverageRow<'_> {
        let pixel_row = PixelRect::pixel(0, y).translated(self.local_from_device);
        let (top, bottom) = (self.bounds.iter()).fold(
            (pixel_row.min_y(), pixel_row.max_y()),
            |(top, bottom), bounds| (top.max(bounds.min_y()), bottom.min(bounds.max_y())),
        );
        let mut row = CoverageRow {
            coverage: self,
            y,
            density: (self.density.as_ref()).map(|density| density.device_row(pixel_row)),
            sweeps: Vec::new(),
            columns: 0..0,
            column_sweeps: Vec::new(),
        };
        if bottom > top {
            row.divide_into_sweeps((top, bottom), pixel_row.min_y());
        }
        row
    }
}

#[derive(Clone, Copy, Debug)]
struct StripEdge {
    edge: OutlineEdge,
    leftmost_after: f64,
    rightmost_before: f64,
    holds_after: bool,
}

#[derive(Clone, Debug)]
struct Strip {
    top: f64,
    bottom: f64,
    edges: Range<usize>,
    holds_at_start: bool,
}

#[derive(Clone, Copy, Debug)]
struct EdgeFreeSpan {
    left: f64,
    right: f64,
    height_inside: f64,
}

const SWEEP_WITH_EVERY_FIELD_CLEAR: usize = 0;

#[derive(Debug, Default)]
struct RowSweep {
    strips: Vec<Strip>,
    edges: Vec<StripEdge>,
    edge_free: Vec<EdgeFreeSpan>,
}

struct KeyedSweep {
    keys: Vec<FieldResolution>,
    bounds: Vec<PixelRect>,
    sweep: Option<RowSweep>,
}

pub struct CoverageRow<'coverage> {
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
    pub fn at(&self, x: u32) -> f64 {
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

impl PixelCoverage {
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

impl RowSweep {
    fn new(regions: &[&CoverageRegion], band: (f64, f64)) -> Self {
        let mut sweep = Self::default();
        let mut edges = Vec::new();
        for (index, region) in regions.iter().enumerate() {
            region.push_edges(index, band, &mut edges);
        }
        let (top, bottom) = band;
        let mut events: Vec<f64> = [top, bottom]
            .into_iter()
            .chain(edges.iter().flat_map(|edge| [edge.low, edge.high]))
            .collect();
        for (index, first) in edges.iter().enumerate() {
            for second in &edges[index + 1..] {
                if first.region == second.region && regions[first.region].is_convex() {
                    continue;
                }
                let (from, to) = (first.low.max(second.low), first.high.min(second.high));
                if from < to {
                    events.extend(first.edge.crossings(second.edge, from, to));
                }
            }
        }
        events.retain(|event| (top..=bottom).contains(event));
        events.sort_by(f64::total_cmp);
        events.dedup();
        let holds_at_start = regions.iter().all(|region| region.holds_at(0));
        let mut windings = vec![0; regions.len()];
        let mut crossed: Vec<(f64, RowEdge)> = Vec::new();
        let mut reaches = Vec::new();
        for window in events.windows(2) {
            let (top, bottom) = (window[0], window[1]);
            let middle = f64::midpoint(top, bottom);
            crossed.clear();
            crossed.extend(
                (edges.iter())
                    .filter(|edge| edge.low <= top && bottom <= edge.high)
                    .map(|edge| (edge.edge.x_at(middle), *edge)),
            );
            crossed.sort_by(|a, b| a.0.total_cmp(&b.0));
            windings.fill(0);
            let first = sweep.edges.len();
            let mut rightmost = f64::NEG_INFINITY;
            for &(_, crossing) in &crossed {
                windings[crossing.region] += crossing.winding;
                let (low, high) = crossing.edge.x_range(top, bottom);
                reaches.push((low, high));
                rightmost = rightmost.max(high);
                sweep.edges.push(StripEdge {
                    edge: crossing.edge,
                    leftmost_after: low,
                    rightmost_before: rightmost,
                    holds_after: (regions.iter().zip(&windings))
                        .all(|(region, &winding)| region.holds_at(winding)),
                });
            }
            let mut leftmost = f64::INFINITY;
            for edge in sweep.edges[first..].iter_mut().rev() {
                leftmost = leftmost.min(edge.leftmost_after);
                edge.leftmost_after = leftmost;
            }
            sweep.strips.push(Strip {
                top,
                bottom,
                edges: first..sweep.edges.len(),
                holds_at_start,
            });
        }
        sweep.find_edge_free_spans(reaches);
        sweep
    }

    fn find_edge_free_spans(&mut self, mut reaches: Vec<(f64, f64)>) {
        reaches.sort_by(|a, b| a.0.total_cmp(&b.0));
        let mut busy: Vec<(f64, f64)> = Vec::with_capacity(reaches.len());
        for (low, high) in reaches {
            match busy.last_mut() {
                Some(last) if low <= last.1 => last.1 = last.1.max(high),
                _ => busy.push((low, high)),
            }
        }
        let lefts = iter::once(f64::NEG_INFINITY).chain(busy.iter().map(|span| span.1));
        let rights = (busy.iter().map(|span| span.0)).chain(iter::once(f64::INFINITY));
        for (left, right) in lefts.zip(rights) {
            let height_inside = (self.strips.iter())
                .filter(|strip| strip.holds_beyond(&self.edges[strip.edges.clone()], left))
                .map(|strip| strip.bottom - strip.top)
                .sum();
            self.edge_free.push(EdgeFreeSpan {
                left,
                right,
                height_inside,
            });
        }
    }

    fn area_within(&self, left: f64, right: f64) -> f64 {
        let edge_free = (self.edge_free)
            .partition_point(|span| span.left <= left)
            .checked_sub(1)
            .map(|span| self.edge_free[span])
            .filter(|span| right <= span.right);
        match edge_free {
            Some(span) => (right - left) * span.height_inside,
            None => (self.strips.iter())
                .map(|strip| strip.area_within(&self.edges[strip.edges.clone()], (left, right)))
                .sum(),
        }
    }
}

impl Strip {
    fn holds_beyond(&self, edges: &[StripEdge], left: f64) -> bool {
        edges
            .partition_point(|edge| edge.rightmost_before <= left)
            .checked_sub(1)
            .map_or(self.holds_at_start, |before| edges[before].holds_after)
    }

    fn area_within(&self, edges: &[StripEdge], (left, right): (f64, f64)) -> f64 {
        let first = edges.partition_point(|edge| edge.rightmost_before <= left);
        let end = first + edges[first..].partition_point(|edge| edge.leftmost_after < right);
        let mut holds = self.holds_beyond(edges, left);
        let mut area = 0.0;
        for edge in &edges[first..end] {
            if edge.holds_after != holds {
                let left_of_edge =
                    (edge.edge).area_left_of_within(self.top, self.bottom, (left, right));
                area += if holds { left_of_edge } else { -left_of_edge };
                holds = edge.holds_after;
            }
        }
        if holds {
            area += (right - left) * (self.bottom - self.top);
        }
        area
    }
}

pub(crate) fn inside_spans(segments: &[FlatSegment], rule: FillRule, y: f64) -> Vec<(f64, f64)> {
    let mut crossings: Vec<(f64, i32)> = (segments.iter())
        .filter_map(|segment| {
            let (low, high) = segment.y_range();
            (low <= y && y < high)
                .then(|| (OutlineEdge::of_segment(*segment).x_at(y), segment.winding()))
        })
        .collect();
    crossings.sort_by(|a, b| a.0.total_cmp(&b.0));
    let mut winding = 0;
    crossings
        .windows(2)
        .filter_map(|pair| {
            winding += pair[0].1;
            rule.is_inside(winding).then_some((pair[0].0, pair[1].0))
        })
        .collect()
}
