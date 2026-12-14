// SPDX-License-Identifier: GPL-3.0-only
use super::CalibrationState;
use crate::VulkanDrawBackend;
use crate::pipelines::Pipelines;
use crate::shader_calibration::{ProbeReply, ProbeRequest, ProbeWorker};
use lavashell_actor::{Handle, Receiver, Sender, mailbox, spawn_background};
use lavashell_draw::DrawError;
use lavashell_error_chain::message_chain;
use lavashell_vulkan::CopiedPipelineCache;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

pub(super) struct ProbeLink {
    pub(super) cancelled: Arc<AtomicBool>,
    pub(super) built_pipelines: CopiedPipelineCache,
    pub(super) requests: Option<Sender<ProbeRequest>>,
    pub(super) replies: Receiver<ProbeReply>,
    pub(super) handle: Option<Handle<ProbeWorker>>,
}

impl ProbeLink {
    pub(super) fn start(pipelines: &Pipelines) -> Option<Self> {
        let (requests, inbox) = mailbox();
        let (replies_to, replies) = mailbox();
        let built_pipelines = match pipelines.cache().copied() {
            Ok(copied) => copied,
            Err(failure) => {
                log::warn!(
                    "the draw backend keeps its current shader groups, since the pipeline cache \
                     for calibrating its shader groups cannot be created; the cause: {}",
                    message_chain(&failure)
                );
                return None;
            }
        };
        let shared = pipelines.sharing_shapes(built_pipelines.cache());
        let cancelled = Arc::new(AtomicBool::new(false));
        let worker_cancelled = Arc::clone(&cancelled);
        let started = spawn_background("lavashell-shader-probes", inbox, move || {
            let backend = VulkanDrawBackend::probing(shared).map_err(DrawError::from)?;
            Ok(ProbeWorker::start(backend, replies_to, worker_cancelled))
        });
        match started {
            Ok(handle) => Some(Self {
                cancelled,
                built_pipelines,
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

    pub(super) fn keep_built_pipelines(&mut self) {
        if self.built_pipelines.cache().device().is_lost() {
            return;
        }
        if let Err(failure) = self.built_pipelines.merge_into_original() {
            log::warn!(
                "the draw backend does not keep the pipelines built for its shader groups in its \
                 pipeline cache; the cause: {}",
                message_chain(&failure)
            );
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

impl Drop for ProbeLink {
    fn drop(&mut self) {
        self.cancelled.store(true, Ordering::Release);
        self.join();
    }
}
