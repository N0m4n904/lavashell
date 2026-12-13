// SPDX-License-Identifier: GPL-3.0-only
use super::*;
use crate::VulkanDrawError;
use crate::pipelines::TargetFormat;
use crate::test_device::{DeviceTestFailure, open_test_device};
use lavashell_actor::{JoinError, SpawnError, mailbox};
use lavashell_draw::{BlendMode, ProgramLayer};
use lavashell_draw_shaders::{BlendRoute, Brushing, MenuGroup, ShaderGroup};
use lavashell_vulkan::PipelineCache;

#[derive(Debug, thiserror::Error)]
enum CompileTestFailure {
    #[error(transparent)]
    Device(#[from] DeviceTestFailure),
    #[error(transparent)]
    Backend(#[from] VulkanDrawError),
    #[error(transparent)]
    Vulkan(#[from] lavashell_vulkan::Error),
    #[error(transparent)]
    Draw(#[from] DrawError),
    #[error(transparent)]
    Compile(#[from] CompileFailure),
    #[error("the compiler worker could not start")]
    Spawn(#[from] SpawnError<CompileFailure>),
    #[error("the compiler worker failed before finishing")]
    Join(#[from] JoinError<CompileFailure>),
    #[error("the test mailbox closed unexpectedly")]
    MailboxClosed(#[from] Closed),
    #[error("expected an async compiler to remain active")]
    CompilerStopped,
    #[error("a test count exceeded its integer range")]
    Range(#[from] std::num::TryFromIntError),
}

const fn shape_key(group: ShaderGroup) -> PipelineKey {
    PipelineKey::Draw(
        Brushing::Shape,
        BlendRoute::SingleSource(BlendMode::SrcOver),
        group,
        TargetFormat::Rgba16F,
    )
}

struct ControlledCompiler {
    compiler: AsyncCompiler,
    requests_rx: Receiver<CompileRequest>,
    replies_tx: Sender<CompileReply>,
}

fn controlled_compiler() -> ControlledCompiler {
    let (requests_tx, requests_rx) = mailbox();
    let (replies_tx, replies_rx) = mailbox();
    let mut compiler = AsyncCompiler::new();
    compiler.worker = Some(CompilerLink {
        replies: replies_rx,
        requests: requests_tx,
        thread: CompilerThread { handle: None },
    });
    ControlledCompiler {
        compiler,
        requests_rx,
        replies_tx,
    }
}

#[test]
fn compiler_builds_each_key_sends_incremental_replies_and_batches_merge_until_batch_end()
-> Result<(), CompileTestFailure> {
    let device = open_test_device()?;
    let cache = PipelineCache::new(&device, None)?;
    let main_pipelines = Pipelines::new(&cache, &ProgramLayer::default())?;
    let copied = cache.copied()?;
    let worker_cache = Arc::clone(copied.cache());
    let worker_pipelines = main_pipelines.sharing_shapes(copied.cache());
    let (replies_tx, replies_rx) = mailbox();
    let mut compiler = PipelineCompiler::new(worker_pipelines, copied, replies_tx);

    let rects = shape_key(MenuGroup::Rects.group());
    let curves = shape_key(MenuGroup::Curves.group());
    assert_eq!(
        compiler.handle(CompileRequest::Build(rects))?,
        Flow::Continue
    );
    let built_after_first = worker_cache.pipelines_built();
    assert_ne!(built_after_first, 0);
    assert_eq!(cache.pipelines_built(), 0);
    let first_reply: Vec<PipelineKey> = replies_rx
        .take_arrived()?
        .into_iter()
        .map(|CompileReply::Built(key, _)| key)
        .collect();
    assert_eq!(first_reply, vec![rects]);

    assert_eq!(
        compiler.handle(CompileRequest::BuildAndMerge(curves))?,
        Flow::Continue
    );
    let built_after_second = worker_cache.pipelines_built();
    assert!(built_after_second > built_after_first);
    assert_eq!(cache.pipelines_built(), built_after_second);
    let second_reply: Vec<PipelineKey> = replies_rx
        .take_arrived()?
        .into_iter()
        .map(|CompileReply::Built(key, _)| key)
        .collect();
    assert_eq!(second_reply, vec![curves]);
    Ok(())
}

#[test]
fn compile_requests_append_in_mailbox_without_overwriting_earlier_keys()
-> Result<(), CompileTestFailure> {
    let (tx, rx) = mailbox::<CompileRequest>();
    let first = shape_key(MenuGroup::Rects.group());
    let second = shape_key(MenuGroup::Curves.group());
    tx.push(CompileRequest::Build(first))?;
    tx.push(CompileRequest::BuildAndMerge(second))?;

    let arrived: Vec<(PipelineKey, bool)> = rx
        .take_arrived()?
        .into_iter()
        .map(|request| match request {
            CompileRequest::Build(key) => (key, false),
            CompileRequest::BuildAndMerge(key) => (key, true),
        })
        .collect();
    assert_eq!(arrived, vec![(first, false), (second, true)]);
    Ok(())
}

#[test]
fn compiler_stops_cleanly_and_merges_built_pipelines_on_drop_when_reply_receiver_is_dropped()
-> Result<(), CompileTestFailure> {
    let device = open_test_device()?;
    let cache = PipelineCache::new(&device, None)?;
    let main_pipelines = Pipelines::new(&cache, &ProgramLayer::default())?;
    let copied = cache.copied()?;
    let worker_cache = Arc::clone(copied.cache());
    let worker_pipelines = main_pipelines.sharing_shapes(copied.cache());
    let (replies_tx, replies_rx) = mailbox();
    let mut compiler = PipelineCompiler::new(worker_pipelines, copied, replies_tx);
    drop(replies_rx);

    let key = shape_key(MenuGroup::Rects.group());
    assert_eq!(compiler.handle(CompileRequest::Build(key))?, Flow::Stop);
    let built_before_drop = worker_cache.pipelines_built();
    assert_ne!(built_before_drop, 0);
    assert_eq!(cache.pipelines_built(), 0);

    drop(compiler);
    assert_eq!(cache.pipelines_built(), built_before_drop);
    Ok(())
}

#[test]
fn async_compiler_batches_requests_and_adopts_replies_without_merging_on_render_thread()
-> Result<(), CompileTestFailure> {
    let device = open_test_device()?;
    let renderer_cache = PipelineCache::new(&device, None)?;
    let mut pipelines = Pipelines::new(&renderer_cache, &ProgramLayer::default())?;
    let copied = renderer_cache.copied()?;
    let worker_cache = Arc::clone(copied.cache());
    let ControlledCompiler {
        compiler,
        requests_rx,
        replies_tx,
    } = controlled_compiler();

    let rects = shape_key(MenuGroup::Rects.group());
    let curves = shape_key(MenuGroup::Curves.group());
    let compiler = compiler
        .request(&pipelines, vec![rects, curves])
        .ok_or(CompileTestFailure::CompilerStopped)?;
    let queued: Vec<(PipelineKey, bool)> = requests_rx
        .take_arrived()?
        .into_iter()
        .map(|request| match request {
            CompileRequest::Build(key) => (key, false),
            CompileRequest::BuildAndMerge(key) => (key, true),
        })
        .collect();
    assert_eq!(queued, vec![(rects, false), (curves, true)]);

    let mut worker_pipelines = pipelines.sharing_shapes(&worker_cache);
    worker_pipelines.prepare([rects])?;
    let built_after_first = worker_cache.pipelines_built();
    assert_ne!(built_after_first, 0);
    assert_eq!(renderer_cache.pipelines_built(), 0);

    let rects_pipeline = Arc::clone(worker_pipelines.pipeline(rects)?);
    replies_tx.push(CompileReply::Built(rects, rects_pipeline))?;
    let compiler = compiler
        .adopt_replies(&mut pipelines)
        .ok_or(CompileTestFailure::CompilerStopped)?;
    assert!(pipelines.is_built(rects));
    assert!(!pipelines.is_built(curves));
    assert!(compiler.has_in_flight());
    assert_eq!(renderer_cache.pipelines_built(), 0);

    worker_pipelines.prepare([curves])?;
    assert!(worker_cache.pipelines_built() > built_after_first);
    let curves_pipeline = Arc::clone(worker_pipelines.pipeline(curves)?);
    replies_tx.push(CompileReply::Built(curves, curves_pipeline))?;
    let compiler = compiler
        .adopt_replies(&mut pipelines)
        .ok_or(CompileTestFailure::CompilerStopped)?;
    assert!(pipelines.is_built(curves));
    assert!(!compiler.has_in_flight());
    assert_eq!(renderer_cache.pipelines_built(), 0);
    drop(copied);
    Ok(())
}

#[test]
fn worker_stops_without_draining_queued_backlog_and_merges_built_pipelines_on_drop()
-> Result<(), CompileTestFailure> {
    let device = open_test_device()?;
    let cache = PipelineCache::new(&device, None)?;
    let pipelines = Pipelines::new(&cache, &ProgramLayer::default())?;
    let copied = cache.copied()?;
    let worker_cache = Arc::clone(copied.cache());
    let worker_pipelines = pipelines.sharing_shapes(copied.cache());
    let (requests_tx, requests_rx) = mailbox();
    let (replies_tx, replies_rx) = mailbox();
    let rects = shape_key(MenuGroup::Rects.group());
    let curves = shape_key(MenuGroup::Curves.group());
    requests_tx.push(CompileRequest::Build(rects))?;
    requests_tx.push(CompileRequest::BuildAndMerge(curves))?;
    drop(replies_rx);

    let handle = spawn_background("lavashell-test-compiler-cancel", requests_rx, move || {
        Ok(PipelineCompiler::new(worker_pipelines, copied, replies_tx))
    })?;
    drop(requests_tx);
    handle.join()?;

    assert_eq!(worker_cache.pipelines_built(), 1);
    assert_eq!(cache.pipelines_built(), 1);

    let drop_cache = PipelineCache::new(&device, None)?;
    let drop_pipelines = Pipelines::new(&drop_cache, &ProgramLayer::default())?;
    let compiler = AsyncCompiler::new()
        .request(&drop_pipelines, vec![rects, curves])
        .ok_or(CompileTestFailure::CompilerStopped)?;
    let first_built = compiler
        .worker
        .as_ref()
        .ok_or(CompileTestFailure::CompilerStopped)?
        .replies
        .take()?;
    assert!(!first_built.is_empty());
    drop(compiler);
    assert!(drop_cache.pipelines_built() >= u64::try_from(first_built.len())?);
    Ok(())
}

#[test]
fn worker_merges_built_pipelines_on_worker_thread_before_adoption() -> Result<(), CompileTestFailure>
{
    let device = open_test_device()?;
    let renderer_cache = PipelineCache::new(&device, None)?;
    let mut pipelines = Pipelines::new(&renderer_cache, &ProgramLayer::default())?;
    let copied = renderer_cache.copied()?;
    let worker_cache = Arc::clone(copied.cache());
    let worker_pipelines = pipelines.sharing_shapes(copied.cache());
    let (requests_tx, requests_rx) = mailbox();
    let (replies_tx, replies_rx) = mailbox();
    let rects = shape_key(MenuGroup::Rects.group());
    let curves = shape_key(MenuGroup::Curves.group());
    let handle = spawn_background("lavashell-test-compiler-merge", requests_rx, move || {
        Ok(PipelineCompiler::new(worker_pipelines, copied, replies_tx))
    })?;
    requests_tx.push(CompileRequest::Build(rects))?;
    requests_tx.push(CompileRequest::BuildAndMerge(curves))?;

    let mut received = Vec::new();
    while received.len() < 2 {
        received.extend(replies_rx.take()?);
    }
    assert!(!pipelines.is_built(rects));
    assert!(!pipelines.is_built(curves));
    assert_eq!(
        renderer_cache.pipelines_built(),
        worker_cache.pipelines_built()
    );
    assert_eq!(renderer_cache.pipelines_built(), 2);

    pipelines.adopt(
        received
            .into_iter()
            .map(|CompileReply::Built(key, pipeline)| (key, pipeline))
            .collect(),
    );
    assert!(pipelines.is_built(rects));
    assert!(pipelines.is_built(curves));
    drop(replies_rx);
    drop(requests_tx);
    handle.join()?;
    Ok(())
}
