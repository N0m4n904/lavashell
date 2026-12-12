// SPDX-License-Identifier: GPL-3.0-only
use super::convergence::{ClearStats, QuadStats};
use super::sizing::{SizingKey, scaled_duration, shrunk_to_budget, work_of};
use super::table::build_cost_table;
use super::{FrameTiming, PairFrame, ProbeFailure, ProbeFrame, ProbePair, Side};
use crate::shader_calibration::probe_scenes::ProbeSize;
use lavashell_draw_gpu::CostTable;
use std::collections::HashMap;
use std::time::Duration;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum MeasureStep {
    Clear,
    Pair(PairFrame),
}

pub(super) struct MeasuringState {
    clear_time: Duration,
    target_time: Duration,
    sizes: HashMap<SizingKey, ProbeSize>,
    last_gpu: HashMap<SizingKey, Duration>,
    schedule: Vec<MeasureStep>,
    next: usize,
    clear_stats: ClearStats,
    stats: HashMap<ProbePair, QuadStats>,
}

pub(super) fn round_schedule(
    include_clear: bool,
    pairs: impl IntoIterator<Item = ProbePair>,
) -> Vec<MeasureStep> {
    let clear = include_clear.then_some(MeasureStep::Clear).into_iter();
    let quads = (pairs.into_iter()).flat_map(|pair| {
        [Side::Split, Side::Full, Side::Full, Side::Split]
            .map(|side| MeasureStep::Pair(PairFrame { pair, side }))
    });
    clear.chain(quads).collect()
}

fn pair_uses_key(pair: ProbePair, key: SizingKey) -> bool {
    Side::ALL
        .into_iter()
        .any(|side| SizingKey::of(PairFrame { pair, side }) == key)
}

impl MeasuringState {
    pub(super) fn new(
        clear_time: Duration,
        target_time: Duration,
        measured: HashMap<SizingKey, (ProbeSize, Duration)>,
    ) -> Self {
        let mut sizes = HashMap::with_capacity(measured.len());
        let mut last_gpu = HashMap::with_capacity(measured.len());
        for (key, (size, gpu)) in measured {
            sizes.extend([(key, size)]);
            last_gpu.extend([(key, gpu)]);
        }
        Self {
            clear_time,
            target_time,
            sizes,
            last_gpu,
            schedule: round_schedule(true, ProbePair::every()),
            next: 0,
            clear_stats: ClearStats::default(),
            stats: HashMap::new(),
        }
    }

    pub(super) fn next_frame(&self, budget: Option<Duration>) -> Option<ProbeFrame> {
        match self.schedule.get(self.next).copied()? {
            MeasureStep::Clear => {
                if budget.is_some_and(|limit| self.clear_time > limit) {
                    return None;
                }
                Some(ProbeFrame::clear())
            }
            MeasureStep::Pair(frame) => {
                let key = SizingKey::of(frame);
                if budget.is_some_and(|limit| {
                    self.last_gpu
                        .get(&key)
                        .is_some_and(|&expected| expected > limit)
                }) {
                    return None;
                }
                let size = self.sizes.get(&key).copied()?;
                Some(ProbeFrame::pair(frame, size))
            }
        }
    }

    fn shrink_key(
        &mut self,
        key: SizingKey,
        new_size: ProbeSize,
        scaled_gpu: Duration,
        active_pair: Option<ProbePair>,
    ) {
        self.sizes.extend([(key, new_size)]);
        self.last_gpu.extend([(key, scaled_gpu)]);
        self.stats.retain(|&pair, _| !pair_uses_key(pair, key));
        if let Some(pair) = active_pair
            && pair_uses_key(pair, key)
        {
            while matches!(
                self.schedule.get(self.next),
                Some(MeasureStep::Pair(next_frame)) if next_frame.pair == pair
            ) {
                self.next += 1;
            }
        }
    }

