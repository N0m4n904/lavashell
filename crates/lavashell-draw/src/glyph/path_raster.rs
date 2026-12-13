// SPDX-License-Identifier: GPL-3.0-only
use crate::DrawError;
use crate::path::FillRule;
use crate::scalar::{whole_number_at_or_below, widen_u32_to_usize};
use crate::shape::PathShape;

#[derive(Clone, Copy)]
struct ScanEdge {
    top: f64,
    bottom: f64,
    x_top: f64,
    x_bottom: f64,
    dx_dy: f64,
    winding: i32,
}

impl ScanEdge {
    fn x_at(self, y: f64) -> f64 {
        if y <= self.top {
            self.x_top
        } else if y >= self.bottom {
            self.x_bottom
        } else {
            self.x_top + (y - self.top) * self.dx_dy
        }
    }
}

#[derive(Clone, Copy)]
struct ClippedEdge {
    edge: ScanEdge,
    y0: f64,
    y1: f64,
    x0: f64,
    x1: f64,
    x_min: f64,
    x_max: f64,
}

struct RowScratch {
    active: Vec<ScanEdge>,
    clipped: Vec<ClippedEdge>,
    clusters: Vec<(usize, usize, i32)>,
    events: Vec<f64>,
    strip_edges: Vec<(f64, ScanEdge)>,
    row_cover: Vec<f64>,
    row_out: Vec<f64>,
}

impl RowScratch {
    fn new(width: usize) -> Self {
        Self {
            active: Vec::new(),
            clipped: Vec::new(),
            clusters: Vec::new(),
            events: Vec::new(),
            strip_edges: Vec::new(),
            row_cover: vec![0.0; width],
            row_out: vec![0.0; width],
        }
    }
}

struct EdgeBuckets {
    starts: Vec<usize>,
    edges: Vec<ScanEdge>,
}

impl EdgeBuckets {
    fn build(path: &PathShape, height: u32) -> Self {
        let height_usize = widen_u32_to_usize(height);
        let height_f64 = f64::from(height);
        let last_row = height - 1;
        let mut starts = vec![0_usize; height_usize + 1];
        let mut total = 0_usize;
        for &segment in path.segments() {
            let (top, bottom) = segment.y_range();
            if top >= bottom || bottom <= 0.0 || top >= height_f64 {
                continue;
            }
            let row_index = widen_u32_to_usize(
                whole_number_at_or_below(top.max(0.0), last_row).unwrap_or(last_row),
            );
            starts[row_index + 1] += 1;
            total += 1;
        }
        if total == 0 {
            return Self {
                starts,
                edges: Vec::new(),
            };
        }
        for row in 1..=height_usize {
            starts[row] += starts[row - 1];
        }
        let placeholder = ScanEdge {
            top: 0.0,
            bottom: 0.0,
            x_top: 0.0,
            x_bottom: 0.0,
            dx_dy: 0.0,
            winding: 0,
        };
        let mut edges = vec![placeholder; total];
        for &segment in path.segments() {
            let ([x0, y0], [x1, y1]) = (segment.start(), segment.end());
            let (top, bottom, x_top, x_bottom, winding) = if y0 < y1 {
                (y0, y1, x0, x1, 1_i32)
            } else if y1 < y0 {
                (y1, y0, x1, x0, -1_i32)
            } else {
                continue;
            };
            if bottom <= 0.0 || top >= height_f64 {
                continue;
            }
            let row_index = widen_u32_to_usize(
                whole_number_at_or_below(top.max(0.0), last_row).unwrap_or(last_row),
            );
            let slot = starts[row_index];
            edges[slot] = ScanEdge {
                top,
                bottom,
                x_top,
                x_bottom,
                dx_dy: (x_bottom - x_top) / (bottom - top),
                winding,
            };
            starts[row_index] = slot + 1;
        }
        starts.copy_within(0..height_usize, 1);
        starts[0] = 0;
        Self { starts, edges }
    }

    fn row_edges(&self, row_index: usize) -> &[ScanEdge] {
        &self.edges[self.starts[row_index]..self.starts[row_index + 1]]
    }
}

pub(super) fn rasterize_path_rows(
    path: &PathShape,
    width: u32,
    height: u32,
    mut on_row: impl FnMut(&[f64]) -> Result<(), DrawError>,
) -> Result<(), DrawError> {
    if width == 0 || height == 0 {
        return Ok(());
    }
    let width_usize = widen_u32_to_usize(width);
    let buckets = EdgeBuckets::build(path, height);
    let mut scratch = RowScratch::new(width_usize);
    if buckets.edges.is_empty() {
        for _row in 0..height {
            on_row(&scratch.row_out)?;
        }
        return Ok(());
    }
    let rule = path.rule();
    let bounds_max_x = path.bounds().max_x();
    for row in 0..height {
        let row_index = widen_u32_to_usize(row);
        let row_top = f64::from(row);
        let row_bottom = f64::from(row + 1);
        scratch.active.retain(|edge| edge.bottom > row_top);
        scratch
            .active
            .extend_from_slice(buckets.row_edges(row_index));
        if scratch.active.is_empty() {
            scratch.row_out.fill(0.0);
            on_row(&scratch.row_out)?;
            continue;
        }
        rasterize_row(
            &mut scratch,
            width,
            RowContext {
                row_top,
                row_bottom,
                rule,
                bounds_max_x,
            },
        );
        on_row(&scratch.row_out)?;
    }
    Ok(())
}

