// SPDX-License-Identifier: GPL-3.0-only
use lavashell_core::frame::{PresentationFlags, ThreadCpuClockError};
use lavashell_core::prelude::{FrameTime, ScaledViewport};
use lavashell_core::surface::SurfaceState;
use lavashell_error_chain::next_step::NamesNextStep;
use std::time::Duration;

#[derive(Clone, Copy, Debug)]
pub struct PresentationFeedback {
    pub frame: FrameTime,
    pub time: Duration,
    pub refresh: Option<Duration>,
    pub flags: PresentationFlags,
}

#[derive(Clone, Copy, Debug)]
pub struct PresentFrame<'a> {
    pub time: FrameTime,
    pub scaled_viewport: ScaledViewport,
    pub present_at: Option<Duration>,
    pub state: &'a SurfaceState,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[must_use]
pub enum CommitOutcome {
    Committed,
    AwaitsFrame,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum FrameOutcome {
    Shown,
    Pending,
    EmptySurface,
    Stale,
    RejectedScene,
}

pub trait SurfaceControl: Send + 'static {
    type Error: std::error::Error + NamesNextStep + Send + Sync + 'static;
    type Message: Send;

    fn receive(&mut self, message: Self::Message);

    fn presentation_time(&self, _frame: &FrameTime) -> Option<Duration> {
        None
    }

    fn tracks_presentation(&self) -> bool {
        false
    }

    fn presented(&mut self, _feedback: PresentationFeedback) {}

    fn prepare(&mut self, _frame: &PresentFrame) -> Result<(), Self::Error> {
        Ok(())
    }

    fn before_present(&mut self, _frame: &PresentFrame) {}

    fn after_present(&mut self, _outcome: FrameOutcome) {}

    fn measured(&mut self, _render_cpu: Result<Duration, ThreadCpuClockError>) {}

    fn commit_state(&mut self, _state: &SurfaceState) -> Result<CommitOutcome, Self::Error> {
        Ok(CommitOutcome::Committed)
    }
}
