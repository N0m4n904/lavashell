// SPDX-License-Identifier: GPL-3.0-only
use super::super::runs::{BatchId, PassPieces, RunPiece};
use super::super::{Packing, order_pieces};
use crate::draw_clusters::DrawClusters;
use crate::error::GpuDrawError;
use crate::frame_inputs::ExternalSamplingKey;
use crate::pixel_ranges::non_empty_overlap;
use crate::steps::GeometryRun;
use lavashell_draw::{BlendMode, PixelExtent, PixelRange};

const EMPTY_SCISSOR: PixelRange = PixelRange {
    columns: 0..0,
    rows: 0..0,
};

#[derive(Clone, Copy, PartialEq, Eq)]
struct QueuedBatchId(usize);

struct QueuedBatch {
    mode: BlendMode,
    reads: Option<PixelRange>,
}

struct ClusteredPiece<Sampling> {
    batch: QueuedBatchId,
    piece: RunPiece<Sampling>,
}

struct ClusteredPassPieces<Sampling> {
    batches: Vec<QueuedBatch>,
    clusters: DrawClusters<ClusteredPiece<Sampling>>,
    unplaced: Vec<ClusteredPiece<Sampling>>,
    runs: Vec<GeometryRun<Sampling>>,
}

enum CollectorKind<Sampling> {
    Single(Box<PassPieces<Sampling>>),
    Clustered(ClusteredPassPieces<Sampling>),
}

pub(super) struct PassPieceCollector<Sampling>(CollectorKind<Sampling>);

enum BatchSinkKind<'collector, Sampling> {
    Single {
        pieces: &'collector mut PassPieces<Sampling>,
        batch: BatchId,
    },
    Clustered {
        pass: &'collector mut ClusteredPassPieces<Sampling>,
        batch: QueuedBatchId,
    },
}

pub(super) struct BatchSink<'collector, Sampling>(BatchSinkKind<'collector, Sampling>);

fn take_pass_pieces<Sampling>(packing: &mut Packing<'_, Sampling>) -> Box<PassPieces<Sampling>> {
    packing
        .data
        .pass_pieces
        .take()
        .unwrap_or_else(|| Box::new(PassPieces::default()))
}

fn plan_pieces<Sampling: ExternalSamplingKey>(
    pieces: &mut PassPieces<Sampling>,
    packing: &mut Packing<'_, Sampling>,
    written: &PixelRange,
) -> Result<Vec<GeometryRun<Sampling>>, GpuDrawError> {
    pieces.plan_runs(
        packing.extent,
        written,
        packing.dual_source,
        &mut packing.routing,
        |ordered| order_pieces(&mut packing.data.order, ordered.iter().cloned()),
    )
}

impl<Sampling: ExternalSamplingKey> PassPieceCollector<Sampling> {
    pub(super) fn for_pass(
        packing: &mut Packing<'_, Sampling>,
        backdrop_regions: Option<Vec<PixelRange>>,
    ) -> Self {
        Self(match backdrop_regions {
            Some(regions) => CollectorKind::Clustered(ClusteredPassPieces::new(regions)),
            None => CollectorKind::Single(take_pass_pieces(packing)),
        })
    }

    pub(super) fn start_batch(
        &mut self,
        mode: BlendMode,
        reads: Option<PixelRange>,
    ) -> BatchSink<'_, Sampling> {
        BatchSink(match &mut self.0 {
            CollectorKind::Single(pieces) => {
                let batch = pieces.start_batch(mode, reads);
                BatchSinkKind::Single { pieces, batch }
            }
            CollectorKind::Clustered(pass) => {
                let batch = pass.start_batch(mode, reads);
                BatchSinkKind::Clustered { pass, batch }
            }
        })
    }

    pub(super) fn finish(
        self,
        packing: &mut Packing<'_, Sampling>,
        written: &PixelRange,
    ) -> Result<Vec<GeometryRun<Sampling>>, GpuDrawError> {
        match self.0 {
            CollectorKind::Single(mut pieces) => {
                let runs = plan_pieces(&mut pieces, packing, written)?;
                packing.data.pass_pieces = Some(pieces);
                Ok(runs)
            }
            CollectorKind::Clustered(pass) => pass.finish(packing, written),
        }
    }
}

