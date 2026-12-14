// SPDX-License-Identifier: GPL-3.0-only
use crate::pipelines::{PipelineKey, Pipelines};
use lavashell_actor::{
    Actor, Closed, Flow, Handle, Merge, MergeEffect, Receiver, Sender, mailbox, spawn_background,
};
use lavashell_draw::DrawError;
use lavashell_error_chain::message_chain;
use lavashell_vulkan::{CopiedPipelineCache, GraphicsPipeline};
use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::Arc;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum CompilePriority {
    Prebuild,
    Live,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
struct WakePending;

struct CompileWake;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum CompileCommand {
    Live(PipelineKey),
    Prebuild(PipelineKey),
    AlreadyBuilt(PipelineKey),
}

enum CompileReply {
    Built(PipelineKey, Arc<GraphicsPipeline>),
    Failed(PipelineKey),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum StepOutcome {
    Processed,
    Idle,
    Stop,
}

#[derive(Debug, thiserror::Error)]
enum CompileFailure {
    #[error("a specialized pipeline cannot be built")]
    Build(#[from] DrawError),
}

struct PipelineCompiler {
    pipelines: Pipelines,
    built_pipelines: CopiedPipelineCache,
    commands: Receiver<CompileCommand>,
    replies: Sender<CompileReply>,
    live: VecDeque<PipelineKey>,
    prebuild: VecDeque<PipelineKey>,
    already_built: HashSet<PipelineKey>,
    built_since_merge: bool,
}

pub(crate) struct AsyncCompiler {
    worker: Option<CompilerLink>,
    in_flight: HashMap<PipelineKey, CompilePriority>,
}

struct CompilerLink {
    replies: Receiver<CompileReply>,
    commands: Sender<CompileCommand>,
    wakes: Sender<CompileWake>,
    thread: CompilerThread,
}

struct CompilerThread {
    handle: Option<Handle<PipelineCompiler>>,
}

impl Merge for CompileWake {
    type Key = WakePending;

    fn effect(&self) -> MergeEffect<Self::Key> {
        MergeEffect::Overwrites(WakePending)
    }
}

impl Merge for CompileCommand {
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
    fn new(
        pipelines: Pipelines,
        built_pipelines: CopiedPipelineCache,
        commands: Receiver<CompileCommand>,
        replies: Sender<CompileReply>,
    ) -> Self {
        Self {
            pipelines,
            built_pipelines,
            commands,
            replies,
            live: VecDeque::new(),
            prebuild: VecDeque::new(),
            already_built: HashSet::new(),
            built_since_merge: false,
        }
    }

    fn drain_commands(&mut self) -> bool {
        let Ok(arrived) = self.commands.take_arrived() else {
            return false;
        };
        for command in arrived {
            match command {
                CompileCommand::Live(key) => self.live.push_back(key),
                CompileCommand::Prebuild(key) => self.prebuild.push_back(key),
                CompileCommand::AlreadyBuilt(key) => {
                    self.already_built.extend([key]);
                }
            }
        }
        true
    }

    fn skip_built(&self, key: PipelineKey) -> bool {
        self.already_built.contains(&key) || self.pipelines.is_built(key)
    }

    fn prune_queue(
        queue: &mut VecDeque<PipelineKey>,
        already_built: &HashSet<PipelineKey>,
        pipelines: &Pipelines,
    ) {
        queue.retain(|key| !already_built.contains(key) && !pipelines.is_built(*key));
    }

    fn prune_built(&mut self) {
        Self::prune_queue(&mut self.live, &self.already_built, &self.pipelines);
        Self::prune_queue(&mut self.prebuild, &self.already_built, &self.pipelines);
    }

    fn next_pending(&mut self) -> Option<(CompilePriority, PipelineKey)> {
        while let Some(key) = self.live.pop_front() {
            if !self.skip_built(key) {
                return Some((CompilePriority::Live, key));
            }
        }
        while let Some(key) = self.prebuild.pop_front() {
            if !self.skip_built(key) {
                return Some((CompilePriority::Prebuild, key));
            }
        }
        None
    }

    fn compile_key(
        &mut self,
        priority: CompilePriority,
        key: PipelineKey,
    ) -> Result<Option<Arc<GraphicsPipeline>>, CompileFailure> {
        let built = self.pipelines.prepare([key]).and_then(|()| {
            self.pipelines
                .pipeline(key)
                .map(Arc::clone)
                .map_err(DrawError::from)
        });
        match built {
            Ok(pipeline) => Ok(Some(pipeline)),
            Err(failure) if priority == CompilePriority::Prebuild => {
                log::warn!(
                    "the draw backend skips prebuilding a stored pipeline ({key:?}), since it \
                     cannot be built; the cause: {}",
                    message_chain(&failure)
                );
                Ok(None)
            }
            Err(failure) => Err(CompileFailure::Build(failure)),
        }
    }

    fn step(&mut self) -> Result<StepOutcome, CompileFailure> {
        let open = self.drain_commands();
        let Some((priority, key)) = self.next_pending() else {
            if self.built_since_merge {
                merge_built_pipelines(&mut self.built_pipelines);
                self.built_since_merge = false;
            }
            return Ok(if open {
                StepOutcome::Idle
            } else {
                StepOutcome::Stop
            });
        };
        let reply = match self.compile_key(priority, key)? {
            Some(pipeline) => {
                self.built_since_merge = true;
                CompileReply::Built(key, pipeline)
            }
            None => CompileReply::Failed(key),
        };
        let open = self.drain_commands() && open;
        self.prune_built();
        let batch_complete = match priority {
            CompilePriority::Live => self.live.is_empty(),
            CompilePriority::Prebuild => self.live.is_empty() && self.prebuild.is_empty(),
        };
        if batch_complete && self.built_since_merge {
            merge_built_pipelines(&mut self.built_pipelines);
            self.built_since_merge = false;
        }
        match self.replies.deliver(reply) {
            Ok(()) if open || !self.live.is_empty() || !self.prebuild.is_empty() => {
                Ok(StepOutcome::Processed)
            }
            Ok(()) | Err(Closed) => Ok(StepOutcome::Stop),
        }
    }
}

impl Actor for PipelineCompiler {
    type Input = CompileWake;
    type Error = CompileFailure;

    fn handle(&mut self, CompileWake: CompileWake) -> Result<Flow, CompileFailure> {
        loop {
            match self.step()? {
                StepOutcome::Processed => {}
                StepOutcome::Idle => return Ok(Flow::Continue),
                StepOutcome::Stop => return Ok(Flow::Stop),
            }
        }
    }
}

impl Drop for PipelineCompiler {
    fn drop(&mut self) {
        if self.built_since_merge {
            merge_built_pipelines(&mut self.built_pipelines);
        }
    }
}

impl AsyncCompiler {
    pub(crate) fn new() -> Self {
        Self {
            worker: None,
            in_flight: HashMap::new(),
        }
    }

    pub(crate) fn has_in_flight(&self) -> bool {
        !self.in_flight.is_empty()
    }

    pub(crate) fn is_in_flight(&self, key: PipelineKey) -> bool {
        self.in_flight.contains_key(&key)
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
        let mut completed = HashSet::new();
        let mut adopted = Vec::new();
        for reply in arrived {
            match reply {
                CompileReply::Built(key, pipeline) => {
                    completed.extend([key]);
                    adopted.push((key, pipeline));
                }
                CompileReply::Failed(key) => {
                    completed.extend([key]);
                }
            }
        }
        self.in_flight
            .retain(|pending, _| !completed.contains(pending));
        if !adopted.is_empty() {
            pipelines.adopt(adopted);
        }
        Some(self)
    }

    pub(crate) fn request(self, pipelines: &Pipelines, keys: Vec<PipelineKey>) -> Option<Self> {
        self.enqueue(pipelines, keys, CompilePriority::Live)
    }

    pub(crate) fn prebuild(self, pipelines: &Pipelines, keys: Vec<PipelineKey>) -> Option<Self> {
        self.enqueue(pipelines, keys, CompilePriority::Prebuild)
    }

    pub(crate) fn mark_built(mut self, keys: &[PipelineKey]) -> Option<Self> {
        let cancelled: Vec<PipelineKey> = keys
            .iter()
            .copied()
            .filter(|key| self.in_flight.contains_key(key))
            .collect();
        if cancelled.is_empty() {
            return Some(self);
        }
        self.in_flight
            .retain(|pending, _| !cancelled.contains(pending));
        let Some(link) = &self.worker else {
            return Some(self);
        };
        let delivered = cancelled.into_iter().all(|key| {
            link.commands
                .deliver(CompileCommand::AlreadyBuilt(key))
                .is_ok()
        });
        if delivered {
            Some(self)
        } else {
            self.stop();
            None
        }
    }

    fn enqueue(
        mut self,
        pipelines: &Pipelines,
        keys: Vec<PipelineKey>,
        priority: CompilePriority,
    ) -> Option<Self> {
        let mut queued = Vec::new();
        for key in keys {
            if pipelines.is_built(key) {
                continue;
            }
            if let Some(existing) = self.in_flight.get_mut(&key) {
                if *existing == CompilePriority::Prebuild && priority == CompilePriority::Live {
                    *existing = CompilePriority::Live;
                    queued.push(key);
                }
            } else {
                self.in_flight.extend([(key, priority)]);
                queued.push(key);
            }
        }
        if queued.is_empty() {
            return Some(self);
        }
        let link = match &mut self.worker {
            Some(link) => link,
            None => self.worker.insert(CompilerLink::start(pipelines)?),
        };
        let delivered = queued.into_iter().all(|key| {
            let command = match priority {
                CompilePriority::Live => CompileCommand::Live(key),
                CompilePriority::Prebuild => CompileCommand::Prebuild(key),
            };
            link.commands.deliver(command).is_ok()
        }) && link.wakes.deliver(CompileWake).is_ok();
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
            commands,
            wakes,
            thread,
        } = self;
        drop(replies);
        drop(commands);
        drop(wakes);
        drop(thread);
    }

    fn start(pipelines: &Pipelines) -> Option<Self> {
        let (wakes, wake_inbox) = mailbox();
        let (commands, command_inbox) = mailbox();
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
        let started = spawn_background("lavashell-pipeline-compiler", wake_inbox, move || {
            Ok(PipelineCompiler::new(
                shared,
                built_pipelines,
                command_inbox,
                replies_to,
            ))
        });
        match started {
            Ok(handle) => Some(Self {
                replies,
                commands,
                wakes,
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
