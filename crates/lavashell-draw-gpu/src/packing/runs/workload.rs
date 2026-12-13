// SPDX-License-Identifier: GPL-3.0-only
use super::PieceSource;
use super::coalesce::{is_axis_coalescible, is_solid_shape};
use super::drawn_pixels::PixelBox;
use crate::frame_inputs::ExternalSamplingKey;
use crate::steps::Shading;
use crate::workload::{DrawnShading, WorkloadTracker};
use lavashell_draw_shaders::{BlendRoute, Partition, ShaderFeatures};
use lavashell_enum_values::FlagSet;

#[derive(Clone, Copy, Debug)]
pub(super) struct WorkloadPiece {
    needs: ShaderFeatures,
    pixels: u64,
}

pub(super) struct AdjacentWorkload<'pass, Sampling> {
    partition: &'pass Partition,
    workload: Option<&'pass mut WorkloadTracker>,
    earlier: Option<(BlendRoute, PieceSource<Sampling>, ShaderFeatures)>,
}

fn should_count_adjacent<Sampling>(
    partition: &Partition,
    route: BlendRoute,
    source: &PieceSource<Sampling>,
    earlier_needs: ShaderFeatures,
    later_needs: ShaderFeatures,
) -> bool {
    let coalesced_axis_shape = !route.reads_destination()
        && is_solid_shape(source)
        && is_axis_coalescible(partition.group_of(earlier_needs))
        && is_axis_coalescible(partition.group_of(later_needs))
        && is_axis_coalescible(partition.group_of(earlier_needs.union(later_needs)));
    !coalesced_axis_shape
}

impl<'pass, Sampling: ExternalSamplingKey> AdjacentWorkload<'pass, Sampling> {
    pub(super) fn new(
        partition: &'pass Partition,
        workload: Option<&'pass mut WorkloadTracker>,
    ) -> Self {
        Self {
            partition,
            workload,
            earlier: None,
        }
    }

    pub(super) fn reset(&mut self) {
        self.earlier = None;
    }

    pub(super) fn track(
        &mut self,
        route: BlendRoute,
        source: &PieceSource<Sampling>,
        needs: ShaderFeatures,
        boxes: &[PixelBox],
        shading: Shading<Sampling>,
    ) -> Option<WorkloadPiece> {
        let workload = self.workload.as_deref_mut()?;
        let Shading::Built(..) = shading else {
            self.earlier = None;
            return None;
        };
        if let Some((earlier_route, earlier_source, earlier_needs)) = &self.earlier
            && *earlier_route == route
            && earlier_source == source
            && should_count_adjacent(self.partition, route, source, *earlier_needs, needs)
        {
            workload.count_adjacent(*earlier_needs, needs);
        }
        self.earlier = Some((route, source.clone(), needs));
        let pixels = boxes.iter().fold(0_u64, |sum, pixels| {
            sum.saturating_add(pixels.pixel_count())
        });
        Some(WorkloadPiece { needs, pixels })
    }
}

pub(super) fn record_run_workload<Sampling>(
    workload: &mut WorkloadTracker,
    route: BlendRoute,
    shading: &Shading<Sampling>,
    promoted_to_axis: bool,
    pieces: &[WorkloadPiece],
) {
    let &Shading::Built(brushing, group) = shading else {
        return;
    };
    if promoted_to_axis {
        if pieces.is_empty() {
            return;
        }
        let pixels = pieces
            .iter()
            .fold(0_u64, |sum, piece| sum.saturating_add(piece.pixels));
        workload.count_drawn_pixels(
            DrawnShading {
                brushing,
                route,
                needs: group.features(),
            },
            pixels,
        );
        return;
    }
    for piece in pieces {
        workload.count_drawn_pixels(
            DrawnShading {
                brushing,
                route,
                needs: piece.needs,
            },
            piece.pixels,
        );
    }
}