fn is_monotonic_chain(cluster: &mut [ClippedEdge], row_top: f64, row_bottom: f64) -> Option<i32> {
    let first = cluster.first()?;
    let winding = first.edge.winding;
    if cluster.len() == 1 {
        return (first.y0 <= row_top && first.y1 >= row_bottom).then_some(winding);
    }
    if cluster.len() == 2 {
        let second = cluster[1];
        if second.edge.winding != winding {
            return None;
        }
        let ordered = (first.y0 <= row_top
            && second.y1 >= row_bottom
            && first.y1.to_bits() == second.y0.to_bits())
            || (second.y0 <= row_top
                && first.y1 >= row_bottom
                && second.y1.to_bits() == first.y0.to_bits());
        return ordered.then_some(winding);
    }
    if cluster.iter().any(|item| item.edge.winding != winding) {
        return None;
    }
    cluster.sort_unstable_by(|a, b| a.y0.total_cmp(&b.y0));
    if cluster[0].y0 > row_top || cluster[cluster.len() - 1].y1 < row_bottom {
        return None;
    }
    cluster
        .windows(2)
        .all(|pair| pair[0].y1.to_bits() == pair[1].y0.to_bits())
        .then_some(winding)
}

#[derive(Clone, Copy)]
struct RowContext {
    row_top: f64,
    row_bottom: f64,
    rule: FillRule,
    bounds_max_x: f64,
}

fn try_splat_monotonic_chains(
    clipped: &mut [ClippedEdge],
    clusters: &mut Vec<(usize, usize, i32)>,
    ctx: RowContext,
    accum: &mut RowAccum<'_>,
) -> bool {
    clusters.clear();
    let len = clipped.len();
    let mut start = 0_usize;
    while start < len {
        let mut end = start + 1;
        let mut cluster_max_x = clipped[start].x_max;
        while end < len && clipped[end].x_min < cluster_max_x {
            cluster_max_x = cluster_max_x.max(clipped[end].x_max);
            end += 1;
        }
        let Some(winding) =
            is_monotonic_chain(&mut clipped[start..end], ctx.row_top, ctx.row_bottom)
        else {
            clipped.sort_unstable_by(|a, b| a.x_min.total_cmp(&b.x_min));
            return false;
        };
        clusters.push((start, end, winding));
        start = end;
    }
    let mut winding = 0_i32;
    let mut was_inside = false;
    for &(start, end, cluster_winding) in clusters.iter() {
        winding += cluster_winding;
        let now_inside = ctx.rule.is_inside(winding);
        if now_inside != was_inside {
            let delta = if now_inside { 1.0 } else { -1.0 };
            was_inside = now_inside;
            for item in &clipped[start..end] {
                accum.splat_segment(item.x0, item.x1, item.y1 - item.y0, delta);
            }
        }
    }
    if was_inside {
        accum.splat_segment(
            ctx.bounds_max_x,
            ctx.bounds_max_x,
            ctx.row_bottom - ctx.row_top,
            -1.0,
        );
    }
    true
}

fn rasterize_row(scratch: &mut RowScratch, width: u32, ctx: RowContext) {
    scratch.clipped.clear();
    for &edge in &scratch.active {
        let y0 = edge.top.max(ctx.row_top);
        let y1 = edge.bottom.min(ctx.row_bottom);
        if y0 >= y1 {
            continue;
        }
        let x0 = edge.x_at(y0);
        let x1 = edge.x_at(y1);
        scratch.clipped.push(ClippedEdge {
            edge,
            y0,
            y1,
            x0,
            x1,
            x_min: x0.min(x1),
            x_max: x0.max(x1),
        });
    }
    scratch
        .clipped
        .sort_unstable_by(|a, b| a.x_min.total_cmp(&b.x_min));

    let mut accum = RowAccum {
        width,
        left_cover: 0.0,
        cover: &mut scratch.row_cover,
        area: &mut scratch.row_out,
    };
    accum.cover.fill(0.0);
    accum.area.fill(0.0);

    if !try_splat_monotonic_chains(&mut scratch.clipped, &mut scratch.clusters, ctx, &mut accum) {
        rasterize_row_strips(
            &scratch.clipped,
            &mut scratch.events,
            &mut scratch.strip_edges,
            ctx,
            &mut accum,
        );
    }

    let mut running = accum.left_cover;
    for (cell, &cover) in scratch.row_out.iter_mut().zip(&scratch.row_cover) {
        *cell = (running + *cell).clamp(0.0, 1.0);
        running += cover;
    }
}

