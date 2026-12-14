// SPDX-License-Identifier: GPL-3.0-only
use super::*;
use crate::test_items::{Item, Sum, set, step};
use crate::{MergeEffect, lock_ignoring_poison};
use std::panic::resume_unwind;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::thread;

type TestResult = Result<(), Closed>;

#[test]
fn an_overwrite_merges_until_an_item_that_does_not_overwrite_fences_every_key() -> TestResult {
    let (sender, receiver) = mailbox();
    let pushed = [
        set(0, 1.0),
        set(1, 1.0),
        set(0, 2.0),
        step(1.0),
        set(0, 3.0),
        set(1, 2.0),
        set(0, 4.0),
        Item::Fence(1),
        set(0, 5.0),
    ];
    for item in pushed {
        sender.deliver(item)?;
    }
    let merged = [
        set(1, 1.0),
        set(0, 2.0),
        step(1.0),
        set(1, 2.0),
        set(0, 4.0),
        Item::Fence(1),
        set(0, 5.0),
    ];
    assert_eq!(receiver.take()?, merged);
    Ok(())
}

#[test]
fn an_overwrite_that_fences_merges_by_its_own_key_and_fences_the_other_key() -> TestResult {
    let (sender, receiver) = mailbox();
    let fencing = |value| Item::SetFencing {
        key: 1,
        fenced: 0,
        value,
    };
    for item in [set(0, 1.0), fencing(1.0), fencing(2.0), set(0, 2.0)] {
        sender.deliver(item)?;
    }
    assert_eq!(receiver.take()?, [set(0, 1.0), fencing(2.0), set(0, 2.0)]);
    Ok(())
}

#[test]
fn an_overwrite_replaces_the_waiting_item_of_its_key_behind_the_items_sent_before_it() -> TestResult
{
    let (sender, receiver) = mailbox();
    let pushed = [
        set(0, 1.0),
        set(1, 1.0),
        set(2, 1.0),
        set(0, 2.0),
        set(1, 2.0),
    ];
    for item in pushed {
        sender.deliver(item)?;
    }
    assert_eq!(receiver.take()?, [set(2, 1.0), set(0, 2.0), set(1, 2.0)]);
    Ok(())
}

#[test]
fn a_step_between_two_overwrites_of_a_key_keeps_the_earlier_one_before_it() -> TestResult {
    let (sender, receiver) = mailbox();
    let pushed = [set(0, 1.0), step(1.0), set(0, 2.0)];
    for item in pushed {
        sender.deliver(item)?;
    }
    assert_eq!(receiver.take()?, pushed);
    Ok(())
}

#[test]
fn an_item_with_its_own_absorb_folds_into_the_waiting_item_of_its_key() -> TestResult {
    let (sender, receiver) = mailbox();
    let amounts = [1.0, 2.0, 4.0];
    for amount in amounts {
        sender.deliver(Sum { key: 0, amount })?;
    }
    let amount = amounts.iter().sum();
    assert_eq!(receiver.take()?, [Sum { key: 0, amount }]);
    Ok(())
}

#[test]
fn an_item_with_its_own_absorb_folds_behind_an_item_of_another_key_sent_before_it() -> TestResult {
    let (sender, receiver) = mailbox();
    for (key, amount) in [(0, 1.0), (1, 1.0), (0, 2.0)] {
        sender.deliver(Sum { key, amount })?;
    }
    let folded = [
        Sum {
            key: 1,
            amount: 1.0,
        },
        Sum {
            key: 0,
            amount: 3.0,
        },
    ];
    assert_eq!(receiver.take()?, folded);
    Ok(())
}

#[test]
fn a_closed_intake_wakes_registered_senders_once_it_opens_and_delivers_held_items_in_order()
-> TestResult {
    let (sender, receiver) = mailbox();
    let other = sender.clone();
    let intake = receiver.intake();
    intake.close();
    let wakes = Arc::new(AtomicUsize::new(0));
    let counted = Arc::clone(&wakes);
    assert_eq!(sender.offer(step(1.0))?, Offered::Held);
    assert_eq!(sender.offer(step(2.0))?, Offered::Held);
    sender.wake_when_intake_opens(move || {
        counted.store(counted.load(Ordering::SeqCst) + 1, Ordering::SeqCst);
    });
    assert_eq!(wakes.load(Ordering::SeqCst), 0);
    assert_eq!(other.offer(set(0, 1.0))?, Offered::Arrived);
    assert_eq!(receiver.take()?, [set(0, 1.0)]);
    assert_eq!(wakes.load(Ordering::SeqCst), 0);
    intake.open();
    assert_eq!(wakes.load(Ordering::SeqCst), 1);
    assert_eq!(receiver.take()?, [step(1.0), step(2.0)]);
    intake.open();
    assert_eq!(wakes.load(Ordering::SeqCst), 1);
    Ok(())
}

