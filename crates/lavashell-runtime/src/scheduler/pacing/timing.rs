// SPDX-License-Identifier: GPL-3.0-only
use lavashell_core::frame::FrameTime;
use lavashell_platform::DisplayFrameTiming;
use std::time::Duration;

const PENDING_RETRY_WITHOUT_REFRESH: Duration = Duration::from_millis(16);

#[derive(Clone, Copy, Debug)]
pub(super) enum DisplayAnchor {
    DisplayFrame { output_refresh: Option<Duration> },
    Presented { refresh: Option<Duration> },
}

impl Default for DisplayAnchor {
    fn default() -> Self {
        Self::DisplayFrame {
            output_refresh: None,
        }
    }
}

impl DisplayAnchor {
    pub(super) fn refresh(self) -> Option<Duration> {
        match self {
            Self::DisplayFrame { output_refresh } => output_refresh,
            Self::Presented { refresh } => refresh,
        }
    }
}

pub(super) fn display_frame_lead(
    timing: DisplayFrameTiming,
    refresh: Option<Duration>,
) -> Duration {
    let Some((expected, refresh)) = timing
        .expected_presentation
        .zip(refresh.filter(|interval| !interval.is_zero()))
    else {
        return Duration::ZERO;
    };
    expected
        .saturating_sub(timing.frame_time)
        .saturating_sub(refresh)
}

pub(super) fn display_frame_anchor(
    timing: DisplayFrameTiming,
    refresh: Option<Duration>,
    now: Duration,
) -> Duration {
    let Some((expected, refresh)) = timing
        .expected_presentation
        .zip(refresh.filter(|interval| !interval.is_zero()))
    else {
        return timing.frame_time;
    };
    if expected <= now {
        return expected;
    }
    let cycles = expected
        .saturating_sub(now)
        .as_nanos()
        .div_ceil(refresh.as_nanos());
    u32::try_from(cycles)
        .ok()
        .and_then(|cycles| refresh.checked_mul(cycles))
        .and_then(|offset| expected.checked_sub(offset))
        .unwrap_or(timing.frame_time)
}

pub(super) fn next_refresh_after(frame: FrameTime) -> Option<Duration> {
    frame.refresh.map(|refresh| frame.now + refresh)
}

pub(super) fn pending_retry(frame: FrameTime) -> Duration {
    match next_refresh_after(frame) {
        Some(refresh) => refresh,
        None if frame.presentation > frame.now => frame.presentation,
        None => frame.now + PENDING_RETRY_WITHOUT_REFRESH,
    }
}