    pub(super) fn enforce_budget(&mut self, budget: Duration) {
        let over_budget: Vec<_> = (self.sizes.iter())
            .filter_map(|(&key, &size)| {
                let gpu = self.last_gpu.get(&key).copied()?;
                let scene = key.scene();
                (gpu > budget && size.shrunk(scene).is_some()).then_some((key, size, gpu))
            })
            .collect();
        if over_budget.is_empty() {
            return;
        }
        let in_progress_pair = self.next.checked_sub(1).and_then(|prev_index| {
            match (self.schedule.get(prev_index), self.schedule.get(self.next)) {
                (Some(MeasureStep::Pair(prev)), Some(MeasureStep::Pair(next)))
                    if prev.pair == next.pair =>
                {
                    Some(prev.pair)
                }
                _ => None,
            }
        });
        for (key, size, gpu) in over_budget {
            let scene = key.scene();
            let new_size = shrunk_to_budget(scene, size, gpu, budget);
            let scaled_gpu = scaled_duration(scene, size, new_size, gpu);
            self.shrink_key(key, new_size, scaled_gpu, in_progress_pair);
        }
        if self.next == self.schedule.len() {
            let needs_clear = !self.clear_stats.is_converged(self.target_time);
            self.schedule = round_schedule(needs_clear, self.unconverged_pairs());
            self.next = 0;
        }
    }

    fn unconverged_pairs(&self) -> Vec<ProbePair> {
        let clear_nanos = self.clear_stats.median_nanos().unwrap_or(0);
        ProbePair::every()
            .filter(|&pair| {
                let split_key = SizingKey::of(PairFrame {
                    pair,
                    side: Side::Split,
                });
                let full_key = SizingKey::of(PairFrame {
                    pair,
                    side: Side::Full,
                });
                let Some((split_size, full_size)) =
                    (self.sizes.get(&split_key).copied()).zip(self.sizes.get(&full_key).copied())
                else {
                    return true;
                };
                let scene = pair.scene();
                let split_work = work_of(scene, split_size);
                let full_work = work_of(scene, full_size);
                !self
                    .stats
                    .get(&pair)
                    .is_some_and(|stats| stats.is_converged(split_work, full_work, clear_nanos))
            })
            .collect()
    }

    pub(super) fn record(
        &mut self,
        timing: FrameTiming,
        budget: Option<Duration>,
    ) -> Result<Option<CostTable>, ProbeFailure> {
        let Some(&step) = self.schedule.get(self.next) else {
            return Ok(None);
        };
        self.next += 1;
        match step {
            MeasureStep::Clear => self.clear_stats.record(timing.gpu),
            MeasureStep::Pair(frame) => {
                if timing.gpu.is_zero() {
                    return Err(ProbeFailure::ZeroFrameTime);
                }
                let key = SizingKey::of(frame);
                let scene = frame.pair.scene();
                let current_size = self
                    .sizes
                    .get(&key)
                    .copied()
                    .ok_or(ProbeFailure::MissingSamples)?;
                if let Some(limit) = budget
                    && timing.gpu > limit
                    && current_size.shrunk(scene).is_some()
                {
                    let new_size = shrunk_to_budget(scene, current_size, timing.gpu, limit);
                    let scaled_gpu = scaled_duration(scene, current_size, new_size, timing.gpu);
                    self.shrink_key(key, new_size, scaled_gpu, Some(frame.pair));
                } else {
                    if current_size.shrunk(scene).is_none() {
                        let expected = self.last_gpu.entry(key).or_insert(timing.gpu);
                        *expected = (*expected).min(timing.gpu);
                    } else {
                        self.last_gpu.extend([(key, timing.gpu)]);
                    }
                    self.stats
                        .entry(frame.pair)
                        .or_default()
                        .record(frame.side, timing.gpu);
                }
            }
        }
        if self.next == self.schedule.len() {
            let needs_clear = !self.clear_stats.is_converged(self.target_time);
            let unconverged = self.unconverged_pairs();
            if !needs_clear && unconverged.is_empty() {
                return build_cost_table(&self.sizes, &self.clear_stats, &self.stats).map(Some);
            }
            self.schedule = round_schedule(needs_clear, unconverged);
            self.next = 0;
        }
        Ok(None)
    }
}
