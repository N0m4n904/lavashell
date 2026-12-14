// SPDX-License-Identifier: GPL-3.0-only
use super::CalibrationState;
use crate::pipelines::Pipelines;
use crate::shader_calibration::{ProbeReply, ProbeRequest, ProbeWorker};
use lavashell_actor::{Handle, Receiver, Sender, mailbox, spawn_background};
use lavashell_error_chain::message_chain;
use lavashell_vulkan::PipelineCacheMerge;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

pub(super) struct ProbeLink {
    pub(super) cancelled: Arc<AtomicBool>,
    pub(super) requests: Option<Sender<ProbeRequest>>,
    pub(super) replies: Receiver<ProbeReply>,
    pub(super) handle: Option<Handle<ProbeWorker>>,
}

impl ProbeLink {
    pub(super) fn start(pipelines: &Pipelines) -> Option<Self> {
        let (requests, inbox) = mailbox();
        let (replies_to, replies) = mailbox();
        let cache_bytes = match pipelines.cache().bytes() {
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
        let cancelled = Arc::new(AtomicBool::new(false));
        let worker_cancelled = Arc::clone(&cancelled);
        let started = spawn_background("lavashell-shader-probes", inbox, move || {
            Ok(ProbeWorker::start(
                device,
                cache_bytes,
                replies_to,
                worker_cancelled,
            ))
        });
        match started {
            Ok(handle) => Some(Self {
                cancelled,
                requests: Some(requests),
                replies,
                handle: Some(handle),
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

    pub(super) fn send(
        self,
        request: ProbeRequest,
        sent: impl FnOnce(Self) -> CalibrationState,
    ) -> Option<CalibrationState> {
        let delivered =
            (self.requests.as_ref()).is_some_and(|requests| requests.deliver(request).is_ok());
        if delivered {
            Some(sent(self))
        } else {
            self.stop();
            None
        }
    }

    pub(super) fn stop(mut self) {
        self.join();
    }

    pub(super) fn join(&mut self) {
        drop(self.requests.take());
        let Some(handle) = self.handle.take() else {
            return;
        };
        if let Err(failure) = handle.join() {
            log::warn!(
                "the draw backend keeps its current shader groups, since calibrating them \
                 failed; the cause: {}",
                message_chain(&failure)
            );
        }
    }
}

pub(super) fn merge_probe_cache(
    pipelines: &Pipelines,
    pipeline_bytes: &[u8],
    built_pipelines: u64,
) {
    match pipelines
        .cache()
        .merge_bytes(pipeline_bytes, built_pipelines)
    {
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
        Ok(PipelineCacheMerge::Merged | PipelineCacheMerge::NothingBuilt) | Err(_) => {}
    }
}

impl Drop for ProbeLink {
    fn drop(&mut self) {
        self.cancelled.store(true, Ordering::Release);
        self.join();
    }
}