#[test]
fn registering_an_intake_wake_while_intake_is_already_open_wakes_at_once() {
    let (sender, receiver) = mailbox::<Item>();
    let woken = Arc::new(AtomicBool::new(false));
    let marked = Arc::clone(&woken);
    sender.wake_when_intake_opens(move || marked.store(true, Ordering::SeqCst));
    assert!(woken.load(Ordering::SeqCst));
    drop(receiver);
}

#[test]
fn an_overwrite_passes_the_closed_intake_behind_the_items_sent_before_it() -> TestResult {
    let (sender, receiver) = mailbox();
    sender.deliver(set(0, 1.0))?;
    sender.deliver(set(1, 1.0))?;
    receiver.intake().close();
    sender.deliver(set(0, 2.0))?;
    assert_eq!(receiver.take()?, [set(1, 1.0), set(0, 2.0)]);
    Ok(())
}

#[test]
fn a_registered_intake_wake_runs_once_the_receiver_is_gone() -> TestResult {
    let (sender, receiver) = mailbox();
    receiver.intake().close();
    assert_eq!(sender.offer(step(1.0))?, Offered::Held);
    let woken = Arc::new(AtomicBool::new(false));
    let marked = Arc::clone(&woken);
    sender.wake_when_intake_opens(move || marked.store(true, Ordering::SeqCst));
    assert!(!woken.load(Ordering::SeqCst));
    drop(receiver);
    assert!(woken.load(Ordering::SeqCst));
    assert_eq!(sender.offer(step(2.0)), Err(Closed));
    Ok(())
}

struct Counted(Arc<AtomicUsize>);

impl Merge for Counted {
    type Key = ();

    fn effect(&self) -> MergeEffect<()> {
        MergeEffect::Appends
    }
}

impl Drop for Counted {
    fn drop(&mut self) {
        let _count_before_the_drop_is_not_needed = self.0.fetch_add(1, Ordering::SeqCst);
    }
}

#[test]
fn items_left_waiting_when_the_receiver_is_gone_are_dropped_while_a_sender_remains() -> TestResult {
    let (sender, receiver) = mailbox();
    let drops = Arc::new(AtomicUsize::new(0));
    sender.deliver(Counted(Arc::clone(&drops)))?;
    sender.deliver(Counted(Arc::clone(&drops)))?;
    drop(receiver);
    assert_eq!(drops.load(Ordering::SeqCst), 2);
    assert!(matches!(
        sender.deliver(Counted(Arc::clone(&drops))),
        Err(Closed)
    ));
    Ok(())
}

#[test]
fn take_fails_once_every_sender_is_gone_and_no_item_waits() -> TestResult {
    let (sender, receiver) = mailbox();
    sender.deliver(step(1.0))?;
    drop(sender);
    assert_eq!(receiver.take()?, [step(1.0)]);
    assert_eq!(receiver.take(), Err(Closed));
    Ok(())
}

#[test]
fn take_arrived_returns_the_waiting_items_without_waiting_for_one() -> TestResult {
    let (sender, receiver) = mailbox();
    assert_eq!(receiver.take_arrived()?, []);
    sender.deliver(step(1.0))?;
    assert_eq!(receiver.take_arrived()?, [step(1.0)]);
    drop(sender);
    assert_eq!(receiver.take_arrived(), Err(Closed));
    Ok(())
}

#[test]
fn the_arrival_function_runs_when_set_for_an_item_in_the_empty_mailbox_and_once_senders_are_gone()
-> TestResult {
    let (sender, receiver) = mailbox();
    let wakes = Arc::new(AtomicUsize::new(0));
    let counted = Arc::clone(&wakes);
    receiver.on_arrival(move || {
        let _count_before_the_wake_is_not_needed = counted.fetch_add(1, Ordering::SeqCst);
    });
    assert_eq!(wakes.load(Ordering::SeqCst), 1);
    sender.deliver(step(1.0))?;
    sender.deliver(step(2.0))?;
    assert_eq!(wakes.load(Ordering::SeqCst), 2);
    assert_eq!(receiver.take()?, [step(1.0), step(2.0)]);
    sender.deliver(step(3.0))?;
    drop(sender);
    assert_eq!(wakes.load(Ordering::SeqCst), 4);
    Ok(())
}

