// SPDX-License-Identifier: GPL-3.0-only
use super::RangeId;
use super::drawn_quads::DrawnQuads;
use crate::error::GpuDrawError;
use crate::frame_inputs::ExternalSamplingKey;
use crate::glyph_pages::AtlasPage;
use crate::steps::{DrawRun, GeometryRun, ImageTexture, Shading};
use crate::workload::WorkloadTracker;
use coalesce::{AxisShapeRunState, AxisShapeRuns, RunCandidates, RunKey, RunState};
use drawn_pixels::{
    CellSide, DrawnPixels, PassPixelBoxes, PixelBox, RunQueryBounds, finest_cell_side,
};
use lavashell_draw::{BlendMode, FastHashBuilder, PixelExtent, PixelRange, PixelRect, ProgramId};
use lavashell_draw_shaders::{
    BlendRoute, Brushing, Coverage, DualSource, ExternalBrushing, Partition, ProgramBrushing,
    ShaderFeatures, ShaderGroup,
};
use open_runs::{OpenRun, OpenRunPool, PlannedRun};
use std::collections::HashMap;
use std::num::NonZeroU32;
use std::ops::Range;
use workload::{AdjacentWorkload, record_run_workload};

mod coalesce;
mod drawn_pixels;
mod open_runs;
mod workload;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) enum PieceBlend {
    #[default]
    Batch,
    Overwrite,
}

#[derive(Clone, Debug)]
pub(super) struct RunPiece<Sampling> {
    pub(super) coverage: Coverage,
    pub(super) blend: PieceBlend,
    pub(super) source: PieceSource<Sampling>,
    pub(super) drawn: DrawnQuads,
    pub(super) range: RangeId,
    pub(super) instances: Range<u32>,
    pub(super) needs: ShaderFeatures,
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub(super) enum PieceSource<Sampling> {
    Brushed {
        mask: Option<AtlasPage>,
        image: Option<ImageTexture<Sampling>>,
    },
    Program(ProgramId),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct BatchId(usize);

#[derive(Debug)]
struct PassBatch {
    mode: BlendMode,
    reads: Option<PixelRange>,
}

#[derive(Debug)]
enum PassItem<Sampling> {
    Piece {
        batch: BatchId,
        piece: RunPiece<Sampling>,
    },
    Closed(Box<GeometryRun<Sampling>>),
}

#[derive(Debug)]
pub(super) struct PassPieces<Sampling> {
    batches: Vec<PassBatch>,
    items: Vec<PassItem<Sampling>>,
    drawn_boxes: PassPixelBoxes,
    sides: Vec<NonZeroU32>,
    drawn_pixels: DrawnPixels,
    planned: Vec<PlannedRun<Sampling>>,
    open_runs: OpenRunPool<Sampling>,
    runs_by_key: HashMap<RunKey<Sampling>, RunCandidates, FastHashBuilder>,
    axis_shape_runs: AxisShapeRuns,
}

enum CandidateSearch {
    Direct(usize),
    Bounded(RunQueryBounds),
}

pub struct PieceRouting<'frame> {
    pub partition: &'frame Partition,
    pub workload: Option<&'frame mut WorkloadTracker>,
}

struct RunPlanner<'pass, Sampling> {
    extent: PixelExtent,
    partition: &'pass Partition,
    workload: AdjacentWorkload<'pass, Sampling>,
    drawn_in_the_pass: &'pass [PixelBox],
    sides: &'pass mut Vec<NonZeroU32>,
    finest_cell_side: Option<CellSide>,
    dual_source: DualSource,
    runs: &'pass mut Vec<PlannedRun<Sampling>>,
    open_runs: &'pass mut OpenRunPool<Sampling>,
    runs_by_key: &'pass mut HashMap<RunKey<Sampling>, RunCandidates, FastHashBuilder>,
    axis_shape_runs: &'pass mut AxisShapeRuns,
    drawn: &'pass mut DrawnPixels,
}

impl<Sampling> Default for PassPieces<Sampling> {
    fn default() -> Self {
        Self {
            batches: Vec::new(),
            items: Vec::new(),
            drawn_boxes: PassPixelBoxes::default(),
            sides: Vec::new(),
            drawn_pixels: DrawnPixels::default(),
            planned: Vec::new(),
            open_runs: OpenRunPool::default(),
            runs_by_key: HashMap::with_hasher(FastHashBuilder::new()),
            axis_shape_runs: AxisShapeRuns::default(),
        }
    }
}

