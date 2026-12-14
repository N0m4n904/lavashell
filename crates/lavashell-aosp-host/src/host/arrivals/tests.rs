// SPDX-License-Identifier: GPL-3.0-only
use super::{Arrived, Senders, polled_mailbox, wait_for_ready};
use lavashell_actor::{Closed, Merge, MergeEffect};
use rustix::io::Errno;

#[derive(Debug, PartialEq)]
struct Arrival(u8);

impl Merge for Arrival {
    type Key = ();

    fn effect(&self) -> MergeEffect<()> {
        MergeEffect::Appends
    }
}

#[derive(Debug, thiserror::Error)]
enum TestError {
    #[error(transparent)]
    Event(#[from] Errno),
    #[error(transparent)]
    Push(#[from] Closed),
}

#[test]
fn items_pushed_before_the_senders_left_arrive_with_the_news_that_they_left()
-> Result<(), TestError> {
    let (sender, arrivals) = polled_mailbox()?;
    for item in 0..3 {
        sender.deliver(Arrival(item))?;
    }
    drop(sender);
    let Arrived { items, senders } = arrivals.take()?;
    assert_eq!(items, [Arrival(0), Arrival(1), Arrival(2)]);
    assert!(matches!(senders, Senders::Gone));
    Ok(())
}

#[test]
fn an_item_pushed_after_a_take_wakes_the_polling_thread_again() -> Result<(), TestError> {
    let (sender, arrivals) = polled_mailbox()?;
    let Arrived { items, senders } = arrivals.take()?;
    assert!(items.is_empty() && matches!(senders, Senders::Remain));
    sender.deliver(Arrival(1))?;
    assert_eq!(wait_for_ready([((), arrivals.poll_fd())])?, [()]);
    let Arrived { items, senders } = arrivals.take()?;
    assert!(items == [Arrival(1)] && matches!(senders, Senders::Remain));
    Ok(())
}
