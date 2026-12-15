// SPDX-License-Identifier: GPL-3.0-only
use super::*;
use crate::{Closed, Flow, JoinAttempt, MergeEffect, mailbox};
use std::panic::resume_unwind;

#[derive(Debug, thiserror::Error)]
enum TestError {
    #[error("the test actor could not start")]
    Spawn(#[from] SpawnError<Failed>),
    #[error("the test actor stopped with a failure")]
    Join(#[from] JoinError<Failed>),
    #[error("the test actor was not ready to join after waiting")]
    NotEnded,
    #[error("the test actor is gone")]
    Push(#[from] Closed),
}

type TestResult = Result<(), TestError>;

fn join_spawned(actor: &mut Spawned<Echo>) -> Result<Result<(), JoinError<Failed>>, TestError> {
    actor.wait_until_joinable();
    match actor.try_join() {
        JoinAttempt::Ended(ended) => Ok(ended),
        JoinAttempt::Running | JoinAttempt::AlreadyJoined => Err(TestError::NotEnded),
    }
}

#[derive(Debug, thiserror::Error)]
#[error("the test actor failed")]
struct Failed;

enum Input {
    Value(u8),
    Fail,
    Panic,
    Stop,
}

impl Merge for Input {
    type Key = ();

    fn effect(&self) -> MergeEffect<()> {
        MergeEffect::Appends
    }
}

struct Echo {
    seen: mpsc::Sender<u8>,
}

impl Actor for Echo {
    type Input = Input;
    type Error = Failed;

    fn handle(&mut self, input: Input) -> Result<Flow, Failed> {
        match input {
            Input::Value(value) => {
                let _the_test_asserts_on_the_values_it_receives = self.seen.send(value);
                Ok(Flow::Continue)
            }
            Input::Fail => Err(Failed),
            Input::Panic => resume_unwind(Box::new("the actor panics while it handles")),
            Input::Stop => Ok(Flow::Stop),
        }
    }
}

#[test]
fn an_actor_takes_its_inputs_in_order_until_it_stops() -> TestResult {
    let (sender, inbox) = mailbox();
    let (seen, values) = mpsc::channel();
    let mut actor = spawn_background("echo", inbox, move || Ok(Echo { seen }))?;
    for input in [Input::Value(1), Input::Value(2), Input::Stop] {
        sender.deliver(input)?;
    }
    join_spawned(&mut actor)??;
    assert_eq!(values.iter().collect::<Vec<_>>(), [1, 2]);
    Ok(())
}

#[test]
fn an_actor_stops_once_every_sender_is_gone() -> TestResult {
    let (sender, inbox) = mailbox();
    let (seen, values) = mpsc::channel();
    let mut actor = spawn_background("echo", inbox, move || Ok(Echo { seen }))?;
    drop(sender);
    join_spawned(&mut actor)??;
    assert_eq!(values.iter().collect::<Vec<_>>(), []);
    Ok(())
}

#[test]
fn a_start_that_fails_returns_its_failure() {
    let (sender, inbox) = mailbox();
    let started = spawn_background::<Echo, _>("echo", inbox, || Err(Failed));
    assert!(matches!(started, Err(SpawnError::Start(Failed))));
    drop(sender);
}

#[test]
fn a_start_that_panics_returns_the_panic() {
    let (sender, inbox) = mailbox();
    let started = spawn_background::<Echo, _>("echo", inbox, || {
        resume_unwind(Box::new("the actor panics while it starts"))
    });
    assert!(matches!(started, Err(SpawnError::Panicked)));
    drop(sender);
}

#[test]
fn join_returns_the_failure_of_the_actor() -> TestResult {
    let (sender, inbox) = mailbox();
    let (seen, values) = mpsc::channel();
    let mut actor = spawn_background("echo", inbox, move || Ok(Echo { seen }))?;
    sender.deliver(Input::Fail)?;
    assert!(matches!(
        join_spawned(&mut actor)?,
        Err(JoinError::Failed(Failed))
    ));
    assert_eq!(values.iter().collect::<Vec<_>>(), []);
    Ok(())
}

#[test]
fn join_returns_the_panic_of_an_actor_that_panics_while_it_handles() -> TestResult {
    let (sender, inbox) = mailbox();
    let (seen, values) = mpsc::channel();
    let mut actor = spawn_background("echo", inbox, move || Ok(Echo { seen }))?;
    sender.deliver(Input::Panic)?;
    sender.deliver(Input::Value(1))?;
    assert!(matches!(
        join_spawned(&mut actor)?,
        Err(JoinError::Panicked)
    ));
    assert_eq!(values.iter().collect::<Vec<_>>(), []);
    assert_eq!(sender.deliver(Input::Value(2)), Err(Closed));
    Ok(())
}

#[test]
fn spawn_background_runs_an_actor_to_completion_at_lowest_normal_priority() -> TestResult {
    let (sender, inbox) = mailbox();
    let (seen, values) = mpsc::channel();
    #[cfg(any(target_os = "linux", target_os = "android"))]
    let (observed_tx, observed_rx) = mpsc::sync_channel(1);
    let mut actor = spawn_background("background-echo", inbox, move || {
        #[cfg(any(target_os = "linux", target_os = "android"))]
        {
            let priority = rustix::process::getpriority_process(Some(rustix::thread::gettid()));
            send_unless_abandoned(&observed_tx, priority);
        }
        Ok(Echo { seen })
    })?;
    for input in [Input::Value(7), Input::Stop] {
        sender.deliver(input)?;
    }
    actor.wait_until_joinable();
    assert!(matches!(
        actor.try_join(),
        crate::JoinAttempt::Ended(Ok(()))
    ));
    assert_eq!(values.iter().collect::<Vec<_>>(), [7]);
    #[cfg(any(target_os = "linux", target_os = "android"))]
    assert_eq!(observed_rx.recv(), Ok(Ok(19)));
    Ok(())
}
