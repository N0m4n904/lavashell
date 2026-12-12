// SPDX-License-Identifier: GPL-3.0-only
use super::*;
use crate::VulkanDrawError;
use crate::pipelines::TargetFormat;
use crate::test_device::{DeviceTestFailure, open_test_device};
use lavashell_actor::mailbox;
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
    #[error("the test mailbox closed unexpectedly")]
    MailboxClosed(#[from] Closed),
    #[error("expected an async compiler to remain active")]
    CompilerStopped,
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
    worker_cache: Arc<PipelineCache>,
}

fn controlled_compiler(
    cache: &Arc<PipelineCache>,
) -> Result<ControlledCompiler, CompileTestFailure> {
    let copied = cache.copied()?;
    let worker_cache = Arc::clone(copied.cache());
    let (requests_tx, requests_rx) = mailbox();
    let (replies_tx, replies_rx) = mailbox();
    let mut compiler = AsyncCompiler::new();
    compiler.worker = Some(CompilerLink {
        replies: replies_rx,
        requests: requests_tx,
        thread: CompilerThread {
            handle: None,
            built_pipelines: copied,
        },
    });
    Ok(ControlledCompiler {
        compiler,
        requests_rx,
        replies_tx,
        worker_cache,
    })
}

#[test]
fn compiler_builds_each_key_and_sends_an_incremental_reply_per_pipeline()
-> Result<(), CompileTestFailure> {
    let device = open_test_device()?;
    let cache = PipelineCache::new(&device, None)?;
    let main_pipelines = Pipelines::new(&cache, &ProgramLayer::default())?;
    let copied = cache.copied()?;
    let worker_pipelines = main_pipelines.sharing_shapes(copied.cache());
    let (replies_tx, replies_rx) = mailbox();
    let mut compiler = PipelineCompiler::new(worker_pipelines, replies_tx);

    let rects = shape_key(MenuGroup::Rects.group());
    let curves = shape_key(MenuGroup::Curves.group());
    assert_eq!(
        compiler.handle(CompileRequest::Build(rects))?,
        Flow::Continue
    );
    assert_eq!(
        compiler.handle(CompileRequest::Build(curves))?,
        Flow::Continue
    );

    let compiled_keys: Vec<PipelineKey> = replies_rx
        .take_arrived()?
        .into_iter()
        .map(|CompileReply::Built(key, _)| key)
        .collect();
    assert_eq!(compiled_keys, vec![rects, curves]);
    Ok(())
}

#[test]
fn compile_requests_append_in_mailbox_without_overwriting_earlier_keys()
-> Result<(), CompileTestFailure> {
    let (tx, rx) = mailbox::<CompileRequest>();
    let first = shape_key(MenuGroup::Rects.group());
    let second = shape_key(MenuGroup::Curves.group());
    tx.push(CompileRequest::Build(first))?;
    tx.push(CompileRequest::Build(second))?;

    let arrived: Vec<PipelineKey> = rx
        .take_arrived()?
        .into_iter()
        .map(|CompileRequest::Build(key)| key)
        .collect();
    assert_eq!(arrived, vec![first, second]);
    Ok(())
}

#[test]
fn compiler_stops_cleanly_when_reply_receiver_is_dropped() -> Result<(), CompileTestFailure> {
    let device = open_test_device()?;
    let cache = PipelineCache::new(&device, None)?;
    let main_pipelines = Pipelines::new(&cache, &ProgramLayer::default())?;
    let copied = cache.copied()?;
    let worker_pipelines = main_pipelines.sharing_shapes(copied.cache());
    let (replies_tx, replies_rx) = mailbox();
    let mut compiler = PipelineCompiler::new(worker_pipelines, replies_tx);
    drop(replies_rx);

    let key = shape_key(MenuGroup::Rects.group());
    assert_eq!(compiler.handle(CompileRequest::Build(key))?, Flow::Stop);
    Ok(())
}

#[test]
fn async_compiler_adopts_replies_incrementally_and_merges_cache_once_batch_finishes()
-> Result<(), CompileTestFailure> {
    let device = open_test_device()?;
    let renderer_cache = PipelineCache::new(&device, None)?;
    let mut pipelines = Pipelines::new(&renderer_cache, &ProgramLayer::default())?;
    let ControlledCompiler {
        compiler,
        requests_rx,
        replies_tx,
        worker_cache,
    } = controlled_compiler(&renderer_cache)?;

    let rects = shape_key(MenuGroup::Rects.group());
    let curves = shape_key(MenuGroup::Curves.group());
    let compiler = compiler
        .request(&pipelines, vec![rects, curves])
        .ok_or(CompileTestFailure::CompilerStopped)?;
    assert_eq!(requests_rx.take_arrived()?.len(), 2);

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
    let built_after_second = worker_cache.pipelines_built();
    assert!(built_after_second > built_after_first);
    let curves_pipeline = Arc::clone(worker_pipelines.pipeline(curves)?);
    replies_tx.push(CompileReply::Built(curves, curves_pipeline))?;
    let compiler = compiler
        .adopt_replies(&mut pipelines)
        .ok_or(CompileTestFailure::CompilerStopped)?;
    assert!(pipelines.is_built(curves));
    assert!(!compiler.has_in_flight());
    assert_eq!(renderer_cache.pipelines_built(), built_after_second);
    Ok(())
}

#[test]
fn async_compiler_merges_built_pipelines_on_stop_and_drop_while_another_key_is_pending()
-> Result<(), CompileTestFailure> {
    let device = open_test_device()?;

    let stop_cache = PipelineCache::new(&device, None)?;
    let mut stop_pipelines = Pipelines::new(&stop_cache, &ProgramLayer::default())?;
    let ControlledCompiler {
        compiler,
        requests_rx,
        replies_tx,
        worker_cache,
    } = controlled_compiler(&stop_cache)?;
    let rects = shape_key(MenuGroup::Rects.group());
    let curves = shape_key(MenuGroup::Curves.group());
    let compiler = compiler
        .request(&stop_pipelines, vec![rects, curves])
        .ok_or(CompileTestFailure::CompilerStopped)?;
    assert_eq!(requests_rx.take_arrived()?.len(), 2);

    let mut worker_pipelines = stop_pipelines.sharing_shapes(&worker_cache);
    worker_pipelines.prepare([rects])?;
    let built_before_stop = worker_cache.pipelines_built();
    assert_ne!(built_before_stop, 0);
    assert_eq!(stop_cache.pipelines_built(), 0);

    drop(replies_tx);
    assert!(compiler.adopt_replies(&mut stop_pipelines).is_none());
    assert_eq!(stop_cache.pipelines_built(), built_before_stop);

    let drop_cache = PipelineCache::new(&device, None)?;
    let drop_pipelines = Pipelines::new(&drop_cache, &ProgramLayer::default())?;
    let ControlledCompiler {
        compiler,
        requests_rx,
        replies_tx,
        worker_cache,
    } = controlled_compiler(&drop_cache)?;
    let compiler = compiler
        .request(&drop_pipelines, vec![rects, curves])
        .ok_or(CompileTestFailure::CompilerStopped)?;
    assert_eq!(requests_rx.take_arrived()?.len(), 2);

    let mut worker_pipelines = drop_pipelines.sharing_shapes(&worker_cache);
    worker_pipelines.prepare([rects])?;
    let built_before_drop = worker_cache.pipelines_built();
    assert_ne!(built_before_drop, 0);
    assert_eq!(drop_cache.pipelines_built(), 0);

    drop(compiler);
    assert_eq!(drop_cache.pipelines_built(), built_before_drop);
    drop(replies_tx);
    Ok(())
}
