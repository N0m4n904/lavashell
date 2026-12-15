// SPDX-License-Identifier: GPL-3.0-only
use super::{Commands, PendingCommands, Recording, Submitted};
use crate::{DeviceQueue, Error, GpuTimer, SpanEdge, SpanTime, Status};
use ash::vk;
use std::sync::Arc;

pub(super) struct ResetTimer {
    timer: Arc<GpuTimer>,
    stamped: Vec<u32>,
}

impl ResetTimer {
    fn stamped_both(&self, span: u32) -> bool {
        (SpanEdge::ALL.iter()).all(|&edge| {
            (self.timer.query(span, edge)).is_ok_and(|query| self.stamped.contains(&query))
        })
    }
}

impl Submitted {
    pub fn try_reclaim_timed(
        &mut self,
        queue: &mut DeviceQueue,
        timer: &Arc<GpuTimer>,
    ) -> Result<Option<(Commands, Vec<SpanTime>)>, Error> {
        let Some(pending) = &self.pending else {
            return Ok(None);
        };
        if pending.submission.status(queue)? == Status::Pending {
            return Ok(None);
        }
        let Some(PendingCommands {
            submission,
            recorded,
            mut holds,
        }) = self.pending.take()
        else {
            return Ok(None);
        };
        holds.release_on(queue);
        submission.drop_completed_on(queue);
        let span_times = read_span_times(queue, &recorded.timers, timer)?;
        Ok(Some((recorded.commands, span_times)))
    }

    pub(crate) fn wait_reclaim_timed(
        mut self,
        queue: &mut DeviceQueue,
        timer: &Arc<GpuTimer>,
    ) -> Result<(Commands, Vec<SpanTime>), Error> {
        let Some(pending) = &self.pending else {
            return Err(Error::NoCommandBuffer);
        };
        pending.submission.wait_on(queue)?;
        let Some(PendingCommands {
            submission,
            recorded,
            mut holds,
        }) = self.pending.take()
        else {
            return Err(Error::NoCommandBuffer);
        };
        holds.release_on(queue);
        submission.drop_completed_on(queue);
        let span_times = read_span_times(queue, &recorded.timers, timer)?;
        Ok((recorded.commands, span_times))
    }
}

fn read_span_times(
    queue: &mut DeviceQueue,
    timers: &[ResetTimer],
    timer: &Arc<GpuTimer>,
) -> Result<Vec<SpanTime>, Error> {
    let reset = (timers.iter())
        .find(|known| Arc::ptr_eq(&known.timer, timer))
        .ok_or(Error::TimerNotReset)?;
    let span_times: Vec<SpanTime> = (0..timer.spans().get())
        .map(|span| {
            if reset.stamped_both(span) {
                timer.read_stamped(queue, span)
            } else {
                Ok(SpanTime::Unstamped)
            }
        })
        .collect::<Result<_, _>>()?;
    queue.poll_waiter_events();
    let has_elapsed = span_times
        .iter()
        .any(|span| matches!(span, SpanTime::Elapsed(_)));
    let has_unavailable = span_times.contains(&SpanTime::Unavailable);
    if !queue.is_lost() && has_elapsed && !has_unavailable {
        queue.note_verified_frame_completion();
    }
    Ok(span_times)
}

impl Recording {
    pub fn reset_timer(&mut self, timer: &Arc<GpuTimer>) -> Result<(), Error> {
        self.device().require_same_device(timer.device())?;
        let device = self.device().ash();
        // SAFETY: ash 0.38 offers vkCmdResetQueryPool only as an unsafe function. The command buffer is recording and
        // outside a render pass, as a render pass borrows the recording. The pool belongs to the device of the buffer,
        // the range covers its queries, and the recording keeps the timer alive until its submission completes.
        unsafe { device.cmd_reset_query_pool(self.buffer(), timer.pool(), 0, timer.query_count()) };
        self.kept_alive.push(timer.clone());
        let reset = ResetTimer {
            timer: Arc::clone(timer),
            stamped: Vec::new(),
        };
        match (self.timers.iter_mut()).find(|known| Arc::ptr_eq(&known.timer, timer)) {
            Some(known) => *known = reset,
            None => self.timers.push(reset),
        }
        Ok(())
    }

    pub fn stamp_timer(
        &mut self,
        timer: &Arc<GpuTimer>,
        span: u32,
        edge: SpanEdge,
    ) -> Result<(), Error> {
        let query = timer.query(span, edge)?;
        let reset = (self.timers.iter_mut())
            .find(|known| Arc::ptr_eq(&known.timer, timer))
            .ok_or(Error::TimerNotReset)?;
        if reset.stamped.contains(&query) {
            return Err(Error::TimerStampedTwice { span, edge });
        }
        reset.stamped.push(query);
        let device = self.device().ash();
        // SAFETY: ash 0.38 offers vkCmdWriteTimestamp only as an unsafe function. The command buffer is recording. The
        // queue family supports timestamps, as `Device::timestamp_clock` checked before the timer could be made. This
        // recording reset the query, and no earlier stamp of this recording wrote it since. The recording keeps the
        // timer alive until its submission completes.
        unsafe {
            device.cmd_write_timestamp(
                self.buffer(),
                vk::PipelineStageFlags::BOTTOM_OF_PIPE,
                timer.pool(),
                query,
            );
        }
        Ok(())
    }
}