#[test]
fn a_mailbox_poisoned_by_a_panicking_thread_is_closed_for_both_ends() {
    let (sender, receiver) = mailbox();
    let poisoner = thread::scope(|scope| {
        scope
            .spawn(|| {
                let _mailbox_locked_while_the_thread_panics = receiver.shared.lock();
                resume_unwind(Box::new("the mailbox is held while the thread panics"));
            })
            .join()
    });
    assert!(poisoner.is_err());
    assert_eq!(sender.deliver(step(1.0)), Err(Closed));
    assert_eq!(receiver.take_arrived(), Err(Closed));
    assert_eq!(receiver.take(), Err(Closed));
}

#[test]
fn an_offer_into_a_closed_intake_is_held_without_waiting_until_the_intake_opens() -> TestResult {
    let (sender, receiver) = mailbox();
    let intake = receiver.intake();
    intake.close();
    assert_eq!(sender.offer(step(1.0))?, Offered::Held);
    assert_eq!(sender.offer(step(2.0))?, Offered::Held);
    assert_eq!(receiver.take_arrived()?, []);
    intake.open();
    assert_eq!(receiver.take_arrived()?, [step(1.0), step(2.0)]);
    assert_eq!(sender.offer(step(3.0))?, Offered::Arrived);
    Ok(())
}

#[test]
fn an_overwrite_offered_behind_held_items_of_its_sender_waits_behind_them() -> TestResult {
    let (held, receiver) = mailbox();
    let other = held.clone();
    let intake = receiver.intake();
    intake.close();
    assert_eq!(held.offer(step(1.0))?, Offered::Held);
    assert_eq!(held.offer(set(0, 1.0))?, Offered::Held);
    assert_eq!(other.offer(set(1, 1.0))?, Offered::Arrived);
    assert_eq!(receiver.take_arrived()?, [set(1, 1.0)]);
    intake.open();
    assert_eq!(receiver.take_arrived()?, [step(1.0), set(0, 1.0)]);
    Ok(())
}

#[test]
fn held_overwrites_of_a_key_merge_into_the_last_one() -> TestResult {
    let (sender, receiver) = mailbox();
    let intake = receiver.intake();
    intake.close();
    for item in [step(1.0), set(0, 1.0), set(0, 2.0)] {
        assert_eq!(sender.offer(item)?, Offered::Held);
    }
    intake.open();
    assert_eq!(receiver.take_arrived()?, [step(1.0), set(0, 2.0)]);
    Ok(())
}

#[test]
fn held_items_keep_the_mailbox_open_after_every_sender_is_gone() -> TestResult {
    let (sender, receiver) = mailbox();
    let intake = receiver.intake();
    intake.close();
    assert_eq!(sender.offer(step(1.0))?, Offered::Held);
    drop(sender);
    assert_eq!(receiver.take_arrived()?, []);
    intake.open();
    assert_eq!(receiver.take_arrived()?, [step(1.0)]);
    assert_eq!(receiver.take_arrived(), Err(Closed));
    Ok(())
}

#[test]
fn the_arrival_function_runs_when_opening_the_intake_moves_held_items_into_the_empty_mailbox()
-> TestResult {
    let (sender, receiver) = mailbox();
    let intake = receiver.intake();
    let wakes = Arc::new(Mutex::new(0));
    let counted = Arc::clone(&wakes);
    receiver.on_arrival(move || *lock_ignoring_poison(&counted) += 1);
    let wakes = || *lock_ignoring_poison(&wakes);
    intake.close();
    assert_eq!(sender.offer(step(1.0))?, Offered::Held);
    assert_eq!(wakes(), 1);
    intake.open();
    assert_eq!(wakes(), 2);
    intake.close();
    intake.open();
    assert_eq!(wakes(), 2);
    Ok(())
}

