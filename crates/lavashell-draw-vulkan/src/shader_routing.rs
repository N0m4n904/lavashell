// SPDX-License-Identifier: GPL-3.0-only
mod probe_link;

use crate::drawn_pipelines::DrawnPipelinesStore;
use crate::pipeline_compiler::AsyncCompiler;
use crate::pipelines::{PipelineKey, Pipelines, TargetFormat};
use crate::shader_calibration::{CalibrationStore, ProbeReply, ProbeRequest, StoredCalibration};
use lavashell_draw_gpu::{CostTable, PieceRouting, WorkloadTracker};
use lavashell_draw_shaders::Partition;
use lavashell_vulkan::ShaderProbes;
use probe_link::ProbeLink;
use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::time::Duration;

const FRAMES_BETWEEN_EVALUATIONS: u32 = 120;
const PACE_SAMPLES: usize = 3;

pub(crate) struct ShaderRouting {
    partition: Arc<Partition>,
    compiler: Option<AsyncCompiler>,
    calibration: Option<Calibration>,
    drawn_pipelines: Option<DrawnPipelinesStore>,
}

struct Calibration {
    store: CalibrationStore,
    state: CalibrationState,
    workloads: HashMap<TargetFormat, WorkloadTracker>,
    app_frame_pace: AppFramePace,
    frames_since_evaluation: u32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ProbeHeadroom {
    Untimed,
    Waiting,
    Available(Duration),
    Saturated,
}

#[derive(Default)]
struct RecentDurations {
    samples: [Option<Duration>; PACE_SAMPLES],
    next: usize,
}

#[derive(Default)]
struct AppFramePace {
    recent_gpu: RecentDurations,
    recent_intervals: RecentDurations,
}

enum CalibrationState {
    BeforeAFinishedFrame,
    Probing(ProbeLink),
    Calibrated {
        link: Option<ProbeLink>,
        costs: CostTable,
        pending_prebuild: Option<HashSet<PipelineKey>>,
    },
}

#[derive(Clone, Copy)]
struct FrameProgress {
    evaluates: bool,
    finished_a_frame: bool,
    refresh_cycle: Option<Duration>,
    has_timestamps: bool,
}

#[derive(Clone, Copy)]
pub(crate) struct SubmittedFrame<'a> {
    pub(crate) finished_a_frame: bool,
    pub(crate) app_frame_gpu: &'a [Duration],
    pub(crate) frame_interval: Option<Duration>,
    pub(crate) refresh_cycle: Option<Duration>,
    pub(crate) has_timestamps: bool,
}

impl RecentDurations {
    fn push(&mut self, duration: Duration) {
        if duration.is_zero() {
            return;
        }
        self.samples[self.next] = Some(duration);
        self.next = (self.next + 1) % self.samples.len();
    }

    fn min(&self) -> Option<Duration> {
        self.samples.into_iter().flatten().min()
    }

    fn max(&self) -> Option<Duration> {
        self.samples.into_iter().flatten().max()
    }

    const fn clear(&mut self) {
        self.samples = [None; PACE_SAMPLES];
        self.next = 0;
    }
}

impl AppFramePace {
    fn record(&mut self, samples: &[Duration], frame_interval: Option<Duration>) {
        for &duration in samples {
            self.recent_gpu.push(duration);
        }
        if let Some(interval) = frame_interval {
            self.recent_intervals.push(interval);
        }
    }

    fn headroom(&self, has_timestamps: bool, refresh_cycle: Option<Duration>) -> ProbeHeadroom {
        if !has_timestamps {
            return ProbeHeadroom::Untimed;
        }
        let (Some(gpu), Some(min_interval)) = (self.recent_gpu.max(), self.recent_intervals.min())
        else {
            return ProbeHeadroom::Waiting;
        };
        let interval = match refresh_cycle.filter(|duration| !duration.is_zero()) {
            Some(refresh) => min_interval.min(refresh),
            None => min_interval,
        };
        let slack = interval.saturating_sub(gpu);
        let headroom = slack / 2;
        if slack < gpu || headroom.is_zero() {
            ProbeHeadroom::Saturated
        } else {
            ProbeHeadroom::Available(headroom)
        }
    }

