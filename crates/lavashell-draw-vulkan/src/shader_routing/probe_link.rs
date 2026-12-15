// SPDX-License-Identifier: GPL-3.0-only
use super::CalibrationState;
use crate::pipelines::Pipelines;
use crate::shader_calibration::{ProbeReply, ProbeRequest, ProbeWorker};
use lavashell_actor::{Closed, JoinAttempt, Receiver, Sender, Spawned, mailbox, spawn_background};
use lavashell_error_chain::message_chain;
use lavashell_vulkan::PipelineCacheMerge;
use std::sync::Arc;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum ProbeRun {
    Active,
    Draining,
    Stopped,
}

pub(super) struct ProbeLink {
    pub(super) requests: Option<Sender<ProbeRequest>>,
    pub(super) replies: Receiver<ProbeReply>,
    pub(super) handle: Option<Spawned<ProbeWorker>>,
    pub(super) run: ProbeRun,
}

impl ProbeLink {
    pub(super) fn start(pipelines: &Pipelines) -> Option<Self> {
        let (requests, inbox) = mailbox();
        let (replies_to, replies) = mailbox();
        let cache_bytes = match pipelines.cache_bytes() {
            Ok(bytes) => bytes,
            Err(failure) => {
                if !failure.is_device_lost() {
                    log::warn!(
                        "the draw backend keeps its current shader groups, since the pipeline \
                         cache for calibrating its shader groups cannot be read; the cause: {}",
                        message_chain(&failure)
                    );
                }
                return None;
            }
        };
        let device = Arc::clone(pipelines.device());
        let progress = requests.outlet(ProbeRequest::GpuProgress);
        let started = spawn_background("lavashell-shader-probes", inbox, move || {
            Ok(ProbeWorker::start(
                device,
                cache_bytes,
                replies_to,
                Some(progress),
            ))
        });
        match started {
            Ok(handle) => Some(Self {
                requests: Some(requests),
                replies,
                handle: Some(handle),
                run: ProbeRun::Active,
            }),
            Err(failure) => {
                log::warn!(
                    "the draw backend keeps its current shader groups, since the thread that \
                     calibrates its shader groups cannot start; the cause: {}",
                    message_chain(&failure)
                );
                None
            }
        }
    }

    pub(super) const fn is_active(&self) -> bool {
        matches!(self.run, ProbeRun::Active)
    }

    pub(super) fn send(
        mut self,
        request: ProbeRequest,
        sent: impl FnOnce(Self) -> CalibrationState,
    ) -> CalibrationState {
        if self.run != ProbeRun::Active {
            return sent(self);
        }
        let delivered =
            (self.requests.as_ref()).is_some_and(|requests| requests.deliver(request).is_ok());
        if !delivered {
            drop(self.requests.take());
            self.run = ProbeRun::Draining;
        }
        sent(self)
    }

    pub(super) fn request_stop(&mut self) {
        if self.run != ProbeRun::Active {
            return;
        }
        if let Some(requests) = self.requests.take() {
            match requests.deliver(ProbeRequest::Stop) {
                Ok(()) | Err(Closed) => {}
            }
        }
        self.run = ProbeRun::Draining;
    }

    pub(super) fn begin_shutdown(&mut self, wake: Arc<dyn Fn() + Send + Sync>) {
        self.request_stop();
        let on_reply = Arc::clone(&wake);
        self.replies.on_arrival(move || on_reply());
        if let Some(handle) = &self.handle {
            handle.wake_when_joinable(move || wake());
        } else {
            wake();
        }
    }

    pub(super) const fn is_stopped(&self) -> bool {
        matches!(self.run, ProbeRun::Stopped)
    }

    pub(super) const fn is_reaped(&self) -> bool {
        matches!(self.run, ProbeRun::Stopped) && self.handle.is_none()
    }

    pub(super) fn finish_stopped(&mut self) {
        drop(self.requests.take());
        self.run = ProbeRun::Stopped;
        self.try_reap();
    }

    pub(super) fn try_reap(&mut self) {
        let Some(handle) = &mut self.handle else {
            return;
        };
        match handle.try_join() {
            JoinAttempt::Ended(Ok(())) | JoinAttempt::AlreadyJoined => {
                drop(self.handle.take());
            }
            JoinAttempt::Ended(Err(failure)) => {
                drop(self.handle.take());
                log::warn!(
                    "the draw backend keeps its current shader groups, since calibrating them \
                     failed; the cause: {}",
                    message_chain(&failure)
                );
            }
            JoinAttempt::Running => {}
        }
    }
}

pub(super) fn merge_probe_cache(
    pipelines: &mut Pipelines,
    pipeline_bytes: &[u8],
    built_pipelines: u64,
) {
    match pipelines.merge_probe_bytes(pipeline_bytes, built_pipelines) {
        Ok(PipelineCacheMerge::IncompatibleDevice) => {
            log::warn!(
                "the draw backend skipped merging shader calibration pipelines because their \
                 cache header did not match the rendering device"
            );
        }
        Err(failure) if !failure.is_device_lost() => {
            log::warn!(
                "the draw backend does not keep the pipelines built for its shader groups in its \
                 pipeline cache; the cause: {}",
                message_chain(&failure)
            );
        }
        Ok(PipelineCacheMerge::Merged | PipelineCacheMerge::NothingBuilt) => {}
        Err(failure) => drop(failure),
    }
}
