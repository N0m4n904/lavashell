// SPDX-License-Identifier: GPL-3.0-only
use lavashell_draw::{FastHashBuilder, PixelRange};
use lavashell_draw_shaders::{BlendRoute, Brushing, ShaderFeatures};
use lavashell_enum_values::{FlagSet, SubsetTable};
use std::collections::HashSet;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct DrawnShading {
    pub brushing: Brushing,
    pub route: BlendRoute,
    pub needs: ShaderFeatures,
}

pub struct WorkloadTracker {
    pixels: SubsetTable<ShaderFeatures, u64>,
    adjacent: SubsetTable<ShaderFeatures, SubsetTable<ShaderFeatures, u64>>,
    drawn: HashSet<DrawnShading, FastHashBuilder>,
}

impl Default for WorkloadTracker {
    fn default() -> Self {
        Self {
            pixels: SubsetTable::filled(0),
            adjacent: SubsetTable::filled(SubsetTable::filled(0)),
            drawn: HashSet::with_hasher(FastHashBuilder::new()),
        }
    }
}

fn pixels_in(range: &PixelRange) -> u64 {
    let span = |edges: &std::ops::Range<u32>| u64::from(edges.end.saturating_sub(edges.start));
    span(&range.columns) * span(&range.rows)
}

impl WorkloadTracker {
    pub fn count_drawn(&mut self, shading: DrawnShading, drawn: Option<&PixelRange>) {
        self.count_drawn_pixels(shading, drawn.map_or(0, pixels_in));
    }

    pub fn count_drawn_pixels(&mut self, shading: DrawnShading, drawn_pixels: u64) {
        let pixels = &mut self.pixels[shading.needs];
        *pixels = pixels.saturating_add(drawn_pixels);
        self.drawn.extend([shading]);
    }

    pub fn count_adjacent(&mut self, earlier: ShaderFeatures, later: ShaderFeatures) {
        if earlier != later {
            let count = &mut self.adjacent[earlier][later];
            *count = count.saturating_add(1);
        }
    }

    pub fn merge_counts(&mut self, other: &Self) {
        for (needs, pixels) in other.pixels() {
            let target = &mut self.pixels[needs];
            *target = target.saturating_add(pixels);
        }
        for (earlier, later, count) in other.adjacent() {
            let target = &mut self.adjacent[earlier][later];
            *target = target.saturating_add(count);
        }
    }

    pub fn pixels(&self) -> impl Iterator<Item = (ShaderFeatures, u64)> + '_ {
        ShaderFeatures::subsets()
            .map(|needs| (needs, self.pixels[needs]))
            .filter(|&(_, pixels)| pixels > 0)
    }

    pub fn adjacent(&self) -> impl Iterator<Item = (ShaderFeatures, ShaderFeatures, u64)> + '_ {
        ShaderFeatures::subsets().flat_map(move |earlier| {
            ShaderFeatures::subsets()
                .map(move |later| (earlier, later, self.adjacent[earlier][later]))
                .filter(|&(_, _, count)| count > 0)
        })
    }

    pub fn drawn(&self) -> impl Iterator<Item = DrawnShading> + '_ {
        self.drawn.iter().copied()
    }

    pub fn restart(&mut self) {
        self.pixels.fill(0);
        self.adjacent.fill(SubsetTable::filled(0));
        self.drawn.clear();
    }
}