    const fn clear(&mut self) {
        self.recent_gpu.clear();
        self.recent_intervals.clear();
    }
}

impl ShaderRouting {
    pub(crate) const fn fixed(partition: Arc<Partition>) -> Self {
        Self {
            partition,
            compiler: None,
            calibration: None,
            drawn_pipelines: None,
        }
    }

    pub(crate) fn asynchronous(partition: Arc<Partition>) -> Self {
        Self {
            partition,
            compiler: Some(AsyncCompiler::new()),
            calibration: None,
            drawn_pipelines: None,
        }
    }

    pub(crate) fn calibrating(
        store: CalibrationStore,
        stored: Option<&[u8]>,
        probes: ShaderProbes,
    ) -> Self {
        let restored = store.restore(stored);
        let partition = Arc::new((restored.as_ref()).map_or_else(
            Partition::specialized,
            |StoredCalibration { costs, members }| costs.partition(*members),
        ));
        let calibration = match (restored, probes) {
            (_, ShaderProbes::Forbidden) => None,
            (Some(StoredCalibration { costs, .. }), ShaderProbes::Allowed) => Some(Calibration {
                store,
                state: CalibrationState::Calibrated {
                    link: None,
                    costs,
                    pending_prebuild: None,
                },
                workloads: HashMap::new(),
                app_frame_pace: AppFramePace::default(),
                frames_since_evaluation: 0,
            }),
            (None, ShaderProbes::Allowed) => Some(Calibration {
                store,
                state: CalibrationState::BeforeAFinishedFrame,
                workloads: HashMap::new(),
                app_frame_pace: AppFramePace::default(),
                frames_since_evaluation: 0,
            }),
        };
        Self {
            partition,
            compiler: Some(AsyncCompiler::new()),
            calibration,
            drawn_pipelines: None,
        }
    }

    pub(crate) fn with_drawn_pipelines(
        mut self,
        mut store: DrawnPipelinesStore,
        pipelines: &Pipelines,
    ) -> Self {
        store.retain_supported(&self.partition, pipelines);
        self.drawn_pipelines = Some(store);
        self
    }

    pub(crate) const fn compiles_asynchronously(&self) -> bool {
        self.compiler.is_some()
    }

    pub(crate) const fn observes_app_frame_gpu(&self) -> bool {
        match &self.calibration {
            Some(calibration) => matches!(
                calibration.state,
                CalibrationState::BeforeAFinishedFrame | CalibrationState::Probing(_)
            ),
            None => false,
        }
    }

    pub(crate) fn route_by(&mut self, partition: Arc<Partition>) {
        self.partition = partition;
        if let Some(store) = &mut self.drawn_pipelines {
            store.retain_for_partition(&self.partition);
        }
    }

