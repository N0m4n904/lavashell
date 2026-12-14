// SPDX-License-Identifier: GPL-3.0-only
use crate::Error;
use lavashell_renderer::{CompletionStatus, FailureList};
use lavashell_vulkan::{Commands, DeviceQueue, Status, Submission, Submitted};

pub struct Completion(Pending);

enum Pending {
    Signal(Submission),
    Commands(Submitted),
}

impl Completion {
    pub(super) fn after_submitted(queue: &mut DeviceQueue) -> Result<Self, Error> {
        (queue.signal())
            .map(|signal| Self(Pending::Signal(signal)))
            .map_err(Error::SubmitCompletion)
    }

    pub(super) fn of_commands(submitted: Submitted) -> Self {
        Self(Pending::Commands(submitted))
    }

    pub(super) fn reclaim(self, queue: &mut DeviceQueue) -> Result<Option<Commands>, Error> {
        match self.0 {
            Pending::Signal(_) => Ok(None),
            Pending::Commands(mut submitted) => {
                (submitted.try_reclaim(queue)).map_err(Error::CompletionStatus)
            }
        }
    }

    pub fn status(&self, queue: &mut DeviceQueue) -> Result<CompletionStatus, Error> {
        let status = match &self.0 {
            Pending::Signal(submission) => submission.status(queue),
            Pending::Commands(submitted) => submitted.status(queue),
        };
        match status.map_err(Error::CompletionStatus)? {
            Status::Pending => Ok(CompletionStatus::Pending),
            Status::Complete => Ok(CompletionStatus::Complete),
        }
    }

    pub fn poll_status(&self) -> Result<CompletionStatus, Error> {
        let status = match &self.0 {
            Pending::Signal(submission) => submission.poll_status(),
            Pending::Commands(submitted) => submitted.poll_status(),
        };
        match status.map_err(Error::CompletionStatus)? {
            Status::Pending => Ok(CompletionStatus::Pending),
            Status::Complete => Ok(CompletionStatus::Complete),
        }
    }
}

pub(super) fn finish_completed<T>(
    entries: &mut Vec<T>,
    queue: &mut DeviceQueue,
    completion: impl Fn(&T) -> &Completion,
    mut finish: impl FnMut(T, &mut DeviceQueue),
) -> Result<(), Error> {
    let mut failures = FailureList::default();
    for entry in std::mem::take(entries) {
        match completion(&entry).status(queue) {
            Ok(CompletionStatus::Complete) => finish(entry, queue),
            Ok(CompletionStatus::Pending) => entries.push(entry),
            Err(error) => {
                failures.push(error);
                entries.push(entry);
            }
        }
    }
    failures.into_result()
}
