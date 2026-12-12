// SPDX-License-Identifier: GPL-3.0-only
use std::time::Duration;

#[derive(Debug, Default)]
pub(super) enum RollingMedian {
    #[default]
    Empty,
    One(Duration),
    Two(Duration, Duration),
    Three(Duration, Duration, Duration),
}

impl RollingMedian {
    pub(super) fn record(&mut self, sample: Duration) {
        *self = match *self {
            Self::Empty => Self::One(sample),
            Self::One(first) => Self::Two(first, sample),
            Self::Two(first, second) | Self::Three(_, first, second) => {
                Self::Three(first, second, sample)
            }
        };
    }

    pub(super) fn estimate(&self) -> Option<Duration> {
        match *self {
            Self::Empty => None,
            Self::One(first) => Some(first),
            Self::Two(first, second) => Some(first.min(second)),
            Self::Three(first, second, third) => Some(median_of_three(first, second, third)),
        }
    }

    pub(super) fn clear(&mut self) {
        *self = Self::Empty;
    }
}

fn median_of_three(first: Duration, second: Duration, third: Duration) -> Duration {
    first.max(second).min(first.min(second).max(third))
}
