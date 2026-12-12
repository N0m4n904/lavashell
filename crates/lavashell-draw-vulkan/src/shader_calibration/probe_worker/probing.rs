// SPDX-License-Identifier: GPL-3.0-only
mod convergence;
mod measuring;
mod sizing;
mod table;

use super::ProbeFailure;
use crate::shader_calibration::probe_scenes::{ProbeScene, ProbeSize};
use convergence::ClearStats;
use lavashell_draw_gpu::CostTable;
use lavashell_draw_shaders::{MenuGroup, MenuGroups, Partition};
use lavashell_enum_values::FlagSet;
use lavashell_enum_values::enum_with_values;
use measuring::MeasuringState;
use sizing::{
    SizingKey, SizingWorkload, effective_target, pop_next_sizing, scaled_duration,
    shrunk_to_budget, step_sizing, within_budget,
};
use std::collections::{HashMap, HashSet, VecDeque};
use std::iter;
use std::mem;
use std::num::TryFromIntError;
use std::time::Duration;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct FrameTiming {
    pub(super) gpu: Duration,
    pub(super) wall: Option<Duration>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(super) enum ProbePair {
    Drawing { group: MenuGroup, class: MenuGroup },
    Switching { group: MenuGroup },
}

enum_with_values! {
    #[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
    enum Side {
        Split,
        Full,
    }

    const ALL;
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct PairFrame {
    pair: ProbePair,
    side: Side,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum FrameKind {
    Clear,
    Pair(PairFrame),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct ProbeFrame {
    kind: FrameKind,
    size: ProbeSize,
}

enum ClearingState {
    Warming,
    Sampling(ClearStats),
}

enum Phase {
    Clearing(ClearingState),
    Warming {
        clear_time: Duration,
        schedule: Vec<PairFrame>,
        next: usize,
        warmed: Vec<(PairFrame, Duration)>,
        last_warm_gpu: Option<Duration>,
    },
    Sizing {
        clear_time: Duration,
        raw_target: Duration,
        sizes: HashMap<SizingKey, (ProbeSize, Duration)>,
        queue: VecDeque<SizingWorkload>,
        active: SizingWorkload,
    },
    Measuring(MeasuringState),
    Done,
}

pub(super) struct Probing {
    clock_floor: Duration,
    gpu_headroom: Option<Duration>,
    phase: Phase,
}

impl ProbePair {
    pub(super) fn every() -> impl Iterator<Item = Self> {
        let split = || (MenuGroup::ALL.into_iter()).filter(|&group| group != MenuGroup::Full);
        let drawing = split().flat_map(move |group| {
            (MenuGroup::ALL.into_iter())
                .filter(move |class| group.group().serves(class.group().features()))
                .map(move |class| Self::Drawing { group, class })
        });
        let only_the_full_group_serves = Self::Drawing {
            group: MenuGroup::Full,
            class: MenuGroup::Full,
        };
        (drawing.chain(iter::once(only_the_full_group_serves)))
            .chain(split().map(|group| Self::Switching { group }))
    }

    const fn scene(self) -> ProbeScene {
        match self {
            Self::Drawing { class, .. } => ProbeScene::Class(class),
            Self::Switching { group } => ProbeScene::Staircase(group),
        }
    }

    fn partition(self, side: Side) -> Partition {
        let group = match self {
            Self::Drawing { group, .. } | Self::Switching { group } => group,
        };
        match side {
            Side::Split => Partition::of(MenuGroups::new([group]), |menu, _needs| {
                Some(u128::from(menu != group))
            }),
            Side::Full => Partition::full(),
        }
    }
}

impl ProbeFrame {
    const fn clear() -> Self {
        Self {
            kind: FrameKind::Clear,
            size: ProbeSize::initial_for(ProbeScene::Clear),
        }
    }

    const fn pair(frame: PairFrame, size: ProbeSize) -> Self {
        Self {
            kind: FrameKind::Pair(frame),
            size,
        }
    }

    pub(super) const fn scene(self) -> ProbeScene {
        match self.kind {
            FrameKind::Clear => ProbeScene::Clear,
            FrameKind::Pair(frame) => frame.pair.scene(),
        }
    }

    pub(super) const fn size(self) -> ProbeSize {
        self.size
    }

    pub(super) fn partition(self) -> Partition {
        match self.kind {
            FrameKind::Clear => Partition::full(),
            FrameKind::Pair(frame) => frame.pair.partition(frame.side),
        }
    }
}

fn warm_up() -> Vec<PairFrame> {
    let mut seen = HashSet::new();
    (ProbePair::every())
        .flat_map(|pair| Side::ALL.map(move |side| PairFrame { pair, side }))
        .filter(|frame| seen.insert(SizingKey::of(*frame)))
        .flat_map(|frame| [frame, frame])
        .collect()
}

fn start_measuring(
    clear_time: Duration,
    target_time: Duration,
    sized: HashMap<SizingKey, (ProbeSize, Duration)>,
) -> Phase {
    Phase::Measuring(MeasuringState::new(clear_time, target_time, sized))
}

impl Probing {
    pub(super) fn clock_floor_ticks() -> Result<u64, TryFromIntError> {
        u64::try_from(10 * (100 / CostTable::COST_SAVINGS_PERCENT))
    }

    pub(super) fn new(clock_floor: Duration) -> Self {
        Self {
            clock_floor: clock_floor.max(Duration::from_nanos(1)),
            gpu_headroom: None,
            phase: Phase::Clearing(ClearingState::Warming),
        }
    }

    pub(super) fn observe_gpu_headroom(&mut self, gpu_headroom: Option<Duration>) {
        let Some(headroom) = gpu_headroom else {
            return;
        };
        self.gpu_headroom = Some(headroom);
        self.enforce_budget();
    }

    fn submission_budget(&self) -> Option<Duration> {
        self.gpu_headroom
            .filter(|&headroom| headroom >= self.clock_floor)
    }

    fn enforce_budget(&mut self) {
        let Some(limit) = self.submission_budget() else {
            return;
        };
        match &mut self.phase {
            Phase::Sizing {
                clear_time,
                raw_target,
                sizes,
                queue,
                active,
            } => {
                for (&key, (size, gpu)) in sizes.iter_mut() {
                    if *gpu > limit {
                        let scene = key.scene();
                        let shrunk = shrunk_to_budget(scene, *size, *gpu, limit);
                        *gpu = scaled_duration(scene, *size, shrunk, *gpu);
                        *size = shrunk;
                    }
                }
                let budget = Some(limit);
                let target = effective_target(*raw_target, budget);
                let active_fits = active.peak_time <= limit
                    && active.peak_time < target
                    && within_budget(
                        active.scene,
                        active.peak_size,
                        active.current_size,
                        active.peak_time,
                        budget,
                    );
                if active_fits {
                    return;
                }
                if !active.peak_time.is_zero() {
                    let safe =
                        shrunk_to_budget(active.scene, active.peak_size, active.peak_time, limit);
                    let safe_gpu =
                        scaled_duration(active.scene, active.peak_size, safe, active.peak_time);
                    sizes.extend([(active.key, (safe, safe_gpu))]);
                }
                if let Some(next_workload) = pop_next_sizing(queue, *raw_target, budget) {
                    *active = next_workload;
                } else {
                    let clear_time = *clear_time;
                    let sizes = mem::take(sizes);
                    self.phase = start_measuring(clear_time, target, sizes);
                }
            }
            Phase::Measuring(measuring) => measuring.enforce_budget(limit),
            Phase::Clearing(_) | Phase::Warming { .. } | Phase::Done => {}
        }
    }

    pub(super) fn next_frame(&self) -> Option<ProbeFrame> {
        if self
            .gpu_headroom
            .is_some_and(|limit| limit < self.clock_floor)
        {
            return None;
        }
        let budget = self.submission_budget();
        match &self.phase {
            Phase::Clearing(_) => Some(ProbeFrame::clear()),
            Phase::Warming {
                clear_time,
                schedule,
                next,
                last_warm_gpu,
                ..
            } => {
                let needed = (*clear_time)
                    .max(last_warm_gpu.unwrap_or(Duration::ZERO))
                    .max(self.clock_floor);
                if budget.is_some_and(|limit| limit < needed) {
                    return None;
                }
                schedule.get(*next).copied().map(|frame| {
                    ProbeFrame::pair(frame, ProbeSize::initial_for(frame.pair.scene()))
                })
            }
            Phase::Sizing { active, .. } => {
                if budget.is_some_and(|limit| {
                    active.peak_time > limit
                        || !within_budget(
                            active.scene,
                            active.peak_size,
                            active.current_size,
                            active.peak_time,
                            Some(limit),
                        )
                }) {
                    return None;
                }
                Some(ProbeFrame::pair(active.representative, active.current_size))
            }
            Phase::Measuring(measuring) => measuring.next_frame(budget),
            Phase::Done => None,
        }
    }

    pub(super) fn record(
        &mut self,
        timing: FrameTiming,
    ) -> Result<Option<CostTable>, ProbeFailure> {
        let budget = self.submission_budget();
        match &mut self.phase {
            Phase::Clearing(clearing) => {
                match clearing {
                    ClearingState::Warming => {
                        *clearing = ClearingState::Sampling(ClearStats::default());
                    }
                    ClearingState::Sampling(stats) => {
                        stats.record(timing.gpu);
                        if stats.is_converged(self.clock_floor) {
                            let min_nanos =
                                stats.min_nanos().ok_or(ProbeFailure::MissingSamples)?;
                            let clear_time = Duration::from_nanos(u64::try_from(min_nanos)?);
                            self.phase = Phase::Warming {
                                clear_time,
                                schedule: warm_up(),
                                next: 0,
                                warmed: Vec::new(),
                                last_warm_gpu: None,
                            };
                        }
                    }
                }
                Ok(None)
            }
            Phase::Warming {
                clear_time,
                schedule,
                next,
                warmed,
                last_warm_gpu,
            } => {
                let Some(&frame) = schedule.get(*next) else {
                    return Ok(None);
                };
                *next += 1;
                match warmed.last_mut() {
                    Some((last, best)) if *last == frame => {
                        *best = (*best).min(timing.gpu);
                        *last_warm_gpu = Some(*best);
                    }
                    _ => warmed.push((frame, timing.gpu)),
                }
                if *next == schedule.len() {
                    let clear_time = *clear_time;
                    let warmed = mem::take(warmed);
                    self.finish_warming(clear_time, &warmed);
                }
                Ok(None)
            }
            Phase::Sizing {
                clear_time,
                raw_target,
                sizes,
                queue,
                active,
            } => {
                if let Some((chosen, chosen_gpu)) =
                    step_sizing(active, timing, *raw_target, budget)?
                {
                    sizes.extend([(active.key, (chosen, chosen_gpu))]);
                    if let Some(next_workload) = pop_next_sizing(queue, *raw_target, budget) {
                        *active = next_workload;
                    } else {
                        let clear_time = *clear_time;
                        let target = effective_target(*raw_target, budget);
                        let sizes = mem::take(sizes);
                        self.phase = start_measuring(clear_time, target, sizes);
                    }
                }
                Ok(None)
            }
            Phase::Measuring(measuring) => {
                let table = measuring.record(timing, budget)?;
                if table.is_some() {
                    self.phase = Phase::Done;
                }
                Ok(table)
            }
            Phase::Done => Ok(None),
        }
    }

    fn finish_warming(&mut self, clear_time: Duration, warmed: &[(PairFrame, Duration)]) {
        let raw_target = clear_time.saturating_mul(2).max(self.clock_floor);
        let budget = self.submission_budget();
        let target_time = effective_target(raw_target, budget);
        let mut sizes = HashMap::new();
        let mut queue = VecDeque::new();
        for &(representative, warm_time) in warmed {
            let key = SizingKey::of(representative);
            let scene = representative.pair.scene();
            let initial = ProbeSize::initial_for(scene);
            sizes.extend([(key, (initial, warm_time))]);
            if warm_time < target_time
                && let Some(next_size) = initial.grown()
                && within_budget(scene, initial, next_size, warm_time, budget)
            {
                queue.push_back(SizingWorkload {
                    key,
                    scene,
                    representative,
                    current_size: next_size,
                    peak_size: initial,
                    peak_time: warm_time,
                    rechecking: false,
                });
            }
        }
        self.phase = match queue.pop_front() {
            Some(active) => Phase::Sizing {
                clear_time,
                raw_target,
                sizes,
                queue,
                active,
            },
            None => start_measuring(clear_time, target_time, sizes),
        };
    }
}

#[cfg(test)]
mod tests;