impl<Sampling: ExternalSamplingKey> PieceSource<Sampling> {
    pub(super) fn shading(&self, group: ShaderGroup) -> Shading<Sampling> {
        match self {
            Self::Program(program) => Shading::Program(*program, ProgramBrushing::Covered),
            Self::Brushed { mask, image } => match image {
                Some(ImageTexture::External { sampling, .. }) => {
                    let brushing = if mask.is_some() {
                        ExternalBrushing::GlyphImage
                    } else {
                        ExternalBrushing::Image
                    };
                    Shading::External(brushing, *sampling)
                }
                Some(ImageTexture::Atlas(..)) => {
                    let brushing = if mask.is_some() {
                        Brushing::GlyphRamp
                    } else {
                        Brushing::Ramp
                    };
                    Shading::Built(brushing, group)
                }
                Some(ImageTexture::Uploaded(..)) => {
                    Shading::Built(Brushing::sampling(mask.is_some(), true), group)
                }
                None => Shading::Built(Brushing::sampling(mask.is_some(), false), group),
            },
        }
    }

    fn take_textures(&mut self) -> (Option<AtlasPage>, Option<ImageTexture<Sampling>>) {
        match self {
            Self::Brushed { mask, image } => (mask.take(), image.take()),
            Self::Program(_) => (None, None),
        }
    }
}

impl<Sampling: ExternalSamplingKey> PassPieces<Sampling> {
    pub(super) fn start_batch(&mut self, mode: BlendMode, reads: Option<PixelRange>) -> BatchId {
        self.batches.push(PassBatch { mode, reads });
        BatchId(self.batches.len() - 1)
    }

    pub(super) fn add(&mut self, batch: BatchId, piece: RunPiece<Sampling>) {
        if !piece.instances.is_empty() {
            self.items.push(PassItem::Piece { batch, piece });
        }
    }

    pub(super) fn add_closed(&mut self, run: GeometryRun<Sampling>) {
        self.items.push(PassItem::Closed(Box::new(run)));
    }

    pub(super) fn plan_runs(
        &mut self,
        extent: PixelExtent,
        scissor: &PixelRange,
        dual_source: DualSource,
        routing: &mut PieceRouting<'_>,
        mut order: impl FnMut(&[(RangeId, Range<u32>)]) -> Result<Range<u32>, GpuDrawError>,
    ) -> Result<Vec<GeometryRun<Sampling>>, GpuDrawError> {
        let Self {
            batches,
            items,
            drawn_boxes,
            sides,
            drawn_pixels,
            planned,
            open_runs,
            runs_by_key,
            axis_shape_runs,
        } = self;
        drawn_boxes.clear();
        for item in items.iter() {
            match item {
                PassItem::Piece { piece, .. } => drawn_boxes.push_drawn(&piece.drawn, extent),
                PassItem::Closed(_) => drawn_boxes.push_empty(),
            }
        }
        let mut planner = RunPlanner {
            extent,
            partition: routing.partition,
            workload: AdjacentWorkload::new(routing.partition, routing.workload.as_deref_mut()),
            drawn_in_the_pass: drawn_boxes.all(),
            sides,
            finest_cell_side: None,
            dual_source,
            runs: planned,
            open_runs,
            runs_by_key,
            axis_shape_runs,
            drawn: drawn_pixels,
        };
        planner.close_runs();
        for (index, item) in items.drain(..).enumerate() {
            match item {
                PassItem::Piece { batch, piece } => {
                    planner.add(batch, &batches[batch.0], piece, drawn_boxes.item(index))?;
                }
                PassItem::Closed(run) => planner.add_closed(run),
            }
        }
        let mut runs = Vec::with_capacity(planned.len());
        for run in planned.drain(..) {
            match run {
                PlannedRun::Closed(run) => runs.push(*run),
                PlannedRun::Open(mut run) => {
                    let route = run.state.route();
                    let shading = run.state.shading();
                    if let Some(workload) = routing.workload.as_deref_mut() {
                        record_run_workload(
                            workload,
                            route,
                            &shading,
                            run.state.promoted_to_axis(),
                            &run.workload_pieces,
                        );
                    }
                    let (mask, image) = run.state.take_textures();
                    if let Some(scissor) = run.scissor(extent, scissor) {
                        let batch = &batches[run.batch.0];
                        let reads = run.pixels_read(batch, extent);
                        runs.push(GeometryRun::Draw(DrawRun {
                            shading,
                            mode: batch.mode,
                            route,
                            instances: order(&run.pieces)?,
                            reads,
                            scissor,
                            mask,
                            image,
                        }));
                    }
                    open_runs.recycle(run);
                }
            }
        }
        batches.clear();
        Ok(runs)
    }
}

