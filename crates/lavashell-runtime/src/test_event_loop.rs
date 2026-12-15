// SPDX-License-Identifier: GPL-3.0-only
use lavashell_actor::{
    Clock, DrainReceiver, DrainSender, EventLoop, Flow, SteppedClock, TimedEventLoop, TimedFlow,
    Timeout, drain_queue,
};
use lavashell_enum_values::enum_with_values;
use std::cell::RefCell;
use std::collections::{BTreeSet, VecDeque};
use std::iter;
use std::sync::Arc;
use std::time::Duration;

enum Turns {
    Untimed(Box<dyn FnMut() -> Flow>),
    Timed(Box<dyn FnMut() -> TimedFlow>),
}

enum_with_values! {
    #[derive(Clone, Copy, Debug)]
    pub(crate) enum WakeOrder {
        FirstWokenFirst,
        LastWokenFirst,
    }

    pub(crate) const ALL;
}

pub(crate) struct SteppedEventLoop {
    clock: SteppedClock,
    order: WakeOrder,
    slots: RefCell<Vec<Option<Turns>>>,
    woken_sender: DrainSender<usize>,
    woken_receiver: DrainReceiver<usize>,
    woken: RefCell<VecDeque<usize>>,
    alarms: RefCell<BTreeSet<(Duration, usize)>>,
}

impl SteppedEventLoop {
    pub(crate) fn new(clock: SteppedClock, order: WakeOrder) -> Self {
        let (woken_sender, woken_receiver) = drain_queue();
        Self {
            clock,
            order,
            slots: RefCell::default(),
            woken_sender,
            woken_receiver,
            woken: RefCell::default(),
            alarms: RefCell::default(),
        }
    }

    fn drain_woken(&self) {
        let mut arrived = Vec::new();
        self.woken_receiver.drain(&mut arrived);
        self.woken.borrow_mut().extend(arrived);
    }

    pub(crate) fn run_until_idle(&self) {
        while self.take_woken_turn().is_some() {}
    }

    pub(crate) fn next_alarm(&self) -> Option<Duration> {
        self.alarms.borrow().first().map(|&(time, _)| time)
    }

    pub(crate) fn ring_next_alarm(&self) -> Option<Duration> {
        let (time, position) = self.alarms.borrow_mut().pop_first()?;
        self.clock.advance_to(time);
        self.wake(position);
        self.run_until_idle();
        Some(time)
    }

    pub(crate) fn woken_turns(&self) -> usize {
        self.drain_woken();
        self.woken.borrow().len()
    }

    pub(crate) fn turns_left(&self) -> usize {
        self.slots.borrow().iter().flatten().count()
    }

    fn add(&self, turns: Turns) -> Arc<dyn Fn() + Send + Sync> {
        let mut slots = self.slots.borrow_mut();
        let position = slots.len();
        slots.push(Some(turns));
        let woken = self.woken_sender.clone();
        Arc::new(move || assert!(woken.send(position).is_ok()))
    }

    fn wake(&self, position: usize) {
        assert!(self.woken_sender.send(position).is_ok());
    }

    pub(crate) fn take_woken_turn(&self) -> Option<()> {
        let mut woken = || {
            self.drain_woken();
            let mut woken = self.woken.borrow_mut();
            match self.order {
                WakeOrder::FirstWokenFirst => woken.pop_front(),
                WakeOrder::LastWokenFirst => woken.pop_back(),
            }
        };
        iter::from_fn(&mut woken).find_map(|position| self.take_turn(position))
    }

    fn take_turn(&self, position: usize) -> Option<()> {
        let turns = self.slots.borrow_mut().get_mut(position)?.take()?;
        (self.alarms.borrow_mut()).retain(|&(_, armed)| armed != position);
        let kept = match turns {
            Turns::Untimed(mut take_turn) => {
                (take_turn() == Flow::Continue).then_some(Turns::Untimed(take_turn))
            }
            Turns::Timed(mut take_turn) => match take_turn() {
                TimedFlow::Stop => None,
                TimedFlow::Wait(timeout) => {
                    self.arm(position, timeout);
                    Some(Turns::Timed(take_turn))
                }
            },
        };
        if let Some(slot) = self.slots.borrow_mut().get_mut(position) {
            *slot = kept;
        }
        Some(())
    }

    fn arm(&self, position: usize, timeout: Timeout) {
        match timeout {
            Timeout::Unbounded => {}
            Timeout::Passed => self.wake(position),
            Timeout::After(left) => {
                (self.alarms.borrow_mut()).extend([(self.clock.now() + left, position)]);
            }
        }
    }
}

impl EventLoop for SteppedEventLoop {
    fn add_turns(&self, take_turn: Box<dyn FnMut() -> Flow>) -> Arc<dyn Fn() + Send + Sync> {
        self.add(Turns::Untimed(take_turn))
    }
}

impl TimedEventLoop for SteppedEventLoop {
    fn add_timed_turns(
        &self,
        take_turn: Box<dyn FnMut() -> TimedFlow>,
    ) -> Arc<dyn Fn() + Send + Sync> {
        self.add(Turns::Timed(take_turn))
    }
}
