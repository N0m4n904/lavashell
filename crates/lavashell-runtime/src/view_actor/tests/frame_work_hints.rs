// SPDX-License-Identifier: GPL-3.0-only
use super::frames::{configured, start_frame};
use super::*;
use crate::frame_report::FrameReport;
use crate::renderer_actor::{Rendered, RendererOutput};
use crate::scheduler::{FrameSequence, SchedulerOutput};
use crate::test_host::{host, runtime_setup, window};
use lavashell_actor::{Clock, DrainReceiver, DrainSender, SteppedClock, drain_queue};
use lavashell_core::frame::{FrameStage, FrameTime};
use lavashell_core::geometry::Size;
use lavashell_core::units::DpExt;
use lavashell_platform::{
    Drawn, FrameOutcome, FrameWorkHintError, FrameWorkHintSession, FrameWorkHintSessionOpen,
    FrameWorkHints, FrameWorkThread, SurfaceContents,
};
use std::sync::Arc;
use std::sync::atomic::{AtomicI32, AtomicUsize, Ordering};
use std::time::Duration;

enum RecordedEvent {
    Opened(Vec<FrameWorkThread>, Duration),
    Reported(usize, Duration),
}

#[derive(Default)]
struct RecordedSessions {
    opened: Vec<(Vec<FrameWorkThread>, Duration)>,
    reported: Vec<(usize, Duration)>,
}

impl RecordedSessions {
    fn collect(receiver: &DrainReceiver<RecordedEvent>) -> Self {
        let mut events = Vec::new();
        receiver.drain(&mut events);
        let mut recorded = Self::default();
        for event in events {
            match event {
                RecordedEvent::Opened(threads, target) => recorded.opened.push((threads, target)),
                RecordedEvent::Reported(index, actual) => recorded.reported.push((index, actual)),
            }
        }
        recorded
    }
}

struct StubHints {
    next_thread: AtomicI32,
    next_session: AtomicUsize,
    events: DrainSender<RecordedEvent>,
}

struct StubSession {
    index: usize,
    events: DrainSender<RecordedEvent>,
}

impl FrameWorkHintSession for StubSession {
    fn update_target_work_duration(&mut self, _target: Duration) -> Result<(), FrameWorkHintError> {
        Ok(())
    }

    fn report_actual_work_duration(&mut self, actual: Duration) -> Result<(), FrameWorkHintError> {
        drop(
            self.events
                .send(RecordedEvent::Reported(self.index, actual)),
        );
        Ok(())
    }
}

impl FrameWorkHints for StubHints {
    fn current_thread(&self) -> Option<FrameWorkThread> {
        let id = self.next_thread.fetch_add(1, Ordering::Relaxed);
        FrameWorkThread::from_raw(id)
    }

    fn open_session(
        &self,
        threads: &[FrameWorkThread],
        target: Duration,
    ) -> Result<FrameWorkHintSessionOpen, FrameWorkHintError> {
        let index = self.next_session.fetch_add(1, Ordering::Relaxed);
        drop(
            self.events
                .send(RecordedEvent::Opened(threads.to_vec(), target)),
        );
        Ok(FrameWorkHintSessionOpen::Opened(Box::new(StubSession {
            index,
            events: self.events.clone(),
        })))
    }
}

fn start_views_with_hints(
    clock: &Arc<SteppedClock>,
    hints: Arc<dyn FrameWorkHints>,
) -> Result<Views, TestError> {
    let dyn_clock: Arc<dyn Clock> = clock.clone();
    let (inbox, items) = mailbox();
    let inputs = DeadlineReceiver::new(items, clock.as_ref()).map_err(ViewError::from)?;
    let (sender, requests) = mailbox();
    let offered = Capability::ALL.into_iter().collect();
    let connected = Connected {
        backend: Some(TestBackend::default()),
        host: host([]),
        clock: Arc::clone(&dyn_clock),
        frame_work_hints: Some(hints),
    };
    let actor = ViewActor::<StandIn>::start(
        runtime_setup(vec![window("window")]),
        SystemFonts::default(),
        &offered,
        connected,
        ViewLinks {
            requests: sender,
            inbox: &inbox,
            home: &ActorHome::Threads,
        },
    )
    .map_err(StartFailure::stop_started_actors)?;
    Ok(Views {
        actor,
        inbox,
        inputs,
        requests,
        clock: dyn_clock,
    })
}

#[test]
fn view_actor_reports_compose_and_render_work_to_separate_sessions_without_mailbox_wait()
-> TestResult {
    let (events, received) = drain_queue();
    let hints: Arc<dyn FrameWorkHints> = Arc::new(StubHints {
        next_thread: AtomicI32::new(10),
        next_session: AtomicUsize::new(0),
        events,
    });
    let clock = Arc::new(SteppedClock::starting_at(Duration::from_millis(100)));
    let refresh = Duration::from_nanos(11_111_111);
    let mut views = start_views_with_hints(&clock, hints)?;
    views.play([configured(Size::new(100.dp(), 100.dp()))?])?;

    let surface = window_surface()?;
    views
        .actor
        .handle(ViewInput::Scheduler(SchedulerOutput::Report(Box::new(
            FrameReport {
                surface,
                timing: FrameTime::default(),
                stage: FrameStage::Presented,
                observed: clock.now(),
                presentation_time: None,
                presented_refresh: Some(refresh),
                metrics: None,
                flags: None,
                submission: None,
            },
        ))))?;

    let time = FrameTime {
        sequence: 1,
        refresh: Some(refresh),
        ..FrameTime::default()
    };
    start_frame(&mut views, FrameKind::Compose, time)?;

    clock.advance_to(Duration::from_millis(104));
    views
        .actor
        .surfaces
        .finish_compose(surface, Some(FrameSequence(1)), clock.now());

    clock.advance_to(Duration::from_millis(124));
    start_frame(&mut views, FrameKind::Render, time)?;

    clock.advance_to(Duration::from_millis(174));
    let scaled_viewport = views
        .actor
        .surfaces
        .records()
        .open_scaled_viewport(surface)
        .ok_or(TestError::Missing("scaled viewport"))?;
    let rendered = Rendered {
        surface,
        time,
        scaled_viewport,
        drawn: Drawn::unmeasured(FrameOutcome::Shown),
        contents: SurfaceContents::Current,
        next_change: None,
        cpu_time: Ok(Duration::from_millis(3)),
        work_duration: Duration::from_millis(6),
    };
    views
        .actor
        .handle(ViewInput::Renderer(RendererOutput::Rendered(Box::new(
            rendered,
        ))))?;

    let recorded = RecordedSessions::collect(&received);
    assert_eq!(recorded.opened.len(), 2);
    assert_eq!(recorded.opened[0].1, refresh);
    assert_eq!(recorded.opened[1].1, refresh);
    assert_eq!(recorded.opened[1].0.len(), 1);
    assert!(!recorded.opened[0].0.contains(&recorded.opened[1].0[0]));
    assert_eq!(
        recorded.reported,
        vec![(0, Duration::from_millis(4)), (1, Duration::from_millis(6))]
    );
    Ok(())
}
