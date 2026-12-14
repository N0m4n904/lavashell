// SPDX-License-Identifier: GPL-3.0-only
use super::*;
use crate::test_loop::SteppedLoop;
use crate::{Closed, Flow, MergeEffect, Offered, lock_ignoring_poison, mailbox};
use std::sync::Mutex;

#[derive(Debug, thiserror::Error)]
enum TestError {
    #[error("the test actor could not start")]
    Spawn(#[from] SpawnError<Failed>),
    #[error("the test actor is gone")]
    Closed(#[from] Closed),
}

type TestResult = Result<(), TestError>;

#[derive(Debug, PartialEq, thiserror::Error)]
#[error("the test actor failed")]
struct Failed;

#[derive(Debug, PartialEq)]
enum Input {
    Fail,
    Stop,
}

impl Merge for Input {
    type Key = ();

    fn effect(&self) -> MergeEffect<()> {
        MergeEffect::Appends
    }
}

struct Stopping;

impl Actor for Stopping {
    type Input = Input;
    type Error = Failed;

    fn handle(&mut self, input: Input) -> Result<Flow, Failed> {
        match input {
            Input::Fail => Err(Failed),
            Input::Stop => Ok(Flow::Stop),
        }
    }
}

fn loop_home() -> (Rc<SteppedLoop>, ActorHome) {
    let event_loop = Rc::new(SteppedLoop::default());
    let shared: Rc<dyn EventLoop> = event_loop.clone();
    let home = ActorHome::EventLoop(shared);
    (event_loop, home)
}

#[derive(Clone, Default)]
struct Wakes(Arc<Mutex<Vec<&'static str>>>);

impl Wakes {
    fn waker(&self, waiter: &'static str) -> impl FnOnce() + Send + 'static {
        let wakes = self.clone();
        move || lock_ignoring_poison(&wakes.0).push(waiter)
    }

    fn woken(&self) -> Vec<&'static str> {
        lock_ignoring_poison(&self.0).clone()
    }
}

fn require_send_and_sync<T: Send + Sync>(value: T) -> T {
    value
}

fn failed(attempt: &JoinAttempt<Result<(), JoinError<Failed>>>) -> bool {
    matches!(attempt, JoinAttempt::Ended(Err(JoinError::Failed(Failed))))
}

#[cfg(unix)]
#[test]
fn an_actor_on_a_thread_is_running_until_it_ends_and_returns_how_it_ended_once() -> TestResult {
    let (sender, inbox) = mailbox();
    let mut spawned = ActorHome::Threads.spawn("failing", inbox, || Ok(Stopping))?;
    assert_eq!(spawned.try_join(), JoinAttempt::Running);
    assert_eq!(sender.offer(Input::Fail)?, Offered::Arrived);
    spawned.wait_until_joinable();
    assert!(failed(&spawned.try_join()));
    assert!(spawned.is_joined());
    assert_eq!(spawned.try_join(), JoinAttempt::AlreadyJoined);
    Ok(())
}

#[cfg(unix)]
#[test]
fn an_actor_on_a_thread_wakes_every_waiter_once_it_has_ended() -> TestResult {
    let (sender, inbox) = mailbox();
    let mut spawned = ActorHome::Threads.spawn("stopping", inbox, || Ok(Stopping))?;
    let wakes = Wakes::default();
    spawned.wake_when_joinable(wakes.waker("first"));
    spawned.wake_when_joinable(wakes.waker("second"));
    assert_eq!(sender.offer(Input::Stop)?, Offered::Arrived);
    spawned.wait_until_joinable();
    assert_eq!(wakes.woken(), ["first", "second"]);
    assert_eq!(spawned.try_join(), JoinAttempt::Ended(Ok(())));
    Ok(())
}

#[test]
fn an_actor_keeps_the_name_it_was_spawned_with() -> TestResult {
    let (event_loop, home) = loop_home();
    let (sender, inbox) = mailbox();
    let spawned = home.spawn::<Stopping, _>("named", inbox, || Ok(Stopping))?;
    assert_eq!(spawned.name(), "named");
    drop(sender);
    assert_eq!(event_loop.run_until_idle(), 1);
    Ok(())
}

#[test]
fn an_actor_on_an_event_loop_ends_in_a_turn_of_the_loop() -> TestResult {
    let (event_loop, home) = loop_home();
    let (sender, inbox) = mailbox();
    let mut spawned = home.spawn("stopping", inbox, || Ok(Stopping))?;
    assert_eq!(sender.offer(Input::Stop)?, Offered::Arrived);
    assert_eq!(spawned.try_join(), JoinAttempt::Running);
    assert_eq!(event_loop.run_until_idle(), 1);
    assert_eq!(spawned.try_join(), JoinAttempt::Ended(Ok(())));
    Ok(())
}

#[test]
fn a_handle_to_an_actor_on_an_event_loop_can_be_sent_and_shared_between_threads() -> TestResult {
    let (event_loop, home) = loop_home();
    let (sender, inbox) = mailbox();
    let mut spawned = require_send_and_sync(home.spawn("stopping", inbox, || Ok(Stopping))?);
    assert_eq!(sender.offer(Input::Stop)?, Offered::Arrived);
    assert_eq!(event_loop.run_until_idle(), 1);
    assert_eq!(spawned.try_join(), JoinAttempt::Ended(Ok(())));
    Ok(())
}

#[test]
fn an_actor_on_an_event_loop_that_could_not_start_never_gets_a_turn() {
    let (event_loop, home) = loop_home();
    let (sender, inbox) = mailbox::<Input>();
    let spawned = home.spawn::<Stopping, _>("refusing", inbox, || Err(Failed));
    assert!(matches!(spawned, Err(SpawnError::Start(Failed))));
    assert_eq!(sender.offer(Input::Stop), Err(Closed));
    assert_eq!(event_loop.run_until_idle(), 0);
}

#[test]
fn an_actor_on_an_event_loop_wakes_every_waiter_once_it_has_ended() -> TestResult {
    let (event_loop, home) = loop_home();
    let (sender, inbox) = mailbox();
    let mut spawned = home.spawn("failing", inbox, || Ok(Stopping))?;
    let wakes = Wakes::default();
    spawned.wake_when_joinable(wakes.waker("first"));
    spawned.wake_when_joinable(wakes.waker("second"));
    assert_eq!(wakes.woken(), [] as [&str; 0]);
    assert_eq!(sender.offer(Input::Fail)?, Offered::Arrived);
    assert_eq!(event_loop.run_until_idle(), 1);
    assert_eq!(wakes.woken(), ["first", "second"]);
    spawned.wake_when_joinable(wakes.waker("late"));
    assert_eq!(wakes.woken(), ["first", "second", "late"]);
    assert!(failed(&spawned.try_join()));
    Ok(())
}

#[test]
fn an_actor_returns_how_it_ended_once_and_then_returns_that_it_was_joined() -> TestResult {
    let (event_loop, home) = loop_home();
    let (sender, inbox) = mailbox();
    let mut spawned = home.spawn("failing", inbox, || Ok(Stopping))?;
    assert_eq!(sender.offer(Input::Fail)?, Offered::Arrived);
    assert_eq!(event_loop.run_until_idle(), 1);
    assert!(!spawned.is_joined());
    assert!(failed(&spawned.try_join()));
    assert!(spawned.is_joined());
    assert_eq!(spawned.try_join(), JoinAttempt::AlreadyJoined);
    Ok(())
}

#[test]
fn a_dropped_handle_leaves_its_actor_on_the_event_loop_until_every_sender_is_gone() -> TestResult {
    let (event_loop, home) = loop_home();
    let (sender, inbox) = mailbox();
    let spawned = home.spawn::<Stopping, _>("abandoned", inbox, || Ok(Stopping))?;
    drop(spawned);
    assert_eq!(event_loop.run_until_idle(), 1);
    drop(sender);
    assert_eq!(event_loop.run_until_idle(), 1);
    assert_eq!(event_loop.run_until_idle(), 0);
    Ok(())
}
