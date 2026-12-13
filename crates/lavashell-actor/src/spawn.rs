// SPDX-License-Identifier: GPL-3.0-only
use crate::thread_loop::ThreadLoop;
use crate::{Actor, JoinError, Merge, Receiver, SpawnError, spawn_on};
use std::cell::Cell;
use std::io;
use std::panic::{self, AssertUnwindSafe};
use std::rc::Rc;
use std::sync::mpsc;
use std::thread::{self, JoinHandle};

#[derive(Clone, Copy)]
pub(crate) enum ThreadPriority {
    Inherited,
    Background,
}

impl ThreadPriority {
    fn apply_to_current_thread(self) -> Result<(), io::Error> {
        match self {
            Self::Inherited => Ok(()),
            Self::Background => lower_current_thread_priority(),
        }
    }
}

#[cfg(any(target_os = "linux", target_os = "android"))]
fn lower_current_thread_priority() -> Result<(), io::Error> {
    const LOWEST_NORMAL_PRIORITY: i32 = 19;
    rustix::process::setpriority_process(Some(rustix::thread::gettid()), LOWEST_NORMAL_PRIORITY)
        .map_err(io::Error::from)
}

#[cfg(not(any(target_os = "linux", target_os = "android")))]
const fn lower_current_thread_priority() -> Result<(), io::Error> {
    Ok(())
}

pub fn spawn<A, F>(
    name: &str,
    inbox: Receiver<A::Input>,
    start: F,
) -> Result<Handle<A>, SpawnError<A::Error>>
where
    A: Actor + 'static,
    <A::Input as Merge>::Key: Send,
    F: FnOnce() -> Result<A, A::Error> + Send + 'static,
{
    spawn_with_priority(name, inbox, ThreadPriority::Inherited, start)
}

pub fn spawn_background<A, F>(
    name: &str,
    inbox: Receiver<A::Input>,
    start: F,
) -> Result<Handle<A>, SpawnError<A::Error>>
where
    A: Actor + 'static,
    <A::Input as Merge>::Key: Send,
    F: FnOnce() -> Result<A, A::Error> + Send + 'static,
{
    spawn_with_priority(name, inbox, ThreadPriority::Background, start)
}

fn spawn_with_priority<A, F>(
    name: &str,
    inbox: Receiver<A::Input>,
    priority: ThreadPriority,
    start: F,
) -> Result<Handle<A>, SpawnError<A::Error>>
where
    A: Actor + 'static,
    <A::Input as Merge>::Key: Send,
    F: FnOnce() -> Result<A, A::Error> + Send + 'static,
{
    let (reported, end) = mpsc::sync_channel(1);
    let (thread, ()) = spawn_reporting(
        name,
        inbox,
        priority,
        move || start().map(|actor| (actor, ())),
        move |ended| {
            send_unless_abandoned(&reported, ended);
        },
    )?;
    Ok(Handle { thread, end })
}

pub(crate) fn spawn_reporting<A, T, F>(
    name: &str,
    inbox: Receiver<A::Input>,
    priority: ThreadPriority,
    start: F,
    report: impl FnOnce(Result<(), JoinError<A::Error>>) + Send + 'static,
) -> Result<(JoinHandle<()>, T), SpawnError<A::Error>>
where
    A: Actor + 'static,
    T: Send + 'static,
    <A::Input as Merge>::Key: Send,
    F: FnOnce() -> Result<(A, T), A::Error> + Send + 'static,
{
    let (started, start_outcome) = mpsc::sync_channel(1);
    let thread = (thread::Builder::new().name(name.to_owned()))
        .spawn(move || {
            if let Err(error) = priority.apply_to_current_thread() {
                return send_unless_abandoned(&started, Err(SpawnError::Thread(error)));
            }
            let (actor, output) = match start() {
                Ok(started_actor) => started_actor,
                Err(error) => {
                    return send_unless_abandoned(&started, Err(SpawnError::Start(error)));
                }
            };
            send_unless_abandoned(&started, Ok(output));
            let ran = panic::catch_unwind(AssertUnwindSafe(|| run_on_this_thread(inbox, actor)));
            report(match ran {
                Ok(stopped) => stopped.map_err(JoinError::Failed),
                Err(_) => Err(JoinError::Panicked),
            });
        })
        .map_err(SpawnError::Thread)?;
    match start_outcome.recv() {
        Ok(Ok(output)) => Ok((thread, output)),
        Ok(Err(error)) => Err(error),
        Err(mpsc::RecvError) => Err(SpawnError::Panicked),
    }
}

fn send_unless_abandoned<T>(receiving: &mpsc::SyncSender<T>, outcome: T) {
    if let Err(mpsc::SendError(unread)) = receiving.send(outcome) {
        drop(unread);
    }
}

fn run_on_this_thread<A: Actor + 'static>(
    inbox: Receiver<A::Input>,
    actor: A,
) -> Result<(), A::Error> {
    let thread_loop = ThreadLoop::default();
    let end = Rc::new(Cell::new(None));
    let reported = Rc::clone(&end);
    spawn_on(&thread_loop, inbox, actor, move |ended| {
        reported.set(Some(ended));
    });
    thread_loop.run_until(&end)
}

pub struct Handle<A: Actor> {
    thread: JoinHandle<()>,
    end: mpsc::Receiver<Result<(), JoinError<A::Error>>>,
}

impl<A: Actor> Handle<A> {
    pub fn join(self) -> Result<(), JoinError<A::Error>> {
        let ended = self.end.recv();
        match (self.thread.join(), ended) {
            (Ok(()), Ok(ended)) => ended,
            (Err(_), _) | (Ok(()), Err(mpsc::RecvError)) => Err(JoinError::Panicked),
        }
    }
}

#[cfg(test)]
mod tests;
