// SPDX-License-Identifier: GPL-3.0-only
use crate::scene_pipeline::BuiltSurface;
use crate::scheduler::FrameKind;
use lavashell_core::frame::FrameTime;
use lavashell_core::surface::SurfaceId;
use std::collections::BTreeMap;
use std::mem;
use std::sync::Arc;
use std::time::Duration;

#[derive(Clone, Copy)]
pub(super) enum PrepareKind {
    Compose,
    Slots,
}

impl PrepareKind {
    pub(super) const fn frame_kind(self) -> FrameKind {
        match self {
            Self::Compose => FrameKind::Compose,
            Self::Slots => FrameKind::Slots,
        }
    }
}

#[derive(Default)]
pub(super) struct StartedSurfaceFrames {
    pub(super) render: Option<FrameTime>,
    pub(super) prepare: Option<(PrepareKind, FrameTime)>,
}

#[derive(Default)]
pub(super) struct FramePacing {
    started_frames: BTreeMap<SurfaceId, StartedSurfaceFrames>,
    state_commits: BTreeMap<SurfaceId, Arc<BuiltSurface>>,
    scene_deadline: Option<Duration>,
    scheduler_wake: Option<Duration>,
    last_tick: Option<Duration>,
}

impl FramePacing {
    pub(super) fn start_frame(&mut self, surface: SurfaceId, kind: FrameKind, time: FrameTime) {
        let entry = self.started_frames.entry(surface).or_default();
        match kind {
            FrameKind::Render => entry.render = Some(time),
            FrameKind::Compose => entry.prepare = Some((PrepareKind::Compose, time)),
            FrameKind::Slots => entry.prepare = Some((PrepareKind::Slots, time)),
        }
    }

    pub(super) fn commit_state(&mut self, surface: SurfaceId, built: Arc<BuiltSurface>) {
        let _older_commit_is_superseded = self.state_commits.insert(surface, built);
    }

    pub(super) fn set_scene_deadline(&mut self, deadline: Option<Duration>) {
        self.scene_deadline = deadline;
    }

    pub(super) fn set_scheduler_wake(&mut self, wake: Option<Duration>) {
        self.scheduler_wake = wake;
    }

    pub(super) fn take_started_frames(&mut self) -> BTreeMap<SurfaceId, StartedSurfaceFrames> {
        mem::take(&mut self.started_frames)
    }

    pub(super) fn take_state_commits(&mut self) -> BTreeMap<SurfaceId, Arc<BuiltSurface>> {
        mem::take(&mut self.state_commits)
    }

    pub(super) fn scene_due(&self, now: Duration) -> bool {
        (self.scene_deadline).is_some_and(|deadline| deadline <= now)
    }

    pub(super) fn tick(&mut self, now: Duration) -> Duration {
        (self.last_tick.replace(now)).map_or(Duration::ZERO, |last| now.saturating_sub(last))
    }

    pub(super) fn forget(&mut self, surface: SurfaceId) {
        let _undrawn_frame = self.started_frames.remove(&surface);
        let _uncommitted_state = self.state_commits.remove(&surface);
    }

    pub(super) fn take_deadline(&mut self, now: Duration) -> Option<Duration> {
        let scene = self.scene_deadline.filter(|&deadline| deadline > now);
        let wake = self.scheduler_wake;
        if wake.is_some_and(|wake| wake <= now) {
            self.scheduler_wake = None;
        }
        scene.into_iter().chain(wake).min()
    }
}
