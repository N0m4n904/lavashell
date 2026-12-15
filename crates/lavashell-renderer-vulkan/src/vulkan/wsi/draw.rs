// SPDX-License-Identifier: GPL-3.0-only
use super::extent::ExtentChange;
use super::{
    Chain, DrawnFrame, FrameOutcome, FrameSlot, PresentationTime, SkippedFrame, SurfaceTarget,
};
use crate::Error;
use ash::vk;
use lavashell_core::frame::FrameTime;
use lavashell_core::prelude::PixelSize;
use lavashell_draw::{DrawError, FrameSlotReadiness, SurfaceBackend};
use lavashell_vulkan::{
    Acquisition, DeviceQueue, Fit, PresentTiming, Presented, QueuedTarget, RenderTarget, Submission,
};
use std::num::NonZeroU32;
use std::sync::Arc;

pub type PresentingBackend =
    dyn for<'queue> SurfaceBackend<QueuedTarget<'queue>, vk::SurfaceFormatKHR, DeviceQueue>;

#[derive(Clone, Copy)]
pub(in crate::vulkan) struct PresentSchedule {
    pub(in crate::vulkan) presentation_time: Option<PresentationTime>,
    pub(in crate::vulkan) tracked_frame: Option<FrameTime>,
}

impl SurfaceTarget {
    pub(in crate::vulkan) fn draw<T>(
        &mut self,
        queue: &mut DeviceQueue,
        backend: &mut PresentingBackend,
        size: PixelSize,
        schedule: PresentSchedule,
        draw: impl FnOnce(&mut PresentingBackend, &mut QueuedTarget<'_>) -> Result<T, DrawError>,
        before_present: impl FnOnce(),
    ) -> Result<DrawnFrame<T>, Error> {
        super::present::before_acquisition(self.presentation, schedule.presentation_time, || {
            let mut chain = self.current_chain(queue, backend, size)?;
            let drawn = self.draw_chain(&mut chain, queue, backend, schedule, draw, before_present);
            if drawn.is_err() {
                self.stale = true;
                if chain.presented {
                    self.chain = Some(chain);
                } else {
                    self.collect_feedback(&mut chain, queue);
                    backend.retire(&chain.key);
                }
            } else {
                self.chain = Some(chain);
            }
            drawn
        })
    }

    pub(super) fn current_chain(
        &mut self,
        queue: &mut DeviceQueue,
        backend: &mut PresentingBackend,
        size: PixelSize,
    ) -> Result<Chain, Error> {
        if self.extent_change()? == ExtentChange::Changed {
            self.stale = true;
        }
        match self.chain.take() {
            Some(chain) if !self.stale && chain.requested_size == size => Ok(chain),
            old => match self.create_chain(queue, backend, size, old.as_ref()) {
                Ok(chain) => {
                    if let Some(mut old) = old {
                        self.collect_feedback(&mut old, queue);
                        backend.retire(&old.key);
                        if old.presented {
                            self.retired = Some(old);
                        }
                    }
                    self.stale = false;
                    Ok(chain)
                }
                Err(error) => {
                    self.chain = old;
                    Err(error)
                }
            },
        }
    }

    fn draw_chain<T>(
        &mut self,
        chain: &mut Chain,
        queue: &mut DeviceQueue,
        backend: &mut PresentingBackend,
        schedule: PresentSchedule,
        draw: impl FnOnce(&mut PresentingBackend, &mut QueuedTarget<'_>) -> Result<T, DrawError>,
        before_present: impl FnOnce(),
    ) -> Result<DrawnFrame<T>, Error> {
        let PresentSchedule {
            presentation_time,
            tracked_frame,
        } = schedule;
        let slot_readiness =
            match backend.frame_slot_readiness(chain.key.clone(), chain.depth, queue) {
                Ok(readiness) => readiness,
                Err(error) => {
                    queue.poll_retired();
                    return Err(Error::DrawFrame(error));
                }
            };
        if chain.frame_slot(queue)? == FrameSlot::Busy || slot_readiness == FrameSlotReadiness::Busy
        {
            return self.skip_frame(chain, queue, SkippedFrame::ImageNotReady);
        }
        let acquired = match chain.swapchain.acquire(queue).map_err(Error::Acquire)? {
            Acquisition::Image(acquired) => acquired,
            Acquisition::NotReady => {
                return self.skip_frame(chain, queue, SkippedFrame::ImageNotReady);
            }
            Acquisition::OutOfDate => {
                self.stale = true;
                return self.skip_frame(chain, queue, SkippedFrame::ChainOutOfDate);
            }
        };
        let acquired_fit = acquired.fit();
        let color_space = chain.swapchain.request().format.color_space;
        let mut target = RenderTarget::presenting(chain.key.clone(), acquired, color_space)
            .with_refresh_cycle(chain.refresh_cycle);
        let painted = match draw(backend, &mut target.on(queue)) {
            Ok(painted) => painted,
            Err(DrawError::TargetBusy) => {
                drop(target);
                return self.skip_frame(chain, queue, SkippedFrame::ImageNotReady);
            }
            Err(error) => return Err(Error::DrawFrame(error)),
        };
        let finished = target.into_presentation().map_err(Error::FinishDrawing)?;
        self.presentation = self.presentation.after_submission(presentation_time);
        let (tracked, timing) = if chain.swapchain.supports_display_timing() {
            if let Some(frame) = tracked_frame {
                chain.refresh_if_changed(queue, frame.refresh);
                let present_id = chain.presentations.reserve();
                let timing = PresentTiming {
                    present_id: present_id.get(),
                    desired_present_time: presentation_time.map(PresentationTime::time),
                };
                (Some((present_id, frame)), Some(timing))
            } else {
                let timing = presentation_time.map(|time| PresentTiming {
                    present_id: 0,
                    desired_present_time: Some(time.time()),
                });
                (None, timing)
            }
        } else {
            (None, None)
        };
        before_present();
        let presented = chain.swapchain.present(queue, finished, timing);
        let outcome = self.complete_present(chain, queue, presented, acquired_fit, tracked)?;
        Ok(DrawnFrame::Drawn { outcome, painted })
    }

    pub(super) fn complete_present(
        &mut self,
        chain: &mut Chain,
        queue: &mut DeviceQueue,
        presented: Result<(Presented, Arc<Submission>), lavashell_vulkan::Error>,
        acquired_fit: Fit,
        tracked: Option<(NonZeroU32, FrameTime)>,
    ) -> Result<FrameOutcome, Error> {
        let (presented, completion) = presented
            .inspect_err(|error| queue.observe_error(error))
            .map_err(Error::Present)?;
        chain.frames.push_back(completion);
        let outcome = match presented {
            Presented::Shown(fit) => {
                chain.presented = true;
                if let Some(mut retired) = self.retired.take() {
                    self.collect_feedback(&mut retired, queue);
                }
                if let Some((present_id, frame)) = tracked {
                    chain.presentations.record(present_id, frame);
                }
                let suboptimal = acquired_fit == Fit::Suboptimal || fit == Fit::Suboptimal;
                self.stale = suboptimal && self.transform.is_none();
                FrameOutcome::Shown
            }
            Presented::OutOfDate => {
                self.stale = true;
                FrameOutcome::Stale
            }
        };
        self.collect_feedback(chain, queue);
        Ok(outcome)
    }

    fn skip_frame<T>(
        &mut self,
        chain: &mut Chain,
        queue: &mut DeviceQueue,
        skipped: SkippedFrame,
    ) -> Result<DrawnFrame<T>, Error> {
        queue.require_live().map_err(Error::DeviceLost)?;
        self.collect_feedback(chain, queue);
        queue.require_live().map_err(Error::DeviceLost)?;
        Ok(DrawnFrame::Skipped(skipped))
    }

    fn collect_feedback(&mut self, chain: &mut Chain, queue: &mut DeviceQueue) {
        match chain.take_presentation_feedback(queue) {
            Ok(feedback) => self.feedback.extend(feedback),
            Err(error) => log::warn!("cannot read swapchain presentation timings: {error}"),
        }
    }
}