    pub(crate) fn pieces(&mut self, target_format: TargetFormat) -> PieceRouting<'_> {
        let workload = (self.calibration.as_mut())
            .map(|calibration| calibration.workloads.entry(target_format).or_default());
        PieceRouting {
            partition: &self.partition,
            workload,
        }
    }

    pub(crate) fn start_frame(&mut self, pipelines: &mut Pipelines) {
        self.compiler =
            (self.compiler.take()).and_then(|compiler| compiler.adopt_replies(pipelines));
        let previous_members = self.partition.members();
        self.calibration = (self.calibration.take())
            .and_then(|calibration| calibration.take_replies(pipelines, &mut self.partition));
        if self.partition.members() != previous_members
            && let Some(store) = &mut self.drawn_pipelines
        {
            store.retain_for_partition(&self.partition);
        }
    }

    pub(crate) fn record_drawn(&mut self, pipelines: &Pipelines, keys: &[PipelineKey]) {
        self.compiler = (self.compiler.take()).and_then(|compiler| compiler.mark_built(keys));
        if let Some(store) = &mut self.drawn_pipelines {
            store.record(keys, &self.partition, pipelines);
        }
    }

    pub(crate) fn request_compile(&mut self, pipelines: &Pipelines, keys: Vec<PipelineKey>) {
        let pending_prebuild = (self.calibration.as_ref()).and_then(Calibration::pending_prebuild);
        let keys = match pending_prebuild {
            Some(pending) => keys
                .into_iter()
                .filter(|key| !pending.contains(key))
                .collect(),
            None => keys,
        };
        self.compiler =
            (self.compiler.take()).and_then(|compiler| compiler.request(pipelines, keys));
    }

    pub(crate) fn frame_submitted(&mut self, pipelines: &Pipelines, submitted: SubmittedFrame<'_>) {
        if let Some(keys) = self
            .drawn_pipelines
            .as_mut()
            .map(|store| store.take_pending_prebuild(pipelines))
            .filter(|keys| !keys.is_empty())
        {
            self.compiler =
                (self.compiler.take()).and_then(|compiler| compiler.prebuild(pipelines, keys));
        }
        let compiler = self.compiler.as_ref();
        self.calibration = (self.calibration.take()).and_then(|calibration| {
            calibration.request(pipelines, &self.partition, compiler, submitted)
        });
    }
}

impl Calibration {
    const fn pending_prebuild(&self) -> Option<&HashSet<PipelineKey>> {
        match &self.state {
            CalibrationState::Calibrated {
                pending_prebuild, ..
            } => pending_prebuild.as_ref(),
            CalibrationState::BeforeAFinishedFrame | CalibrationState::Probing(_) => None,
        }
    }

    fn take_replies(
        mut self,
        pipelines: &mut Pipelines,
        partition: &mut Arc<Partition>,
    ) -> Option<Self> {
        let (state, changed) = self.state.take_replies(pipelines, partition)?;
        if let CalibrationState::Calibrated { costs, .. } = &state {
            self.app_frame_pace.clear();
            if changed {
                self.store.publish(costs, partition);
            }
        }
        Some(Self { state, ..self })
    }

    fn request(
        mut self,
        pipelines: &Pipelines,
        partition: &Partition,
        compiler: Option<&AsyncCompiler>,
        submitted: SubmittedFrame<'_>,
    ) -> Option<Self> {
        if matches!(
            self.state,
            CalibrationState::BeforeAFinishedFrame | CalibrationState::Probing(_)
        ) {
            self.app_frame_pace
                .record(submitted.app_frame_gpu, submitted.frame_interval);
        }
        self.frames_since_evaluation += 1;
        let evaluates = self.frames_since_evaluation >= FRAMES_BETWEEN_EVALUATIONS;
        let progress = FrameProgress {
            evaluates,
            finished_a_frame: submitted.finished_a_frame,
            refresh_cycle: submitted.refresh_cycle,
            has_timestamps: submitted.has_timestamps,
        };
        let state = (self.state).request(
            pipelines,
            partition,
            &self.workloads,
            compiler,
            progress,
            &self.app_frame_pace,
        )?;
        if evaluates {
            self.frames_since_evaluation = 0;
            for tracker in self.workloads.values_mut() {
                tracker.restart();
            }
        }
        Some(Self { state, ..self })
    }
}

