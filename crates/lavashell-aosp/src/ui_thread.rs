// SPDX-License-Identifier: GPL-3.0-only
#![forbid(unsafe_code)]
use jni::{Env, JavaVM};
use lavashell_actor::{Closed, Merge, MergeEffect, Sender};
use lavashell_aosp_host::{Arrivals, Arrived, Senders, polled_mailbox};
use lavashell_error_chain::message_chain;
use ndk::looper::{FdEvent, ForeignLooper, LooperError};
use rustix::io::Errno;
use std::os::fd::AsFd;
use std::panic::{self, AssertUnwindSafe};
use std::sync::Arc;

struct UiTask(Box<dyn FnOnce(&mut Env<'_>) + Send>);

impl Merge for UiTask {
    type Key = ();

    fn effect(&self) -> MergeEffect<()> {
        MergeEffect::Appends
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Watch {
    Continue,
    Stop,
}

#[derive(Clone)]
pub struct UiThread {
    posted: Sender<UiTask>,
}

#[derive(Debug, thiserror::Error)]
pub enum UiThreadError {
    #[error("the calling thread does not have a looper to run tasks")]
    NoLooper,
    #[error("cannot read the virtual machine that runs the UI thread")]
    ReadVirtualMachine(#[source] jni::errors::Error),
    #[error("cannot create the arrival event for the UI thread")]
    CreateArrivalEvent(#[source] Errno),
    #[error("the looper of the UI thread failed to watch the arrival event")]
    WatchArrivalEvent(#[source] LooperError),
    #[error("the UI thread no longer runs posted tasks")]
    Stopped(#[source] Closed),
}

#[derive(Debug, thiserror::Error)]
enum UiTaskFailure {
    #[error("a task on the UI thread left a pending exception")]
    PendingException(#[source] jni::errors::Error),
    #[error("cannot attach the UI thread to the virtual machine, so a posted task did not run")]
    AttachThread(#[source] jni::errors::Error),
    #[error("cannot read the arrival event, so the UI thread stops running posted tasks")]
    ReadArrivalEvent(#[source] Errno),
    #[error("the arrival event reported {0:?}, so the UI thread stops running posted tasks")]
    BrokenArrivalEvent(FdEvent),
}

struct PostedTasks {
    vm: JavaVM,
    arrivals: Arrivals<UiTask>,
}

impl UiThread {
    pub fn new(env: &Env<'_>) -> Result<Self, UiThreadError> {
        let looper = ForeignLooper::for_thread().ok_or(UiThreadError::NoLooper)?;
        let vm = env
            .get_java_vm()
            .map_err(UiThreadError::ReadVirtualMachine)?;
        let (posted, arrivals) = polled_mailbox().map_err(UiThreadError::CreateArrivalEvent)?;
        let tasks = Arc::new(PostedTasks { vm, arrivals });
        let watched = Arc::clone(&tasks);
        looper
            .add_fd_with_callback(tasks.arrivals.as_fd(), FdEvent::INPUT, move |_, events| {
                watched.run(events) == Watch::Continue
            })
            .map_err(UiThreadError::WatchArrivalEvent)?;
        Ok(Self { posted })
    }

    pub fn post(
        &self,
        task: impl FnOnce(&mut Env<'_>) + Send + 'static,
    ) -> Result<(), UiThreadError> {
        (self.posted.deliver(UiTask(Box::new(task)))).map_err(UiThreadError::Stopped)
    }
}

impl PostedTasks {
    fn run(&self, events: FdEvent) -> Watch {
        if events.intersects(FdEvent::ERROR | FdEvent::HANGUP | FdEvent::INVALID) {
            log::warn!(
                "{}",
                message_chain(UiTaskFailure::BrokenArrivalEvent(events))
            );
            return Watch::Stop;
        }
        let Arrived { items, senders } = match self.arrivals.take() {
            Ok(arrived) => arrived,
            Err(failure) => {
                log::warn!(
                    "{}",
                    message_chain(UiTaskFailure::ReadArrivalEvent(failure))
                );
                return Watch::Stop;
            }
        };
        for UiTask(task) in items {
            self.run_task(task);
        }
        match senders {
            Senders::Remain => Watch::Continue,
            Senders::Gone => Watch::Stop,
        }
    }

    fn run_task(&self, task: Box<dyn FnOnce(&mut Env<'_>) + Send>) {
        let ran = self.vm.attach_current_thread(|env| {
            if panic::catch_unwind(AssertUnwindSafe(|| task(env))).is_err() {
                log::error!("a task on the UI thread panicked");
            }
            env.exception_catch()
        });
        let failure = match ran {
            Ok(()) => return,
            Err(caught @ jni::errors::Error::CaughtJavaException { .. }) => {
                UiTaskFailure::PendingException(caught)
            }
            Err(failure) => UiTaskFailure::AttachThread(failure),
        };
        log::warn!("{}", message_chain(failure));
    }
}