#[test]
fn held_items_are_dropped_once_the_receiver_is_gone() -> TestResult {
    let (sender, receiver) = mailbox();
    let drops = Arc::new(AtomicUsize::new(0));
    receiver.intake().close();
    for _ in 0..2 {
        assert_eq!(sender.offer(Counted(Arc::clone(&drops)))?, Offered::Held);
    }
    drop(receiver);
    assert_eq!(drops.load(Ordering::SeqCst), 2);
    assert!(matches!(
        sender.offer(Counted(Arc::clone(&drops))),
        Err(Closed)
    ));
    Ok(())
}

#[test]
fn offers_held_from_two_senders_arrive_in_the_order_they_were_offered() -> TestResult {
    let (first, receiver) = mailbox();
    let second = first.clone();
    let intake = receiver.intake();
    intake.close();
    let offers = [
        (&first, step(1.0)),
        (&second, step(2.0)),
        (&first, step(3.0)),
        (&second, step(4.0)),
    ];
    for (sender, item) in offers {
        assert_eq!(sender.offer(item)?, Offered::Held);
    }
    intake.open();
    let arrived = [step(1.0), step(2.0), step(3.0), step(4.0)];
    assert_eq!(receiver.take_arrived()?, arrived);
    Ok(())
}

#[test]
fn a_step_held_from_one_sender_fences_the_held_overwrites_of_another() -> TestResult {
    let (first, receiver) = mailbox();
    let second = first.clone();
    let intake = receiver.intake();
    intake.close();
    let offers = [
        (&first, step(1.0)),
        (&first, set(0, 1.0)),
        (&second, step(2.0)),
        (&first, set(0, 3.0)),
    ];
    for (sender, item) in offers {
        assert_eq!(sender.offer(item)?, Offered::Held);
    }
    intake.open();
    let arrived = [step(1.0), set(0, 1.0), step(2.0), set(0, 3.0)];
    assert_eq!(receiver.take_arrived()?, arrived);
    Ok(())
}

#[test]
fn a_gone_receiver_releases_its_arrival_function_and_a_wake_no_longer_runs_it() {
    let (sender, receiver) = mailbox::<Item>();
    let wakes = Arc::new(Mutex::new(0));
    let counted = Arc::clone(&wakes);
    receiver.on_arrival(move || *lock_ignoring_poison(&counted) += 1);
    let wake_up = receiver.waker();
    wake_up.wake();
    assert_eq!(*lock_ignoring_poison(&wakes), 2);
    drop(receiver);
    assert_eq!(Arc::strong_count(&wakes), 1);
    wake_up.wake();
    drop(sender);
    assert_eq!(*lock_ignoring_poison(&wakes), 2);
}

#[test]
fn an_outlet_pushes_each_converted_item_into_the_mailbox() -> TestResult {
    let (sender, receiver) = mailbox();
    let outlet = sender.outlet(|value| set(0, value));
    outlet.clone().push(1.0)?;
    outlet.push(2.0)?;
    assert_eq!(receiver.take()?, [Item::Set { key: 0, value: 2.0 }]);
    drop(receiver);
    assert_eq!(outlet.push(3.0), Err(Closed));
    Ok(())
}

#[test]
fn an_outlet_into_a_closed_intake_delivers_the_item_once_the_intake_opens() -> TestResult {
    let (sender, receiver) = mailbox();
    let intake = receiver.intake();
    intake.close();
    let outlet = sender.outlet(step);
    outlet.push(1.0)?;
    assert_eq!(receiver.take_arrived()?, []);
    intake.open();
    assert_eq!(receiver.take_arrived()?, [step(1.0)]);
    Ok(())
}

struct RecordedActivity {
    busy: Arc<AtomicBool>,
}

impl Activity for RecordedActivity {
    fn work(&mut self) {
        self.busy.store(true, Ordering::SeqCst);
    }

    fn rest(&mut self) {
        self.busy.store(false, Ordering::SeqCst);
    }
}

#[test]
fn dropping_the_last_sender_wakes_a_resting_receiver_into_working() {
    let busy = Arc::new(AtomicBool::new(true));
    let activity = Box::new(RecordedActivity {
        busy: Arc::clone(&busy),
    });
    let (sender, receiver) = mailbox_followed_by::<Item>(Some(activity));
    receiver.rest_if_empty();
    assert!(!busy.load(Ordering::SeqCst));
    drop(sender);
    assert!(busy.load(Ordering::SeqCst));
}