impl<Sampling: ExternalSamplingKey> BatchSink<'_, Sampling> {
    pub(super) fn add_piece(
        &mut self,
        piece: RunPiece<Sampling>,
        extent: PixelExtent,
        written: &PixelRange,
    ) {
        match &mut self.0 {
            BatchSinkKind::Single { pieces, batch } => pieces.add(*batch, piece),
            BatchSinkKind::Clustered { pass, batch } => pass.add(*batch, piece, extent, written),
        }
    }

    pub(super) fn add_closed(
        &mut self,
        packing: &mut Packing<'_, Sampling>,
        written: &PixelRange,
        run: GeometryRun<Sampling>,
    ) -> Result<(), GpuDrawError> {
        match &mut self.0 {
            BatchSinkKind::Single { pieces, .. } => {
                pieces.add_closed(run);
                Ok(())
            }
            BatchSinkKind::Clustered { pass, .. } => pass.add_closed(packing, written, run),
        }
    }
}

impl<Sampling: ExternalSamplingKey> ClusteredPassPieces<Sampling> {
    fn new(backdrop_regions: Vec<PixelRange>) -> Self {
        let mut clusters = DrawClusters::new();
        for region in backdrop_regions {
            clusters.seed_backdrop(region);
        }
        Self {
            batches: Vec::new(),
            clusters,
            unplaced: Vec::new(),
            runs: Vec::new(),
        }
    }

    fn start_batch(&mut self, mode: BlendMode, reads: Option<PixelRange>) -> QueuedBatchId {
        self.batches.push(QueuedBatch { mode, reads });
        QueuedBatchId(self.batches.len() - 1)
    }

    fn add(
        &mut self,
        batch: QueuedBatchId,
        piece: RunPiece<Sampling>,
        extent: PixelExtent,
        written: &PixelRange,
    ) {
        let visible = piece
            .drawn
            .bounds()
            .and_then(|drawn| drawn.pixel_range(extent))
            .and_then(|range| non_empty_overlap(&range, written));
        let item = ClusteredPiece { batch, piece };
        match visible {
            Some(range) => self.clusters.push_following(item, range),
            None => self.unplaced.push(item),
        }
    }

    fn add_closed(
        &mut self,
        packing: &mut Packing<'_, Sampling>,
        written: &PixelRange,
        run: GeometryRun<Sampling>,
    ) -> Result<(), GpuDrawError> {
        self.flush(packing, written)?;
        self.runs.push(run);
        Ok(())
    }

    fn plan_group(
        batches: &[QueuedBatch],
        pieces: &mut PassPieces<Sampling>,
        items: Vec<ClusteredPiece<Sampling>>,
        packing: &mut Packing<'_, Sampling>,
        scissor: &PixelRange,
    ) -> Result<Vec<GeometryRun<Sampling>>, GpuDrawError> {
        let mut current_batch: Option<(QueuedBatchId, BatchId)> = None;
        for item in items {
            let batch_id = if let Some((queued_id, batch_id)) = current_batch
                && queued_id == item.batch
            {
                batch_id
            } else {
                let batch = &batches[item.batch.0];
                let batch_id = pieces.start_batch(batch.mode, batch.reads.clone());
                current_batch = Some((item.batch, batch_id));
                batch_id
            };
            pieces.add(batch_id, item.piece);
        }
        plan_pieces(pieces, packing, scissor)
    }

    fn flush(
        &mut self,
        packing: &mut Packing<'_, Sampling>,
        written: &PixelRange,
    ) -> Result<(), GpuDrawError> {
        let mut pieces = take_pass_pieces(packing);
        for cluster in self.clusters.take_all() {
            if cluster.items.is_empty() {
                continue;
            }
            let planned =
                Self::plan_group(&self.batches, &mut pieces, cluster.items, packing, written)?;
            self.runs.extend(planned);
        }
        let unplaced = std::mem::take(&mut self.unplaced);
        if !unplaced.is_empty() && packing.routing.workload.is_some() {
            let counted = Self::plan_group(
                &self.batches,
                &mut pieces,
                unplaced,
                packing,
                &EMPTY_SCISSOR,
            )?;
            self.runs.extend(counted);
        }
        packing.data.pass_pieces = Some(pieces);
        Ok(())
    }

    fn finish(
        mut self,
        packing: &mut Packing<'_, Sampling>,
        written: &PixelRange,
    ) -> Result<Vec<GeometryRun<Sampling>>, GpuDrawError> {
        self.flush(packing, written)?;
        Ok(self.runs)
    }
}
