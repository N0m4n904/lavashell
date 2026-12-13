// SPDX-License-Identifier: GPL-3.0-only
use lavashell_error_chain::message_chain;
use lavashell_platform::{
    FrameWorkHintSession, FrameWorkHintSessionOpen, FrameWorkHints, FrameWorkThread,
};
use std::fmt;
use std::sync::Arc;
use std::time::Duration;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum FrameWorkStage {
    Compose,
    Render,
}

impl fmt::Display for FrameWorkStage {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Compose => formatter.write_str("compose"),
            Self::Render => formatter.write_str("render"),
        }
    }
}

enum SessionState {
    Pending,
    Active {
        session: Box<dyn FrameWorkHintSession>,
        target: Duration,
    },
    Disabled,
}

pub(crate) struct FrameWorkHintTracker {
    stage: FrameWorkStage,
    hints: Arc<dyn FrameWorkHints>,
    threads: Vec<FrameWorkThread>,
    state: SessionState,
}

pub(crate) struct FrameWorkHintSessions {
    compose: FrameWorkHintTracker,
    render: FrameWorkHintTracker,
}

impl FrameWorkHintSessions {
    pub(crate) fn new(
        hints: Arc<dyn FrameWorkHints>,
        compose_threads: Vec<FrameWorkThread>,
        render_threads: Vec<FrameWorkThread>,
    ) -> Self {
        Self {
            compose: FrameWorkHintTracker::new(
                FrameWorkStage::Compose,
                Arc::clone(&hints),
                compose_threads,
            ),
            render: FrameWorkHintTracker::new(FrameWorkStage::Render, hints, render_threads),
        }
    }

    pub(crate) fn set_target(&mut self, target: Duration) {
        self.compose.set_target(target);
        self.render.set_target(target);
    }

    pub(crate) fn report_compose_work(&mut self, actual: Duration) {
        self.compose.report_work(actual);
    }

    pub(crate) fn report_render_work(&mut self, actual: Duration) {
        self.render.report_work(actual);
    }
}

impl FrameWorkHintTracker {
    pub(crate) fn new(
        stage: FrameWorkStage,
        hints: Arc<dyn FrameWorkHints>,
        mut threads: Vec<FrameWorkThread>,
    ) -> Self {
        threads.sort();
        threads.dedup();
        Self {
            stage,
            hints,
            state: if threads.is_empty() {
                SessionState::Disabled
            } else {
                SessionState::Pending
            },
            threads,
        }
    }

    pub(crate) fn set_target(&mut self, target: Duration) {
        if target.is_zero() {
            return;
        }
        match &mut self.state {
            SessionState::Pending => match self.hints.open_session(&self.threads, target) {
                Ok(FrameWorkHintSessionOpen::Opened(session)) => {
                    log::info!(
                        "opened frame work hint session: stage={} threads={} target={target:?}",
                        self.stage,
                        self.threads.len()
                    );
                    self.state = SessionState::Active { session, target };
                }
                Ok(FrameWorkHintSessionOpen::Unavailable(reason)) => {
                    log::info!(
                        "frame work hints unavailable: {reason} (stage={})",
                        self.stage
                    );
                    self.state = SessionState::Disabled;
                }
                Err(error) => {
                    log::warn!(
                        "failed to open {} frame work hint session: {}",
                        self.stage,
                        message_chain(error)
                    );
                    self.state = SessionState::Disabled;
                }
            },
            SessionState::Active {
                session,
                target: current,
            } if *current != target => match session.update_target_work_duration(target) {
                Ok(()) => *current = target,
                Err(error) => {
                    log::warn!(
                        "failed to update {} frame work hint target: {}",
                        self.stage,
                        message_chain(error)
                    );
                    self.state = SessionState::Disabled;
                }
            },
            SessionState::Disabled | SessionState::Active { .. } => {}
        }
    }

