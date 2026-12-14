// SPDX-License-Identifier: GPL-3.0-only
use super::*;
use crate::VulkanDrawError;
use crate::output_encode::OutputTexels;
use crate::pipelines::TargetFormat;
use crate::test_device::{DeviceTestFailure, open_test_device};
use lavashell_actor::{JoinError, SpawnError, mailbox};
use lavashell_draw::{BlendMode, Program, ProgramId, ProgramLayer, ReadsCoverage};
use lavashell_draw_shaders::{
    BlendRoute, BlurStep, Brushing, MenuGroup, ProgramBrushing, ShaderGroup,
};
use lavashell_vulkan::PipelineCache;

struct UnregisteredTestProgram;

impl Program for UnregisteredTestProgram {
    type Parameters = [f32; 4];
    type Element = ();
    type Reads = ReadsCoverage;
}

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
    #[error("expected a built pipeline reply")]
    UnexpectedFailureReply,
}

fn built_keys(replies: Vec<CompileReply>) -> Result<Vec<PipelineKey>, CompileTestFailure> {
    replies
        .into_iter()
        .map(|reply| match reply {
            CompileReply::Built(key, _) => Ok(key),
            CompileReply::Failed(_) => Err(CompileTestFailure::UnexpectedFailureReply),
        })
        .collect()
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
    commands_rx: Receiver<CompileCommand>,
    wakes_rx: Receiver<CompileWake>,
    replies_tx: Sender<CompileReply>,
}