fn rasterize_row_strips(
    clipped: &[ClippedEdge],
    events: &mut Vec<f64>,
    strip_edges: &mut Vec<(f64, ScanEdge)>,
    ctx: RowContext,
    accum: &mut RowAccum<'_>,
) {
    events.clear();
    events.push(ctx.row_top);
    events.push(ctx.row_bottom);
    for item in clipped {
        if item.y0 > ctx.row_top {
            events.push(item.y0);
        }
        if item.y1 < ctx.row_bottom {
            events.push(item.y1);
        }
    }
    push_crossings(clipped, events);
    events.sort_unstable_by(f64::total_cmp);
    events.dedup();

    for window in events.windows(2) {
        let strip_top = window[0];
        let strip_bottom = window[1];
        let strip_dy = strip_bottom - strip_top;
        if strip_dy <= 0.0 {
            continue;
        }
        let strip_mid = f64::midpoint(strip_top, strip_bottom);
        strip_edges.clear();
        for item in clipped {
            if item.y0 <= strip_top && strip_bottom <= item.y1 {
                strip_edges.push((item.edge.x_at(strip_mid), item.edge));
            }
        }
        strip_edges.sort_unstable_by(|a, b| a.0.total_cmp(&b.0));
        let mut winding = 0_i32;
        let mut was_inside = false;
        for &(_x_mid, edge) in strip_edges.iter() {
            winding += edge.winding;
            let now_inside = ctx.rule.is_inside(winding);
            if now_inside != was_inside {
                let delta = if now_inside { 1.0 } else { -1.0 };
                was_inside = now_inside;
                accum.splat_segment(
                    edge.x_at(strip_top),
                    edge.x_at(strip_bottom),
                    strip_dy,
                    delta,
                );
            }
        }
        if was_inside {
            accum.splat_segment(ctx.bounds_max_x, ctx.bounds_max_x, strip_dy, -1.0);
        }
    }
}

fn push_crossings(clipped: &[ClippedEdge], events: &mut Vec<f64>) {
    for (index, first) in clipped.iter().enumerate() {
        for second in &clipped[index + 1..] {
            if second.x_min >= first.x_max {
                break;
            }
            let from = first.y0.max(second.y0);
            let to = first.y1.min(second.y1);
            if from >= to {
                continue;
            }
            let diff_from = first.edge.x_at(from) - second.edge.x_at(from);
            let diff_to = first.edge.x_at(to) - second.edge.x_at(to);
            if (diff_from < 0.0 && diff_to > 0.0) || (diff_from > 0.0 && diff_to < 0.0) {
                let y_cross = from + (to - from) * (diff_from / (diff_from - diff_to));
                if y_cross > from && y_cross < to {
                    events.push(y_cross);
                }
            }
        }
    }
}

struct RowAccum<'scratch> {
    width: u32,
    left_cover: f64,
    cover: &'scratch mut [f64],
    area: &'scratch mut [f64],
}

impl RowAccum<'_> {
    fn splat_segment(&mut self, x0: f64, x1: f64, dy: f64, delta: f64) {
        let (xa, xb) = if x0 <= x1 { (x0, x1) } else { (x1, x0) };
        let width_f64 = f64::from(self.width);
        if xb <= 0.0 {
            self.left_cover += delta * dy;
            return;
        }
        if xa >= width_f64 {
            return;
        }
        if xa >= 0.0 {
            let col = whole_number_at_or_below(xa, self.width - 1).unwrap_or(self.width - 1);
            let col_right = f64::from(col + 1);
            if xb <= col_right {
                let col_index = widen_u32_to_usize(col);
                let signed_dy = delta * dy;
                self.cover[col_index] += signed_dy;
                self.area[col_index] += signed_dy * (col_right - f64::midpoint(xa, xb));
                return;
            }
        }
        let dy_dx = dy / (xb - xa);
        let (mut cur_x, mut col) = if xa < 0.0 {
            self.left_cover += delta * (-xa * dy_dx);
            (0.0, 0_u32)
        } else {
            (
                xa,
                whole_number_at_or_below(xa, self.width - 1).unwrap_or(self.width - 1),
            )
        };
        let end_x = xb.min(width_f64);
        while cur_x < end_x && col < self.width {
            let col_right = f64::from(col + 1);
            let next_x = end_x.min(col_right);
            let signed_dy = delta * (next_x - cur_x) * dy_dx;
            let col_index = widen_u32_to_usize(col);
            self.cover[col_index] += signed_dy;
            self.area[col_index] += signed_dy * (col_right - f64::midpoint(cur_x, next_x));
            cur_x = next_x;
            col += 1;
        }
    }
}

#[cfg(test)]
mod tests;