    pub(crate) fn report_work(&mut self, actual: Duration) {
        if actual.is_zero() {
            return;
        }
        if let SessionState::Active { session, .. } = &mut self.state
            && let Err(error) = session.report_actual_work_duration(actual)
        {
            log::warn!(
                "failed to report {} frame work duration: {}",
                self.stage,
                message_chain(error)
            );
            self.state = SessionState::Disabled;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_error::TestError;
    use lavashell_platform::{FrameWorkHintError, FrameWorkHintUnavailable};
    use std::io;
    use std::sync::Mutex;

    #[derive(Default)]
    struct Recorded {
        opened: Vec<(Vec<FrameWorkThread>, Duration)>,
        targets: Vec<(usize, Duration)>,
        reported: Vec<(usize, Duration)>,
        closed: usize,
    }

    struct StubHints {
        recorded: Arc<Mutex<Recorded>>,
        unavailable: Option<FrameWorkHintUnavailable>,
        fail_report: bool,
    }

    struct StubSession {
        index: usize,
        recorded: Arc<Mutex<Recorded>>,
        fail_report: bool,
    }

    impl FrameWorkHintSession for StubSession {
        fn update_target_work_duration(
            &mut self,
            target_work_duration: Duration,
        ) -> Result<(), FrameWorkHintError> {
            let Ok(mut recorded) = self.recorded.lock() else {
                return Err(FrameWorkHintError::System(io::Error::other("poisoned")));
            };
            recorded.targets.push((self.index, target_work_duration));
            Ok(())
        }

        fn report_actual_work_duration(
            &mut self,
            actual_work_duration: Duration,
        ) -> Result<(), FrameWorkHintError> {
            if self.fail_report {
                return Err(FrameWorkHintError::System(io::Error::from(
                    io::ErrorKind::BrokenPipe,
                )));
            }
            let Ok(mut recorded) = self.recorded.lock() else {
                return Err(FrameWorkHintError::System(io::Error::other("poisoned")));
            };
            recorded.reported.push((self.index, actual_work_duration));
            Ok(())
        }
    }

    impl Drop for StubSession {
        fn drop(&mut self) {
            if let Ok(mut recorded) = self.recorded.lock() {
                recorded.closed += 1;
            }
        }
    }

    impl FrameWorkHints for StubHints {
        fn current_thread(&self) -> Option<FrameWorkThread> {
            FrameWorkThread::from_raw(1)
        }

        fn open_session(
            &self,
            threads: &[FrameWorkThread],
            target_work_duration: Duration,
        ) -> Result<FrameWorkHintSessionOpen, FrameWorkHintError> {
            if let Some(reason) = self.unavailable {
                return Ok(FrameWorkHintSessionOpen::Unavailable(reason));
            }
            let Ok(mut recorded) = self.recorded.lock() else {
                return Err(FrameWorkHintError::System(io::Error::other("poisoned")));
            };
            let index = recorded.opened.len();
            recorded
                .opened
                .push((threads.to_vec(), target_work_duration));
            Ok(FrameWorkHintSessionOpen::Opened(Box::new(StubSession {
                index,
                recorded: Arc::clone(&self.recorded),
                fail_report: self.fail_report,
            })))
        }
    }

    fn thread(id: i32) -> Result<FrameWorkThread, TestError> {
        FrameWorkThread::from_raw(id).ok_or(TestError::Missing("positive thread id"))
    }

    #[test]
    fn tracker_opens_deduplicated_session_updates_target_and_reports_work() -> Result<(), TestError>
    {
        let recorded = Arc::new(Mutex::new(Recorded::default()));
        let hints = Arc::new(StubHints {
            recorded: Arc::clone(&recorded),
            unavailable: None,
            fail_report: false,
        });
        let (view, builder, renderer) = (thread(30)?, thread(20)?, thread(10)?);
        let mut tracker = FrameWorkHintTracker::new(
            FrameWorkStage::Compose,
            hints,
            vec![view, builder, renderer, view],
        );

        let hz60 = Duration::from_nanos(16_666_667);
        let hz120 = Duration::from_nanos(8_333_333);
        tracker.set_target(hz60);
        tracker.set_target(hz60);
        tracker.report_work(Duration::from_millis(5));
        tracker.set_target(hz120);
        tracker.report_work(Duration::from_millis(3));
        drop(tracker);

        let recorded = recorded
            .lock()
            .map_err(|_poisoned| TestError::Missing("recorded lock"))?;
        assert_eq!(recorded.opened, vec![(vec![renderer, builder, view], hz60)]);
        assert_eq!(recorded.targets, vec![(0, hz120)]);
        assert_eq!(
            recorded.reported,
            vec![(0, Duration::from_millis(5)), (0, Duration::from_millis(3))]
        );
        assert_eq!(recorded.closed, 1);
        Ok(())
    }

    #[test]
    fn sessions_track_compose_and_render_stages_independently() -> Result<(), TestError> {
        let recorded = Arc::new(Mutex::new(Recorded::default()));
        let hints = Arc::new(StubHints {
            recorded: Arc::clone(&recorded),
            unavailable: None,
            fail_report: false,
        });
        let (view, builder, renderer) = (thread(30)?, thread(20)?, thread(10)?);
        let mut sessions =
            FrameWorkHintSessions::new(hints, vec![view, builder, view], vec![renderer]);

        let hz90 = Duration::from_nanos(11_111_111);
        let hz120 = Duration::from_nanos(8_333_333);
        sessions.set_target(hz90);
        sessions.report_compose_work(Duration::from_millis(3));
        sessions.report_render_work(Duration::from_millis(6));
        sessions.set_target(hz120);
        sessions.report_compose_work(Duration::ZERO);
        sessions.report_render_work(Duration::from_millis(4));
        drop(sessions);

        let recorded = recorded
            .lock()
            .map_err(|_poisoned| TestError::Missing("recorded lock"))?;
        assert_eq!(
            recorded.opened,
            vec![(vec![builder, view], hz90), (vec![renderer], hz90)]
        );
        assert_eq!(recorded.targets, vec![(0, hz120), (1, hz120)]);
        assert_eq!(
            recorded.reported,
            vec![
                (0, Duration::from_millis(3)),
                (1, Duration::from_millis(6)),
                (1, Duration::from_millis(4)),
            ]
        );
        assert_eq!(recorded.closed, 2);
        Ok(())
    }

    #[test]
    fn tracker_disables_cleanly_when_unavailable_or_broken() -> Result<(), TestError> {
        let recorded = Arc::new(Mutex::new(Recorded::default()));
        let unavailable_hints = Arc::new(StubHints {
            recorded: Arc::clone(&recorded),
            unavailable: Some(FrameWorkHintUnavailable::UnsupportedApi),
            fail_report: false,
        });
        let mut tracker =
            FrameWorkHintTracker::new(FrameWorkStage::Compose, unavailable_hints, vec![thread(1)?]);
        tracker.set_target(Duration::from_millis(16));
        tracker.report_work(Duration::from_millis(4));

        let failing_hints = Arc::new(StubHints {
            recorded: Arc::clone(&recorded),
            unavailable: None,
            fail_report: true,
        });
        let mut tracker =
            FrameWorkHintTracker::new(FrameWorkStage::Render, failing_hints, vec![thread(2)?]);
        tracker.set_target(Duration::from_millis(16));
        tracker.report_work(Duration::from_millis(4));
        tracker.set_target(Duration::from_millis(8));
        tracker.report_work(Duration::from_millis(3));

        let recorded = recorded
            .lock()
            .map_err(|_poisoned| TestError::Missing("recorded lock"))?;
        assert_eq!(recorded.opened.len(), 1);
        assert_eq!(recorded.targets, [(0, Duration::ZERO); 0]);
        assert_eq!(recorded.reported, [(0, Duration::ZERO); 0]);
        assert_eq!(recorded.closed, 1);
        Ok(())
    }
}