fn controlled_compiler() -> ControlledCompiler {
    let (commands_tx, commands_rx) = mailbox();
    let (wakes_tx, wakes_rx) = mailbox();
    let (replies_tx, replies_rx) = mailbox();
    let mut compiler = AsyncCompiler::new();
    compiler.worker = Some(CompilerLink {
        replies: replies_rx,
        commands: commands_tx,
        wakes: wakes_tx,
        thread: CompilerThread { handle: None },
    });
    ControlledCompiler {
        compiler,
        commands_rx,
        wakes_rx,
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
    let (commands_tx, commands_rx) = mailbox();
    let (replies_tx, replies_rx) = mailbox();
    let mut compiler = PipelineCompiler::new(worker_pipelines, copied, commands_rx, replies_tx);

    let rects = shape_key(MenuGroup::Rects.group());
    let curves = shape_key(MenuGroup::Curves.group());
    commands_tx.deliver(CompileCommand::Live(rects))?;
    commands_tx.deliver(CompileCommand::Live(curves))?;

    assert_eq!(compiler.step()?, StepOutcome::Processed);
    let built_after_first = worker_cache.pipelines_built();
    assert_ne!(built_after_first, 0);
    assert_eq!(cache.pipelines_built(), 0);
    assert_eq!(built_keys(replies_rx.take_arrived()?)?, vec![rects]);

    assert_eq!(compiler.step()?, StepOutcome::Processed);
    let built_after_second = worker_cache.pipelines_built();
    assert!(built_after_second > built_after_first);
    assert_eq!(cache.pipelines_built(), built_after_second);
    assert_eq!(built_keys(replies_rx.take_arrived()?)?, vec![curves]);
    assert_eq!(compiler.step()?, StepOutcome::Idle);
    Ok(())
}

#[test]
fn live_frame_requests_preempt_queued_startup_prebuild_keys() -> Result<(), CompileTestFailure> {
    let device = open_test_device()?;
    let cache = PipelineCache::new(&device, None)?;
    let main_pipelines = Pipelines::new(&cache, &ProgramLayer::default())?;
    let copied = cache.copied()?;
    let worker_cache = Arc::clone(copied.cache());
    let worker_pipelines = main_pipelines.sharing_shapes(copied.cache());
    let (commands_tx, commands_rx) = mailbox();
    let (replies_tx, replies_rx) = mailbox();
    let mut compiler = PipelineCompiler::new(worker_pipelines, copied, commands_rx, replies_tx);

    let prebuild_a = shape_key(MenuGroup::Rects.group());
    let prebuild_b = shape_key(MenuGroup::Curves.group());
    let live_urgent = shape_key(MenuGroup::Gradients.group());
    commands_tx.deliver(CompileCommand::Prebuild(prebuild_a))?;
    commands_tx.deliver(CompileCommand::Prebuild(prebuild_b))?;
    commands_tx.deliver(CompileCommand::Live(live_urgent))?;
    commands_tx.deliver(CompileCommand::Live(prebuild_b))?;

    assert_eq!(compiler.step()?, StepOutcome::Processed);
    assert_eq!(compiler.step()?, StepOutcome::Processed);
    assert_eq!(compiler.step()?, StepOutcome::Processed);
    assert_eq!(compiler.step()?, StepOutcome::Idle);

    assert_eq!(
        built_keys(replies_rx.take_arrived()?)?,
        vec![live_urgent, prebuild_b, prebuild_a]
    );
    assert_eq!(worker_cache.pipelines_built(), 3);
    assert_eq!(cache.pipelines_built(), 3);
    Ok(())
}

#[test]
fn already_built_notice_skips_queued_prebuild_keys_without_compiling()
-> Result<(), CompileTestFailure> {
    let device = open_test_device()?;
    let cache = PipelineCache::new(&device, None)?;
    let main_pipelines = Pipelines::new(&cache, &ProgramLayer::default())?;
    let copied = cache.copied()?;
    let worker_cache = Arc::clone(copied.cache());
    let worker_pipelines = main_pipelines.sharing_shapes(copied.cache());
    let (commands_tx, commands_rx) = mailbox();
    let (replies_tx, replies_rx) = mailbox();
    let mut compiler = PipelineCompiler::new(worker_pipelines, copied, commands_rx, replies_tx);

    let skipped = shape_key(MenuGroup::Rects.group());
    let kept = shape_key(MenuGroup::Curves.group());
    commands_tx.deliver(CompileCommand::Prebuild(skipped))?;
    commands_tx.deliver(CompileCommand::Prebuild(kept))?;
    commands_tx.deliver(CompileCommand::AlreadyBuilt(skipped))?;

    assert_eq!(compiler.step()?, StepOutcome::Processed);
    assert_eq!(compiler.step()?, StepOutcome::Idle);

    assert_eq!(built_keys(replies_rx.take_arrived()?)?, vec![kept]);
    assert_eq!(worker_cache.pipelines_built(), 1);
    assert_eq!(cache.pipelines_built(), 1);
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
    let (commands_tx, commands_rx) = mailbox();
    let (replies_tx, replies_rx) = mailbox();
    let mut compiler = PipelineCompiler::new(worker_pipelines, copied, commands_rx, replies_tx);
    drop(replies_rx);

    let first = shape_key(MenuGroup::Rects.group());
    let second = shape_key(MenuGroup::Curves.group());
    commands_tx.deliver(CompileCommand::Live(first))?;
    commands_tx.deliver(CompileCommand::Live(second))?;
    assert_eq!(compiler.handle(CompileWake)?, Flow::Stop);
    let built_before_drop = worker_cache.pipelines_built();
    assert_eq!(built_before_drop, 1);
    assert_eq!(cache.pipelines_built(), 0);

    drop(compiler);
    assert_eq!(cache.pipelines_built(), built_before_drop);
    Ok(())
}

#[test]
fn async_compiler_promotes_prebuild_to_live_and_tracks_mark_built_and_adoption()
-> Result<(), CompileTestFailure> {
    let device = open_test_device()?;
    let renderer_cache = PipelineCache::new(&device, None)?;
    let mut pipelines = Pipelines::new(&renderer_cache, &ProgramLayer::default())?;
    let copied = renderer_cache.copied()?;
    let worker_cache = Arc::clone(copied.cache());
    let ControlledCompiler {
        compiler,
        commands_rx,
        wakes_rx,
        replies_tx,
    } = controlled_compiler();

    let rects = shape_key(MenuGroup::Rects.group());
    let curves = shape_key(MenuGroup::Curves.group());
    let gradients = shape_key(MenuGroup::Gradients.group());
    let compiler = compiler
        .prebuild(&pipelines, vec![rects, curves, gradients])
        .ok_or(CompileTestFailure::CompilerStopped)?;
    assert!(compiler.is_in_flight(rects));
    assert!(compiler.is_in_flight(curves));
    assert!(compiler.is_in_flight(gradients));

    let compiler = compiler
        .request(&pipelines, vec![curves])
        .ok_or(CompileTestFailure::CompilerStopped)?;
    let compiler = compiler
        .mark_built(&[gradients])
        .ok_or(CompileTestFailure::CompilerStopped)?;
    assert!(!compiler.is_in_flight(gradients));

    let queued = commands_rx.take_arrived()?;
    assert_eq!(
        queued,
        vec![
            CompileCommand::Prebuild(rects),
            CompileCommand::Prebuild(curves),
            CompileCommand::Prebuild(gradients),
            CompileCommand::Live(curves),
            CompileCommand::AlreadyBuilt(gradients),
        ]
    );
    assert!(!wakes_rx.take_arrived()?.is_empty());

    let mut worker_pipelines = pipelines.sharing_shapes(&worker_cache);
    worker_pipelines.prepare([curves])?;
    let curves_pipeline = Arc::clone(worker_pipelines.pipeline(curves)?);
    replies_tx.deliver(CompileReply::Built(curves, curves_pipeline))?;
    let compiler = compiler
        .adopt_replies(&mut pipelines)
        .ok_or(CompileTestFailure::CompilerStopped)?;
    assert!(pipelines.is_built(curves));
    assert!(!pipelines.is_built(rects));
    assert!(compiler.has_in_flight());
    assert_eq!(renderer_cache.pipelines_built(), 0);

    worker_pipelines.prepare([rects])?;
    let rects_pipeline = Arc::clone(worker_pipelines.pipeline(rects)?);
    replies_tx.deliver(CompileReply::Built(rects, rects_pipeline))?;
    let compiler = compiler
        .adopt_replies(&mut pipelines)
        .ok_or(CompileTestFailure::CompilerStopped)?;
    assert!(pipelines.is_built(rects));
    assert!(!compiler.has_in_flight());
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
    let (wakes_tx, wakes_rx) = mailbox();
    let (commands_tx, commands_rx) = mailbox();
    let (replies_tx, replies_rx) = mailbox();
    let rects = shape_key(MenuGroup::Rects.group());
    let curves = shape_key(MenuGroup::Curves.group());
    commands_tx.deliver(CompileCommand::Live(rects))?;
    commands_tx.deliver(CompileCommand::Live(curves))?;
    wakes_tx.deliver(CompileWake)?;
    drop(replies_rx);

    let handle = spawn_background("lavashell-test-compiler-cancel", wakes_rx, move || {
        Ok(PipelineCompiler::new(
            worker_pipelines,
            copied,
            commands_rx,
            replies_tx,
        ))
    })?;
    drop(commands_tx);
    drop(wakes_tx);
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
fn worker_prebuilds_every_persistable_pipeline_kind_and_merges_before_adoption()
-> Result<(), CompileTestFailure> {
    let device = open_test_device()?;
    let renderer_cache = PipelineCache::new(&device, None)?;
    let mut pipelines = Pipelines::new(&renderer_cache, &ProgramLayer::default())?;
    let keys = vec![
        shape_key(MenuGroup::Rects.group()),
        PipelineKey::Blur(BlurStep::Downsample, TargetFormat::Rgba8Srgb),
        PipelineKey::Copy(TargetFormat::Rgba8Srgb),
        PipelineKey::Encode(OutputTexels::Rgba8Srgb),
        PipelineKey::Decode,
        PipelineKey::HalveLevel,
        PipelineKey::PlaceLevel,
    ];
    let compiler = AsyncCompiler::new()
        .prebuild(&pipelines, keys.clone())
        .ok_or(CompileTestFailure::CompilerStopped)?;
    let replies = &compiler
        .worker
        .as_ref()
        .ok_or(CompileTestFailure::CompilerStopped)?
        .replies;
    let mut received = Vec::new();
    while received.len() < keys.len() {
        received.extend(replies.take()?);
    }
    assert_eq!(renderer_cache.pipelines_built(), u64::try_from(keys.len())?);
    for &key in &keys {
        assert!(!pipelines.is_built(key));
    }
    let adopted = received
        .into_iter()
        .map(|reply| match reply {
            CompileReply::Built(key, pipeline) => Ok((key, pipeline)),
            CompileReply::Failed(_) => Err(CompileTestFailure::UnexpectedFailureReply),
        })
        .collect::<Result<Vec<_>, _>>()?;
    pipelines.adopt(adopted);
    for key in keys {
        assert!(pipelines.is_built(key));
    }
    drop(compiler);
    Ok(())
}

#[test]
fn prebuild_failure_is_isolated_clears_in_flight_and_keeps_worker_alive()
-> Result<(), CompileTestFailure> {
    let device = open_test_device()?;
    let cache = PipelineCache::new(&device, None)?;
    let mut main_pipelines = Pipelines::new(&cache, &ProgramLayer::default())?;
    let copied = cache.copied()?;
    let worker_pipelines = main_pipelines.sharing_shapes(copied.cache());
    let (commands_tx, commands_rx) = mailbox();
    let (replies_tx, replies_rx) = mailbox();
    let mut compiler = PipelineCompiler::new(worker_pipelines, copied, commands_rx, replies_tx);

    let bad_key = PipelineKey::Program(
        ProgramId::of::<UnregisteredTestProgram>(),
        ProgramBrushing::Covered,
    );
    let good_key = shape_key(MenuGroup::Rects.group());
    commands_tx.deliver(CompileCommand::Prebuild(bad_key))?;
    commands_tx.deliver(CompileCommand::Prebuild(good_key))?;

    assert_eq!(compiler.step()?, StepOutcome::Processed);
    assert_eq!(compiler.step()?, StepOutcome::Processed);
    assert_eq!(compiler.step()?, StepOutcome::Idle);
    assert_eq!(cache.pipelines_built(), 1);

    let replies = replies_rx.take_arrived()?;
    assert_eq!(replies.len(), 2);
    assert!(matches!(replies[0], CompileReply::Failed(key) if key == bad_key));
    assert!(matches!(replies[1], CompileReply::Built(key, _) if key == good_key));

    let ControlledCompiler {
        compiler: async_compiler,
        commands_rx: async_commands_rx,
        wakes_rx: async_wakes_rx,
        replies_tx: async_replies_tx,
    } = controlled_compiler();
    let async_compiler = async_compiler
        .prebuild(&main_pipelines, vec![bad_key, good_key])
        .ok_or(CompileTestFailure::CompilerStopped)?;
    assert!(async_compiler.is_in_flight(bad_key));
    assert!(async_compiler.is_in_flight(good_key));
    assert_eq!(async_commands_rx.take_arrived()?.len(), 2);
    assert!(!async_wakes_rx.take_arrived()?.is_empty());

    for reply in replies {
        async_replies_tx.deliver(reply)?;
    }
    let async_compiler = async_compiler
        .adopt_replies(&mut main_pipelines)
        .ok_or(CompileTestFailure::CompilerStopped)?;
    assert!(!async_compiler.has_in_flight());
    assert!(!main_pipelines.is_built(bad_key));
    assert!(main_pipelines.is_built(good_key));

    commands_tx.deliver(CompileCommand::Live(bad_key))?;
    assert!(matches!(
        compiler.step(),
        Err(CompileFailure::Build(DrawError::UnregisteredProgram { .. }))
    ));
    Ok(())
}