impl CalibrationState {
    fn take_replies(
        self,
        pipelines: &mut Pipelines,
        partition: &mut Arc<Partition>,
    ) -> Option<(Self, bool)> {
        let (mut link, mut costs, mut pending_prebuild) = match self {
            Self::BeforeAFinishedFrame | Self::Calibrated { link: None, .. } => {
                return Some((self, false));
            }
            Self::Probing(link) => (link, None, None),
            Self::Calibrated {
                link: Some(link),
                costs,
                pending_prebuild,
            } => (link, Some(costs), pending_prebuild),
        };
        let Ok(replies) = link.replies.take_arrived() else {
            link.stop();
            return None;
        };
        let changed = !replies.is_empty();
        for reply in replies {
            match reply {
                ProbeReply::Calibrated(measured) => {
                    link.keep_built_pipelines();
                    costs = Some(measured);
                }
                ProbeReply::Prebuilt {
                    partition: cheaper,
                    pipelines: prebuilt,
                } => {
                    link.keep_built_pipelines();
                    pipelines.adopt(prebuilt);
                    *partition = cheaper;
                    pending_prebuild = None;
                }
            }
        }
        let state = match costs {
            Some(costs) => Self::Calibrated {
                link: Some(link),
                costs,
                pending_prebuild,
            },
            None => Self::Probing(link),
        };
        Some((state, changed))
    }

    fn tick_or_wait(
        link: ProbeLink,
        compiling: bool,
        app_frame_pace: &AppFramePace,
        progress: FrameProgress,
    ) -> Option<Self> {
        if compiling {
            return Some(Self::Probing(link));
        }
        let gpu_headroom =
            match app_frame_pace.headroom(progress.has_timestamps, progress.refresh_cycle) {
                ProbeHeadroom::Untimed => None,
                ProbeHeadroom::Available(headroom) => Some(headroom),
                ProbeHeadroom::Waiting | ProbeHeadroom::Saturated => {
                    return Some(Self::Probing(link));
                }
            };
        link.send(ProbeRequest::Tick { gpu_headroom }, Self::Probing)
    }

    fn request(
        self,
        pipelines: &Pipelines,
        partition: &Partition,
        workloads: &HashMap<TargetFormat, WorkloadTracker>,
        compiler: Option<&AsyncCompiler>,
        progress: FrameProgress,
        app_frame_pace: &AppFramePace,
    ) -> Option<Self> {
        let compiling = compiler.is_some_and(AsyncCompiler::has_in_flight);
        match self {
            Self::BeforeAFinishedFrame if progress.finished_a_frame => {
                let link = ProbeLink::start(pipelines)?;
                Self::tick_or_wait(link, compiling, app_frame_pace, progress)
            }
            Self::Probing(link) => Self::tick_or_wait(link, compiling, app_frame_pace, progress),
            Self::Calibrated {
                link,
                costs,
                pending_prebuild: None,
            } if progress.evaluates => {
                let mut combined = WorkloadTracker::default();
                for workload in workloads.values() {
                    combined.merge_counts(workload);
                }
                let Some(cheaper) = costs.cheaper_partition(partition, &combined) else {
                    return Some(Self::Calibrated {
                        link,
                        costs,
                        pending_prebuild: None,
                    });
                };
                let mut seen = HashSet::new();
                let keys: Vec<PipelineKey> = (workloads.iter())
                    .flat_map(|(&format, workload)| {
                        let cheaper = &cheaper;
                        workload.drawn().map(move |drawn| {
                            let group = cheaper.group_of(drawn.needs);
                            PipelineKey::Draw(drawn.brushing, drawn.route, group, format)
                        })
                    })
                    .filter(|key| {
                        !pipelines.is_built(*key)
                            && !compiler.is_some_and(|pending| pending.is_in_flight(*key))
                            && seen.insert(*key)
                    })
                    .collect();
                let prebuild = ProbeRequest::Prebuild {
                    partition: Arc::new(cheaper),
                    keys,
                };
                let link = link.or_else(|| ProbeLink::start(pipelines))?;
                link.send(prebuild, |link| Self::Calibrated {
                    link: Some(link),
                    costs,
                    pending_prebuild: Some(seen),
                })
            }
            Self::BeforeAFinishedFrame | Self::Calibrated { .. } => Some(self),
        }
    }
}

#[cfg(test)]
mod tests;
