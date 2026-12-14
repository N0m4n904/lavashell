// SPDX-License-Identifier: GPL-3.0-only
use super::{Advanced, Animation, Inner, Status, Track};
use crate::animation::Animatable;
use crate::preferences::MotionPreference;
use std::time::Duration;

impl<T: Animatable> Track<T> {
    fn value_at(&self, time: Duration, preference: MotionPreference) -> T {
        if self.finished {
            return self.target.value.clone();
        }
        if preference == MotionPreference::Reduced && self.program.is_some() {
            return self.target.value.clone();
        }
        let Some(scheduled) = &self.program else {
            return self.value();
        };
        let sample = scheduled.sample(self.timing.elapsed(time.max(self.now)));
        if sample.ended.is_some() {
            return self.target.value.clone();
        }
        sample
            .frame
            .as_ref()
            .unwrap_or(&self.end_value)
            .at(sample.trajectory.position)
    }

    fn is_running_at(&self, time: Duration, preference: MotionPreference) -> bool {
        if self.status() != Status::Running || preference == MotionPreference::Reduced {
            return false;
        }
        let Some(scheduled) = &self.program else {
            return false;
        };
        scheduled
            .sample(self.timing.elapsed(time.max(self.now)))
            .ended
            .is_none()
    }
}

impl<T: Animatable> Inner<T> {
    fn shown_time(&self) -> Option<(Duration, MotionPreference)> {
        let owner = self.owner.borrow().upgrade()?;
        let preference = owner.preference.get();
        let wall = owner.source.borrow().clone().map(|source| source());
        let time = match (owner.presented.get(), wall) {
            (Some(presented), Some(wall)) => presented.min(wall).max(self.track.borrow().now),
            (Some(presented), None) => presented.max(self.track.borrow().now),
            (None, Some(wall)) => wall,
            (None, None) => return None,
        };
        Some((time, preference))
    }
}

impl<T: Animatable> Animation<T> {
    pub(crate) fn synchronize_shown(&self) {
        if let Some((time, preference)) = self.0.shown_time() {
            self.0.advance(time, preference);
        }
    }

    pub(crate) fn peek_shown(&self) -> T {
        match self.0.shown_time() {
            Some((time, preference)) => self.0.track.borrow().value_at(time, preference),
            None => self.peek(),
        }
    }

    pub(crate) fn is_running_shown(&self) -> bool {
        match self.0.shown_time() {
            Some((time, preference)) => self.0.track.borrow().is_running_at(time, preference),
            None => self.0.track.borrow().status() == Status::Running,
        }
    }
}
