// SPDX-License-Identifier: GPL-3.0-only
use super::edge::AnalyticEdge;
use super::pixel::CoverageRegion;
use std::iter;
use std::ops::Range;

#[derive(Clone, Copy, Debug)]
pub(super) struct RowEdge {
    pub(super) edge: AnalyticEdge,
    pub(super) low: f64,
    pub(super) high: f64,
    pub(super) region: usize,
    pub(super) winding: i32,
}

#[derive(Clone, Copy, Debug)]
struct StripEdge {
    edge: AnalyticEdge,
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

#[derive(Debug, Default)]
pub(super) struct RowSweep {
    strips: Vec<Strip>,
    edges: Vec<StripEdge>,
    edge_free: Vec<EdgeFreeSpan>,
}

impl RowSweep {
    pub(super) fn new(regions: &[&CoverageRegion], band: (f64, f64)) -> Self {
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

    pub(super) fn area_within(&self, left: f64, right: f64) -> f64 {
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
