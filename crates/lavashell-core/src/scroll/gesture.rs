// SPDX-License-Identifier: GPL-3.0-only
use super::fling::{Bounds, Kinetics};
use super::path::{ScrollMotion, ScrollMotionError};
use super::{ScrollError, ScrollState, Stretch};
use crate::animation::{Animation, Motion, Playback};
use crate::units::{Dp, DpPerSecond, FiniteDp};

#[derive(Clone)]
pub(super) struct Gesture {
    animation: Animation<Dp>,
    kinetics: Kinetics,
}

impl Gesture {
    pub fn animation(&self) -> Animation<Dp> {
        self.animation.clone()
    }

    pub fn is_running(&self) -> bool {
        self.animation.is_running() && self.animation.is_running_shown()
    }

    pub fn is_running_shown(&self) -> bool {
        self.animation.is_running_shown()
    }

    fn velocity(&self) -> DpPerSecond {
        let [velocity] = self.animation.velocity().get();
        DpPerSecond::new(velocity)
    }
}

impl ScrollState {
    pub(crate) fn arrest(&self, kinetics: Option<Kinetics>) {
        self.drag_by(Dp::ZERO, kinetics);
    }

    pub(crate) fn drag_by(&self, delta: Dp, kinetics: Option<Kinetics>) {
        self.record(self.pull_by(delta, kinetics));
    }

    fn shown_unclamped(&self) -> Dp {
        let animation = self.moving_animation();
        if let Some(animation) = &animation {
            animation.synchronize_shown();
        }
        self.unclamped(animation)
    }

    fn pull_by(&self, delta: Dp, kinetics: Option<Kinetics>) -> Result<(), ScrollError> {
        let delta = FiniteDp::try_new(delta)
            .map_err(ScrollError::ScrollBy)?
            .get();
        let (offset, maximum) = (self.shown_unclamped(), self.maximum());
        let within = offset.clamp(Dp::ZERO, maximum);
        let stretch = kinetics.and(Stretch::within(self.axis.length(self.viewport())));
        let pulled = stretch.map_or(Dp::ZERO, |stretch| stretch.pulled(offset - within));
        let finger = within + pulled + delta;
        let target = finger.clamp(Dp::ZERO, maximum);
        self.move_to(target)?;
        let shown = stretch.map_or(Dp::ZERO, |stretch| stretch.shown(finger - target));
        self.overscroll.set_if_changed(shown);
        Ok(())
    }

    pub(crate) fn release(
        &self,
        motion: &Motion,
        velocity: DpPerSecond,
        kinetics: Option<Kinetics>,
    ) {
        let (offset, maximum) = (self.shown_unclamped(), self.maximum());
        let within = offset.clamp(Dp::ZERO, maximum);
        let Some(kinetics) = kinetics else {
            if offset != within {
                self.jump_to(within);
            }
            return;
        };
        let (planned, failed): (_, fn(ScrollMotionError) -> ScrollError) = if offset == within {
            let bounds = Bounds::up_to(maximum, self.axis.length(self.viewport()));
            let Some(fling) = kinetics.fling(offset, velocity, bounds) else {
                return;
            };
            (fling, ScrollError::Fling)
        } else {
            (kinetics.settle(offset, within), ScrollError::Settle)
        };
        let planned = planned.map_err(failed);
        self.record(planned.and_then(|planned| self.start(motion, kinetics, planned, failed)));
    }

    fn start(
        &self,
        motion: &Motion,
        kinetics: Kinetics,
        planned: ScrollMotion,
        failed: fn(ScrollMotionError) -> ScrollError,
    ) -> Result<(), ScrollError> {
        let frames = match planned {
            ScrollMotion::Rest(offset) => return self.move_to(offset),
            ScrollMotion::Play(frames) => frames,
        };
        let animation = (motion.animation(*frames.first()))
            .map_err(|error| failed(ScrollMotionError::Animation(error)))?;
        animation.play(*frames, Playback::default());
        self.overscroll.set_if_changed(Dp::ZERO);
        self.gesture.set(Some(Gesture {
            animation,
            kinetics,
        }));
        Ok(())
    }

    fn steer(&self, gesture: &Gesture, planned: ScrollMotion) -> Result<(), ScrollError> {
        match planned {
            ScrollMotion::Rest(offset) => self.move_to(offset),
            ScrollMotion::Play(frames) => {
                gesture.animation.play(*frames, Playback::default());
                Ok(())
            }
        }
    }

    pub(super) fn move_on_from(&self, gesture: &Gesture, delta: Dp) -> Result<(), ScrollError> {
        let maximum = self.maximum();
        gesture.animation.synchronize_shown();
        let shown = gesture.animation.peek();
        let from = shown.clamp(Dp::ZERO, maximum);
        if shown == from || self.spec.get().is_instant() {
            self.move_to(from)?;
            return self.move_by(delta);
        }
        let target = (from + delta).clamp(Dp::ZERO, maximum);
        let planned = (gesture.kinetics.settle(shown, target)).map_err(ScrollError::Settle)?;
        self.steer(gesture, planned)
    }

    pub(super) fn replan(
        &self,
        gesture: &Gesture,
        earlier: Dp,
        maximum: Dp,
        viewport: Dp,
    ) -> Result<(), ScrollError> {
        gesture.animation.synchronize_shown();
        let (shown, end) = (gesture.animation.peek(), gesture.animation.target());
        if shown.max(end) <= maximum && end < earlier {
            return Ok(());
        }
        let velocity = gesture.velocity();
        let within = shown.clamp(Dp::ZERO, maximum);
        let returning = shown > earlier && velocity < DpPerSecond::ZERO;
        let pushed_out = shown > maximum && velocity >= DpPerSecond::ZERO;
        if returning || pushed_out {
            return self.move_to(within);
        }
        let bounds = Bounds::up_to(maximum, viewport);
        let planned =
            (gesture.kinetics.carry(within, velocity, bounds)).map_err(ScrollError::Fling)?;
        self.steer(gesture, planned)
    }
}
