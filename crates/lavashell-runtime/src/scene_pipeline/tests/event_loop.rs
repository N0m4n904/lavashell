// SPDX-License-Identifier: GPL-3.0-only
use super::*;
use crate::test_event_loop::{SteppedEventLoop, WakeOrder};
use lavashell_actor::{EventLoop, SteppedClock};
use lavashell_core::scene::tree::{Group, Node};
use std::rc::Rc;

struct LoopPipeline {
    event_loop: Rc<SteppedEventLoop>,
    pipeline: ScenePipeline,
    reports: mpsc::Receiver<BuilderReport>,
    intake_opened: mpsc::Receiver<()>,
}

fn start_on_event_loop() -> Result<LoopPipeline, Error> {
    let clock = SteppedClock::starting_at(Duration::ZERO);
    let event_loop = Rc::new(SteppedEventLoop::new(
        clock.clone(),
        WakeOrder::FirstWokenFirst,
    ));
    let (reports, received) = mpsc::channel();
    let (wakes, intake_opened) = mpsc::channel();
    let observer = move |report: BuilderReport| match reports.send(report) {
        Ok(()) => Ok(()),
        Err(mpsc::SendError(_)) => Err(Closed),
    };
    let on_intake_open = Outlet::new(move |()| match wakes.send(()) {
        Ok(()) => Ok(()),
        Err(mpsc::SendError(())) => Err(Closed),
    });
    let home = ActorHome::EventLoop(Rc::clone(&event_loop) as Rc<dyn EventLoop>);
    let pipeline = ScenePipeline::start_with_hints(
        &home,
        Box::new(observer),
        &clock,
        None,
        Some(on_intake_open),
    )?;
    event_loop.run_until_idle();
    Ok(LoopPipeline {
        event_loop,
        pipeline,
        reports: received,
        intake_opened,
    })
}

fn built_sequences(reports: &mpsc::Receiver<BuilderReport>) -> Vec<Option<FrameSequence>> {
    (reports.try_iter())
        .filter_map(|report| match report {
            BuilderReport::Built { sequence, .. } => Some(sequence),
            BuilderReport::StateChanged { .. } | BuilderReport::Restart { .. } => None,
        })
        .collect()
}

fn insert_group(
    pipeline: &mut ScenePipeline,
    id: u64,
    parent: Option<u64>,
    sequence: u64,
) -> TestResult {
    let mut sink = pipeline.sink(surface()?, Some(FrameSequence(sequence)));
    sink.change(Change::Insert {
        id: SceneNodeId(id),
        parent: parent.map(SceneNodeId),
        index: 0,
        node: Node::Group(Group::default()),
    })?;
    Ok(sink.end_frame()?)
}

#[test]
fn an_end_a_restart_and_a_retire_offered_to_a_closed_intake_wait_on_the_event_loop_until_the_builder_asks()
-> TestResult {
    let LoopPipeline {
        event_loop,
        mut pipeline,
        reports,
        intake_opened,
    } = start_on_event_loop()?;
    insert_group(&mut pipeline, 1, None, 1)?;
    event_loop.run_until_idle();
    assert_eq!(built_sequences(&reports), [Some(FrameSequence(1))]);
    pipeline
        .sink(surface()?, Some(FrameSequence(2)))
        .end_frame()?;
    insert_group(&mut pipeline, 2, Some(1), 3)?;
    insert_group(&mut pipeline, 3, Some(1), 4)?;
    assert_eq!(event_loop.take_woken_turn(), Some(()));
    assert_eq!(event_loop.woken_turns(), 1);
    assert!(!pipeline.intake_held());
    pipeline
        .sink(surface()?, Some(FrameSequence(5)))
        .end_frame()?;
    assert!(pipeline.intake_held());
    pipeline.sink(surface()?, None).restart()?;
    pipeline.retire(surface()?)?;
    assert_eq!(event_loop.woken_turns(), 1);
    assert_eq!(built_sequences(&reports), []);
    assert_eq!(intake_opened.try_iter().count(), 0);
    event_loop.run_until_idle();
    assert_eq!(
        built_sequences(&reports),
        [Some(FrameSequence(2)), Some(FrameSequence(4))]
    );
    assert_eq!(intake_opened.try_iter().count(), 1);
    pipeline.intake_opened();
    assert!(!pipeline.intake_held());
    pipeline
        .sink(surface()?, Some(FrameSequence(6)))
        .end_frame()?;
    event_loop.run_until_idle();
    let after_retire = until_built(&reports)?;
    assert!(after_retire.scene.is_empty());
    assert!(pipeline.end().is_none());
    Ok(())
}

#[test]
fn a_pipeline_whose_choreographer_ended_keeps_running_until_its_builder_ended_too() -> TestResult {
    let LoopPipeline {
        event_loop,
        mut pipeline,
        reports,
        ..
    } = start_on_event_loop()?;
    pipeline.request_stop();
    assert_eq!(event_loop.take_woken_turn(), Some(()));
    assert_eq!(event_loop.turns_left(), 1);
    assert!(pipeline.end().is_none());
    event_loop.run_until_idle();
    assert_eq!(event_loop.turns_left(), 0);
    assert!(matches!(pipeline.end(), Some(Ok(()))));
    assert_eq!(built_sequences(&reports), []);
    Ok(())
}

#[test]
fn a_pipeline_dropped_on_the_event_loop_stops_both_actors() -> TestResult {
    let LoopPipeline {
        event_loop,
        mut pipeline,
        reports,
        ..
    } = start_on_event_loop()?;
    insert_group(&mut pipeline, 1, None, 1)?;
    drop(pipeline);
    event_loop.run_until_idle();
    assert_eq!(event_loop.turns_left(), 0);
    assert_eq!(built_sequences(&reports), [Some(FrameSequence(1))]);
    Ok(())
}

#[test]
fn starting_without_an_intake_wake_never_latches_intake_held() -> TestResult {
    let clock = SteppedClock::starting_at(Duration::ZERO);
    let event_loop = Rc::new(SteppedEventLoop::new(
        clock.clone(),
        WakeOrder::FirstWokenFirst,
    ));
    let (reports, received) = mpsc::channel();
    let observer = move |report: BuilderReport| match reports.send(report) {
        Ok(()) => Ok(()),
        Err(mpsc::SendError(_)) => Err(Closed),
    };
    let home = ActorHome::EventLoop(Rc::clone(&event_loop) as Rc<dyn EventLoop>);
    let mut pipeline = ScenePipeline::start(&home, Box::new(observer), &clock)?;
    event_loop.run_until_idle();
    insert_group(&mut pipeline, 1, None, 1)?;
    event_loop.run_until_idle();
    pipeline
        .sink(surface()?, Some(FrameSequence(2)))
        .end_frame()?;
    insert_group(&mut pipeline, 2, Some(1), 3)?;
    assert_eq!(event_loop.take_woken_turn(), Some(()));
    pipeline
        .sink(surface()?, Some(FrameSequence(4)))
        .end_frame()?;
    assert!(!pipeline.intake_held());
    event_loop.run_until_idle();
    assert!(!pipeline.intake_held());
    assert_eq!(
        built_sequences(&received),
        [
            Some(FrameSequence(1)),
            Some(FrameSequence(2)),
            Some(FrameSequence(4)),
        ]
    );
    Ok(())
}
