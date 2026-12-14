// SPDX-License-Identifier: GPL-3.0-only
use super::*;
use crate::test_error::TestResult;
use lavashell_actor::{Activity, MergeEffect, SteppedClock, SystemClock, mailbox, mailbox_on};
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread;

#[derive(Debug, PartialEq)]
struct Number(u32);

impl Merge for Number {
    type Key = ();

    fn effect(&self) -> MergeEffect<()> {
        MergeEffect::Appends
    }
}

#[test]
fn items_that_waited_before_the_receiver_existed_are_returned() -> TestResult {
    let (sender, items) = mailbox();
    sender.deliver(Number(1))?;
    sender.deliver(Number(2))?;
    drop(sender);
    let receiver = DeadlineReceiver::new(items, &SystemClock::start())?;
    assert_eq!(
        receiver.take_until(None)?,
        Arrival::Received(Received::Items(vec![Number(1), Number(2)]))
    );
    assert_eq!(
        receiver.take_until(None)?,
        Arrival::Received(Received::SendersGone)
    );
    Ok(())
}

#[test]
fn an_item_that_arrives_during_the_wait_ends_it() -> TestResult {
    let (sender, items) = mailbox();
    let receiver = DeadlineReceiver::new(items, &SystemClock::start())?;
    let pusher = thread::spawn(move || sender.deliver(Number(1)));
    assert_eq!(
        receiver.take_until(None)?,
        Arrival::Received(Received::Items(vec![Number(1)]))
    );
    assert!(matches!(pusher.join(), Ok(Ok(()))));
    Ok(())
}

#[test]
fn dropping_the_last_sender_ends_the_wait() -> TestResult {
    let (sender, items) = mailbox::<Number>();
    let receiver = DeadlineReceiver::new(items, &SystemClock::start())?;
    let dropper = thread::spawn(move || drop(sender));
    assert_eq!(
        receiver.take_until(None)?,
        Arrival::Received(Received::SendersGone)
    );
    assert!(dropper.join().is_ok());
    Ok(())
}

#[test]
fn a_deadline_that_passed_ends_the_wait_without_an_item() -> TestResult {
    let (sender, items) = mailbox::<Number>();
    let receiver = DeadlineReceiver::new(items, &SystemClock::start())?;
    assert_eq!(
        receiver.take_until(Some(Duration::ZERO))?,
        Arrival::DeadlinePassed
    );
    drop(sender);
    Ok(())
}

#[test]
fn an_item_that_waits_is_returned_although_the_deadline_passed() -> TestResult {
    let (sender, items) = mailbox();
    let receiver = DeadlineReceiver::new(items, &SystemClock::start())?;
    sender.deliver(Number(1))?;
    assert_eq!(
        receiver.take_until(Some(Duration::ZERO))?,
        Arrival::Received(Received::Items(vec![Number(1)]))
    );
    Ok(())
}

#[test]
fn a_wait_after_a_taken_item_ends_at_its_deadline() -> TestResult {
    let (sender, items) = mailbox();
    let receiver = DeadlineReceiver::new(items, &SystemClock::start())?;
    sender.deliver(Number(1))?;
    assert_eq!(
        receiver.take_until(None)?,
        Arrival::Received(Received::Items(vec![Number(1)]))
    );
    assert_eq!(
        receiver.take_until(Some(Duration::ZERO))?,
        Arrival::DeadlinePassed
    );
    Ok(())
}

#[test]
fn a_deadline_ahead_ends_the_wait_once_it_passed() -> TestResult {
    let (sender, items) = mailbox::<Number>();
    let clock = SystemClock::start();
    let receiver = DeadlineReceiver::new(items, &clock)?;
    let deadline = clock.now() + Duration::from_millis(1);
    assert_eq!(
        receiver.take_until(Some(deadline))?,
        Arrival::DeadlinePassed
    );
    assert!(clock.now() >= deadline);
    drop(sender);
    Ok(())
}

#[test]
fn an_item_that_arrives_before_a_deadline_ahead_ends_the_wait() -> TestResult {
    let (sender, items) = mailbox();
    let receiver = DeadlineReceiver::new(items, &SystemClock::start())?;
    let pusher = thread::spawn(move || sender.deliver(Number(1)));
    let deadline = Duration::from_secs(3600);
    assert_eq!(
        receiver.take_until(Some(deadline))?,
        Arrival::Received(Received::Items(vec![Number(1)]))
    );
    assert!(matches!(pusher.join(), Ok(Ok(()))));
    Ok(())
}

struct RecordingClock {
    inner: SteppedClock,
    rested: Arc<AtomicBool>,
}

struct RecordingActivity {
    rested: Arc<AtomicBool>,
}

impl Activity for RecordingActivity {
    fn work(&mut self) {}

    fn rest(&mut self) {
        self.rested.store(true, Ordering::SeqCst);
    }
}

impl Clock for RecordingClock {
    fn now(&self) -> Duration {
        self.inner.now()
    }

    fn waiter(&self, wake: Arc<dyn Fn() + Send + Sync>) -> Box<dyn Waiter> {
        self.inner.waiter(wake)
    }

    fn activity(&self) -> Option<Box<dyn Activity>> {
        Some(Box::new(RecordingActivity {
            rested: Arc::clone(&self.rested),
        }))
    }
}

#[test]
fn waiting_for_a_wake_during_shutdown_does_not_mark_the_receiver_idle() -> TestResult {
    let rested = Arc::new(AtomicBool::new(false));
    let clock = RecordingClock {
        inner: SteppedClock::default(),
        rested: Arc::clone(&rested),
    };
    let (sender, items) = mailbox_on::<Number>(&clock);
    let receiver = DeadlineReceiver::new(items, &clock)?;
    let waker = receiver.waker();
    let waker_thread = thread::spawn(move || waker.wake());
    assert_eq!(receiver.take_after_wake()?, Received::Items(Vec::new()));
    assert!(waker_thread.join().is_ok());
    assert!(!rested.load(Ordering::SeqCst));
    drop(sender);
    Ok(())
}
