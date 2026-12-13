// SPDX-License-Identifier: GPL-3.0-only
use super::super::RangeId;
use super::coalesce::RunState;
use super::drawn_pixels::common_pixels;
use super::workload::WorkloadPiece;
use super::{BatchId, PassBatch};
use crate::frame_inputs::ExternalSamplingKey;
use crate::steps::GeometryRun;
use lavashell_draw::{PixelExtent, PixelRange, PixelRect};
use std::ops::Range;

#[derive(Debug)]
pub(super) struct OpenRun<Sampling> {
    pub(super) state: RunState<Sampling>,
    pub(super) batch: BatchId,
    pub(super) pieces: Vec<(RangeId, Range<u32>)>,
    pub(super) drawn: Option<PixelRect>,
    pub(super) workload_pieces: Vec<WorkloadPiece>,
}

#[derive(Debug)]
pub(super) enum PlannedRun<Sampling> {
    Open(Box<OpenRun<Sampling>>),
    Closed(Box<GeometryRun<Sampling>>),
}

#[derive(Debug)]
pub(super) struct OpenRunPool<Sampling> {
    free: Vec<Box<OpenRun<Sampling>>>,
}

impl<Sampling> Default for OpenRunPool<Sampling> {
    fn default() -> Self {
        Self { free: Vec::new() }
    }
}

impl<Sampling> OpenRunPool<Sampling> {
    pub(super) fn take(
        &mut self,
        state: RunState<Sampling>,
        batch: BatchId,
    ) -> Box<OpenRun<Sampling>> {
        match self.free.pop() {
            Some(mut run) => {
                run.state = state;
                run.batch = batch;
                run
            }
            None => Box::new(OpenRun {
                state,
                batch,
                pieces: Vec::new(),
                drawn: None,
                workload_pieces: Vec::new(),
            }),
        }
    }

    pub(super) fn recycle(&mut self, mut run: Box<OpenRun<Sampling>>) {
        run.pieces.clear();
        run.drawn = None;
        run.workload_pieces.clear();
        self.free.push(run);
    }
}

impl<Sampling: ExternalSamplingKey> OpenRun<Sampling> {
    pub(super) fn pixels_read(&self, batch: &PassBatch, extent: PixelExtent) -> Option<PixelRange> {
        let reads = (batch.reads.as_ref()).filter(|_| self.state.route().reads_destination())?;
        common_pixels(&self.drawn?.pixel_range(extent)?, reads)
    }

    pub(super) fn scissor(
        &self,
        extent: PixelExtent,
        pass_scissor: &PixelRange,
    ) -> Option<PixelRange> {
        common_pixels(&self.drawn?.pixel_range(extent)?, pass_scissor)
    }
}