impl<Sampling: ExternalSamplingKey> RunPlanner<'_, Sampling> {
    fn add(
        &mut self,
        batch: BatchId,
        of_batch: &PassBatch,
        piece: RunPiece<Sampling>,
        boxes: &[PixelBox],
    ) -> Result<(), GpuDrawError> {
        let route = match piece.blend {
            PieceBlend::Overwrite => BlendRoute::Overwrite,
            PieceBlend::Batch => self.dual_source.route(of_batch.mode, piece.coverage),
        };
        let group = self.partition.group_of(piece.needs);
        let shading = piece.source.shading(group);
        let workload_piece = self
            .workload
            .track(route, &piece.source, piece.needs, boxes, shading);
        let reads_destination = route.reads_destination();
        let at = if reads_destination {
            let key = RunKey {
                route,
                source: piece.source,
                shading,
            };
            if let Some(at) = self.reading_run_to_join(&key, batch, boxes)? {
                at
            } else {
                self.close_runs();
                self.open_exact(key, batch)
            }
        } else if let Some(incoming) =
            AxisShapeRunState::from_piece(&piece.source, group, piece.needs)
        {
            if let Some((at, shape)) = self.joinable_axis_shape_run(route, incoming, boxes)? {
                if let Some(PlannedRun::Open(run)) = self.runs.get_mut(at) {
                    run.state = RunState::AxisShape { route, shape };
                }
                at
            } else {
                self.open_axis_shape(route, incoming, batch)
            }
        } else {
            let key = RunKey {
                route,
                source: piece.source,
                shading,
            };
            if let Some(at) = self.joinable_exact_run(&key, boxes)? {
                at
            } else {
                self.open_exact(key, batch)
            }
        };
        if let Some(PlannedRun::Open(run)) = self.runs.get_mut(at) {
            run.pieces.push((piece.range, piece.instances));
            run.drawn =
                (run.drawn.into_iter().chain(piece.drawn.bounds())).reduce(PixelRect::union);
            if let Some(workload_piece) = workload_piece {
                run.workload_pieces.push(workload_piece);
            }
        }
        for &pixels in boxes {
            self.drawn.add(pixels, at);
        }
        Ok(())
    }

    fn add_closed(&mut self, run: Box<GeometryRun<Sampling>>) {
        self.workload.reset();
        self.runs.push(PlannedRun::Closed(run));
        self.close_runs();
    }

    fn last_open_run_of(&self, key: &RunKey<Sampling>) -> Option<(usize, &OpenRun<Sampling>)> {
        let last = self.runs.len().checked_sub(1)?;
        match &self.runs[last] {
            PlannedRun::Open(run) if run.state.matches_exact(key) => Some((last, run)),
            PlannedRun::Open(_) | PlannedRun::Closed(_) => None,
        }
    }

    fn reading_run_to_join(
        &mut self,
        key: &RunKey<Sampling>,
        batch: BatchId,
        boxes: &[PixelBox],
    ) -> Result<Option<usize>, GpuDrawError> {
        let Some(last) = (self.last_open_run_of(key))
            .filter(|(_, run)| run.batch == batch)
            .map(|(last, _)| last)
        else {
            return Ok(None);
        };
        let drawn_over = self.last_run_over(boxes, RunQueryBounds::at_least(last))? == Some(last);
        Ok((!drawn_over).then_some(last))
    }

    fn candidate_search(&self, candidates: &[usize]) -> Option<CandidateSearch> {
        let (&first, &last) = (candidates.first()?, candidates.last()?);
        Some(match candidates {
            [only] if *only + 1 == self.runs.len() => CandidateSearch::Direct(*only),
            [.., prev, last] if *last + 1 == self.runs.len() => {
                CandidateSearch::Bounded(RunQueryBounds::between(first, *prev))
            }
            _ => CandidateSearch::Bounded(RunQueryBounds::between(first, last)),
        })
    }

    fn joinable_exact_run(
        &mut self,
        key: &RunKey<Sampling>,
        boxes: &[PixelBox],
    ) -> Result<Option<usize>, GpuDrawError> {
        let Some(candidates) = self.runs_by_key.get(key) else {
            return Ok(None);
        };
        if let &RunCandidates::One(only) = candidates {
            if only + 1 == self.runs.len() {
                return Ok(Some(only));
            }
            let bounds = RunQueryBounds::between(only, only);
            return Ok(self.last_run_over(boxes, bounds)?.is_none().then_some(only));
        }
        let bounds = match self.candidate_search(candidates.as_slice()) {
            Some(CandidateSearch::Direct(only)) => return Ok(Some(only)),
            Some(CandidateSearch::Bounded(bounds)) => bounds,
            None => return Ok(None),
        };
        let min_index = self.last_run_over(boxes, bounds)?.unwrap_or(0);
        Ok((self.runs_by_key.get(key))
            .and_then(|candidates| candidates.first_at_or_after(min_index)))
    }

    fn joinable_axis_shape_run(
        &mut self,
        route: BlendRoute,
        incoming: AxisShapeRunState,
        boxes: &[PixelBox],
    ) -> Result<Option<(usize, AxisShapeRunState)>, GpuDrawError> {
        let Some(search) = (self.axis_shape_runs.candidates(route))
            .and_then(|candidates| self.candidate_search(candidates))
        else {
            return Ok(None);
        };
        let bounds = match search {
            CandidateSearch::Direct(only) => {
                return Ok(self
                    .merge_into_run(only, incoming)
                    .map(|merged| (only, merged)));
            }
            CandidateSearch::Bounded(bounds) => bounds,
        };
        let min_index = self.last_run_over(boxes, bounds)?.unwrap_or(0);
        let Some(candidates) = self.axis_shape_runs.candidates(route) else {
            return Ok(None);
        };
        let start = candidates.partition_point(|&idx| idx < min_index);
        Ok(candidates[start..].iter().find_map(|&idx| {
            self.merge_into_run(idx, incoming)
                .map(|merged| (idx, merged))
        }))
    }

    fn merge_into_run(
        &self,
        index: usize,
        incoming: AxisShapeRunState,
    ) -> Option<AxisShapeRunState> {
        let PlannedRun::Open(run) = self.runs.get(index)? else {
            return None;
        };
        run.state.axis_shape()?.merge(incoming, self.partition)
    }

    fn last_run_over(
        &mut self,
        boxes: &[PixelBox],
        bounds: RunQueryBounds,
    ) -> Result<Option<usize>, GpuDrawError> {
        if boxes.is_empty() {
            return Ok(None);
        }
        let finest_cell_side = match self.finest_cell_side {
            Some(side) => side,
            None => *(self.finest_cell_side).insert(finest_cell_side(
                self.drawn_in_the_pass,
                self.extent,
                self.sides,
            )?),
        };
        (self.drawn).last_run_over(boxes, self.extent, finest_cell_side, bounds)
    }

    fn open_exact(&mut self, key: RunKey<Sampling>, batch: BatchId) -> usize {
        let indexable = (!key.route.reads_destination()).then(|| key.clone());
        let at = self.push_open(RunState::Exact(key), batch);
        if let Some(key) = indexable {
            RunCandidates::record_in(self.runs_by_key, key, at);
        }
        at
    }

    fn open_axis_shape(
        &mut self,
        route: BlendRoute,
        shape: AxisShapeRunState,
        batch: BatchId,
    ) -> usize {
        let at = self.push_open(RunState::AxisShape { route, shape }, batch);
        self.axis_shape_runs.record(route, at);
        at
    }

    fn push_open(&mut self, state: RunState<Sampling>, batch: BatchId) -> usize {
        let at = self.runs.len();
        self.runs
            .push(PlannedRun::Open(self.open_runs.take(state, batch)));
        at
    }

    fn close_runs(&mut self) {
        self.runs_by_key.clear();
        self.axis_shape_runs.clear();
        self.drawn.clear();
    }
}

#[cfg(test)]
mod tests;
