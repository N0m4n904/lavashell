// SPDX-License-Identifier: GPL-3.0-only
use crate::pipelines::{PipelineKey, Pipelines};
use lavashell_actor::{
    Actor, Closed, Flow, Handle, Merge, MergeEffect, Receiver, Sender, mailbox, spawn_background,
};
use lavashell_draw::DrawError;
use lavashell_error_chain::message_chain;
use lavashell_vulkan::{CopiedPipelineCache, GraphicsPipeline};
use std::collections::HashSet;
use std::sync::Arc;

enum CompileRequest {
    Build(PipelineKey),
    BuildAndMerge(PipelineKey),
}

enum CompileReply {
    Built(PipelineKey, Arc<GraphicsPipeline>),
}

#[derive(Debug, thiserror::Error)]
enum CompileFailure {
    #[error("a specialized pipeline cannot be built")]
    Build(#[from] DrawError),
}

struct PipelineCompiler {
    pipelines: Pipelines,
    built_pipelines: CopiedPipelineCache,
    replies: Sender<CompileReply>,
}

pub(crate) struct AsyncCompiler {
    worker: Option<CompilerLink>,
    in_flight: HashSet<PipelineKey>,
}

struct CompilerLink {
    replies: Receiver<CompileReply>,
    requests: Sender<CompileRequest>,
    thread: CompilerThread,
}

struct CompilerThread {
    handle: Option<Handle<PipelineCompiler>>,
}

impl Merge for CompileRequest {
    type Key = ();

    fn effect(&self) -> MergeEffect<Self::Key> {
        MergeEffect::Appends
    }
}

impl Merge for CompileReply {
    type Key = ();

    fn effect(&self) -> MergeEffect<Self::Key> {
        MergeEffect::Appends
    }
}

impl PipelineCompiler {
    const fn new(
        pipelines: Pipelines,
        built_pipelines: CopiedPipelineCache,
        replies: Sender<CompileReply>,
    ) -> Self {
        Self {
            pipelines,
            built_pipelines,
            replies,
        }
    }
}

impl Actor for PipelineCompiler {
    type Input = CompileRequest;
    type Error = CompileFailure;

    fn handle(&mut self, input: CompileRequest) -> Result<Flow, CompileFailure> {
        let (key, merge) = match input {
            CompileRequest::Build(key) => (key, false),
            CompileRequest::BuildAndMerge(key) => (key, true),
        };
        self.pipelines.prepare([key])?;
        let pipeline = Arc::clone(self.pipelines.pipeline(key).map_err(DrawError::from)?);
        if merge {
            merge_built_pipelines(&mut self.built_pipelines);
        }
        match self.replies.push(CompileReply::Built(key, pipeline)) {
            Ok(()) => Ok(Flow::Continue),
            Err(Closed) => Ok(Flow::Stop),
        }
    }
}

impl Drop for PipelineCompiler {
    fn drop(&mut self) {
        merge_built_pipelines(&mut self.built_pipelines);
    }
}

impl AsyncCompiler {
    pub(crate) fn new() -> Self {
        Self {
            worker: None,
            in_flight: HashSet::new(),
        }
    }

    pub(crate) fn has_in_flight(&self) -> bool {
        !self.in_flight.is_empty()
    }

    pub(crate) fn is_in_flight(&self, key: PipelineKey) -> bool {
        self.in_flight.contains(&key)
    }

    pub(crate) fn adopt_replies(mut self, pipelines: &mut Pipelines) -> Option<Self> {
        let Some(link) = &mut self.worker else {
            return Some(self);
        };
        let Ok(arrived) = link.replies.take_arrived() else {
            self.stop();
            return None;
        };
        if arrived.is_empty() {
            return Some(self);
        }
        let adopted: Vec<(PipelineKey, Arc<GraphicsPipeline>)> = arrived
            .into_iter()
            .map(|CompileReply::Built(key, pipeline)| (key, pipeline))
            .collect();
        self.in_flight
            .retain(|pending| !adopted.iter().any(|(key, _)| key == pending));
        pipelines.adopt(adopted);
        Some(self)
    }

    pub(crate) fn request(mut self, pipelines: &Pipelines, keys: Vec<PipelineKey>) -> Option<Self> {
        let queued: Vec<PipelineKey> = keys
            .into_iter()
            .filter(|key| !pipelines.is_built(*key) && self.in_flight.insert(*key))
            .collect();
        if queued.is_empty() {
            return Some(self);
        }
        let link = match &mut self.worker {
            Some(link) => link,
            None => self.worker.insert(CompilerLink::start(pipelines)?),
        };
        let last = queued.len() - 1;
        let delivered = queued.into_iter().enumerate().all(|(index, key)| {
            let request = if index == last {
                CompileRequest::BuildAndMerge(key)
            } else {
                CompileRequest::Build(key)
            };
            link.requests.push(request).is_ok()
        });
        if delivered {
            Some(self)
        } else {
            self.stop();
            None
        }
    }

    fn stop(&mut self) {
        self.in_flight.clear();
        if let Some(link) = self.worker.take() {
            link.stop();
        }
    }
}

impl CompilerLink {
    fn stop(self) {
        let Self {
            replies,
            requests,
            thread,
        } = self;
        drop(replies);
        drop(requests);
        drop(thread);
    }

    fn start(pipelines: &Pipelines) -> Option<Self> {
        let (requests, inbox) = mailbox();
        let (replies_to, replies) = mailbox();
        let built_pipelines = match pipelines.cache().copied() {
            Ok(copied) => copied,
            Err(failure) => {
                log::warn!(
                    "the draw backend builds specialized pipelines on its render thread, since \
                     the pipeline cache for background compilation cannot be created; the cause: \
                     {}",
                    message_chain(&failure)
                );
                return None;
            }
        };
        let shared = pipelines.sharing_shapes(built_pipelines.cache());
        let started = spawn_background("lavashell-pipeline-compiler", inbox, move || {
            Ok(PipelineCompiler::new(shared, built_pipelines, replies_to))
        });
        match started {
            Ok(handle) => Some(Self {
                replies,
                requests,
                thread: CompilerThread {
                    handle: Some(handle),
                },
            }),
            Err(failure) => {
                log::warn!(
                    "the draw backend builds specialized pipelines on its render thread, since \
                     the thread that compiles specialized pipelines cannot start; the cause: {}",
                    message_chain(&failure)
                );
                None
            }
        }
    }
}

fn merge_built_pipelines(built_pipelines: &mut CopiedPipelineCache) {
    if built_pipelines.cache().device().is_lost() {
        return;
    }
    if let Err(failure) = built_pipelines.merge_into_original() {
        log::warn!(
            "the draw backend does not keep the asynchronously compiled pipelines in its pipeline \
             cache; the cause: {}",
            message_chain(&failure)
        );
    }
}

impl Drop for CompilerThread {
    fn drop(&mut self) {
        if let Some(handle) = self.handle.take()
            && let Err(failure) = handle.join()
        {
            log::warn!(
                "the draw backend builds specialized pipelines on its render thread, since \
                 background pipeline compilation failed; the cause: {}",
                message_chain(&failure)
            );
        }
    }
}

#[cfg(test)]
mod tests;
