// SPDX-License-Identifier: GPL-3.0-only
#![forbid(unsafe_code)]

mod actor;
mod actor_end;
mod actor_home;
mod actor_turns;
mod clock;
mod consistent_cell;
mod drain_queue;
mod event_loop;
mod frame_batcher;
mod latest;
mod lock;
mod mailbox;
mod merge;
#[cfg(unix)]
mod monotonic_clock;
mod outlet;
mod pending;
#[cfg(unix)]
mod spawn;
mod spawn_errors;
mod stepped_clock;
#[cfg(unix)]
mod system_clock;
#[cfg(test)]
mod test_items;
#[cfg(test)]
mod test_loop;
#[cfg(unix)]
mod thread_loop;
#[cfg(unix)]
mod turn_table;

pub use actor::{Actor, Flow};
pub use actor_end::JoinAttempt;
pub use actor_home::{ActorHome, Spawned};
pub use actor_turns::spawn_on;
pub use clock::{Activity, Clock, Timeout, Waiter, mailbox_on};
pub use consistent_cell::ConsistentCell;
pub use drain_queue::{DrainReceiver, DrainSender, drain_queue};
pub use event_loop::{EventLoop, TimedEventLoop, TimedFlow};
pub use frame_batcher::{Frame, FrameBatcher};
pub use latest::{Latest, Publication};
pub use lock::{LockPoisoned, lock_ignoring_poison, lock_unpoisoned};
#[cfg(unix)]
pub use lock::{wait_ignoring_poison, wait_unpoisoned};
pub use mailbox::{Closed, Intake, Offered, Receiver, Sender, Waker, mailbox};
pub use merge::{Merge, MergeEffect};
#[cfg(unix)]
pub use monotonic_clock::MonotonicClock;
pub use outlet::Outlet;
#[cfg(unix)]
pub use spawn::{Handle, spawn, spawn_background};
pub use spawn_errors::{JoinError, SpawnError};
pub use stepped_clock::SteppedClock;
#[cfg(unix)]
pub use system_clock::SystemClock;
