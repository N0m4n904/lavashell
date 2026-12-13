// SPDX-License-Identifier: GPL-3.0-only
use super::StreamRoute;
use lavashell_actor::{Closed, LockPoisoned, Outlet, lock_ignoring_poison};
use std::panic;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Barrier, Mutex};
use std::thread;

struct RecordOnDrop {
    id: u32,
    order: Arc<Mutex<Vec<u32>>>,
}

impl Drop for RecordOnDrop {
    fn drop(&mut self) {
        lock_ignoring_poison(&self.order).push(self.id);
    }
}

fn tagged(id: u32, order: &Arc<Mutex<Vec<u32>>>) -> RecordOnDrop {
    RecordOnDrop {
        id,
        order: Arc::clone(order),
    }
}

struct ReenterOnDrop {
    route: Arc<StreamRoute<Option<Self>>>,
    saw_closed: Arc<AtomicBool>,
}

impl Drop for ReenterOnDrop {
    fn drop(&mut self) {
        let closed = self.route.send(None).is_err();
        self.saw_closed.store(closed, Ordering::Release);
    }
}

#[test]
fn connect_preserves_fifo_order_when_send_races_with_draining() -> Result<(), LockPoisoned> {
    let route = Arc::new(StreamRoute::<u32>::default());
    let order = Arc::new(Mutex::new(Vec::new()));
    assert_eq!(route.send(1), Ok(()));

    let entered = Arc::new(Barrier::new(2));
    let release = Arc::new(Barrier::new(2));
    let on_enter = Arc::clone(&entered);
    let on_release = Arc::clone(&release);
    let recorded = Arc::clone(&order);
    let first_call = AtomicBool::new(true);
    let outlet = Outlet::new(move |item: u32| {
        if first_call.swap(false, Ordering::AcqRel) {
            let _entered = on_enter.wait();
            let _released = on_release.wait();
        }
        lock_ignoring_poison(&recorded).push(item);
        Ok(())
    });

    let connecting = Arc::clone(&route);
    let handle = thread::spawn(move || connecting.connect(&outlet));

    let _entered = entered.wait();
    assert_eq!(route.send(2), Ok(()));
    let _released = release.wait();
    handle
        .join()
        .unwrap_or_else(|panicked| panic::resume_unwind(panicked))?;

    assert_eq!(route.send(3), Ok(()));
    assert_eq!(*lock_ignoring_poison(&order), vec![1, 2, 3]);
    Ok(())
}

#[test]
fn connect_does_not_revive_an_ended_route() -> Result<(), LockPoisoned> {
    let route = StreamRoute::<u32>::default();
    route.end();
    let pushed = Arc::new(AtomicUsize::new(0));
    let seen = Arc::clone(&pushed);
    let outlet = Outlet::new(move |_item: u32| {
        let _previous = seen.fetch_add(1, Ordering::AcqRel);
        Ok(())
    });
    route.connect(&outlet)?;
    assert_eq!(route.send(1), Err(Closed));
    assert_eq!(pushed.load(Ordering::Acquire), 0);
    Ok(())
}

#[test]
fn end_during_connect_keeps_the_route_ended() -> Result<(), LockPoisoned> {
    let route = Arc::new(StreamRoute::<RecordOnDrop>::default());
    let dropped = Arc::new(Mutex::new(Vec::new()));
    assert_eq!(route.send(tagged(1, &dropped)), Ok(()));
    assert_eq!(route.send(tagged(2, &dropped)), Ok(()));

    let entered = Arc::new(Barrier::new(2));
    let release = Arc::new(Barrier::new(2));
    let on_enter = Arc::clone(&entered);
    let on_release = Arc::clone(&release);
    let pushed = Arc::new(AtomicUsize::new(0));
    let seen = Arc::clone(&pushed);
    let outlet = Outlet::new(move |item: RecordOnDrop| {
        if seen.fetch_add(1, Ordering::AcqRel) == 0 {
            let _entered = on_enter.wait();
            let _released = on_release.wait();
        }
        drop(item);
        Ok(())
    });

    let connecting = Arc::clone(&route);
    let handle = thread::spawn(move || connecting.connect(&outlet));

    let _entered = entered.wait();
    route.end();
    assert_eq!(*lock_ignoring_poison(&dropped), vec![2]);
    let _released = release.wait();
    handle
        .join()
        .unwrap_or_else(|panicked| panic::resume_unwind(panicked))?;

    assert_eq!(route.send(tagged(3, &dropped)), Err(Closed));
    assert_eq!(pushed.load(Ordering::Acquire), 1);
    assert_eq!(*lock_ignoring_poison(&dropped), vec![2, 1, 3]);
    Ok(())
}

#[test]
fn end_drops_queued_tasks_outside_the_route_lock() {
    let route = Arc::new(StreamRoute::<Option<ReenterOnDrop>>::default());
    let saw_closed = Arc::new(AtomicBool::new(false));
    let guard = ReenterOnDrop {
        route: Arc::clone(&route),
        saw_closed: Arc::clone(&saw_closed),
    };
    assert_eq!(route.send(Some(guard)), Ok(()));
    route.end();
    assert!(saw_closed.load(Ordering::Acquire));
}
