// SPDX-License-Identifier: GPL-3.0-only

mod allocation;
mod release;
#[cfg(test)]
mod tests;

use super::completion::finish_completed;
use super::deferred_release::{DeferredRelease, ReleaseQueue};
use super::{CompletedScene, Completion, PendingScene, SceneCompletion, VulkanRenderer};
use crate::Error;
use allocation::Allocation;
pub(crate) use allocation::SCENE_COLOR;
use lavashell_renderer::FailureList;
use lavashell_vulkan::{
    BoundExternalImage, DeviceQueue, ExportableImage, ExternalRelease, HeldImage, Image,
    LentRelease, PendingReturn, Recording, ReleaseLender, Status, Submitted,
};
pub use release::{CompletedRelease, PendingRelease, ReleaseProgress};
use std::rc::Rc;
use std::sync::{Arc, Weak};
use std::time::Duration;

pub struct ExternalImage {
    lent: LentRelease,
}

impl ExternalImage {
    pub fn release(
        queue: &mut DeviceQueue,
        recording: Recording,
        image: ExportableImage,
        lender: Arc<dyn ReleaseLender>,
    ) -> Result<Self, Error> {
        let completed = PendingRelease::submit(queue, recording, image, lender)?.wait(queue)?;
        Ok(completed.image)
    }
}

#[derive(Default)]
pub(super) struct Imports {
    allocations: Vec<Imported>,
    queued: ReleaseQueue<Leased>,
    released: Vec<Released>,
    evicted: Vec<Evicted>,
    unreleased: Vec<Leased>,
    kept_until_idle: Vec<Rc<Allocation>>,
}

struct Imported {
    owner: Weak<Image>,
    allocation: Rc<Allocation>,
}

pub(super) struct Leased {
    allocation: Rc<Allocation>,
    acquired: Submitted,
    held: HeldImage,
}

struct Released {
    allocation: Rc<Allocation>,
    acquired: Submitted,
    handed_back: PendingReturn,
}

impl Released {
    fn status(&self, queue: &mut DeviceQueue) -> Result<Status, lavashell_vulkan::Error> {
        Ok(
            match (
                self.acquired.status(queue)?,
                self.handed_back.status(queue)?,
            ) {
                (Status::Complete, Status::Complete) => Status::Complete,
                _ => Status::Pending,
            },
        )
    }

    fn reclaim(self, queue: &mut DeviceQueue) -> Result<(), Error> {
        let acquired = queue
            .wait_for(self.acquired)
            .map_err(Error::ReleaseSceneStatus)?;
        let handed_back = (self.handed_back.finish(queue)).map_err(Error::ReleaseSceneStatus)?;
        self.allocation.returned([acquired, handed_back]);
        Ok(())
    }
}

struct Evicted {
    completion: Completion,
    allocations: Vec<Rc<Allocation>>,
}

impl Evicted {
    fn finish(self) {
        drop(self.allocations);
    }
}

impl Imports {
    pub fn clear(&mut self) {
        self.released.clear();
        self.evicted.clear();
        self.unreleased.clear();
        self.kept_until_idle.clear();
        self.allocations.clear();
    }

    fn drop_finished(&mut self, queue: &mut DeviceQueue) -> Result<(), Error> {
        let mut failures = FailureList::default();
        failures.add(finish_completed(
            &mut self.evicted,
            queue,
            |evicted| &evicted.completion,
            |evicted, _| evicted.finish(),
        ));
        for released in std::mem::take(&mut self.released) {
            match released.status(queue) {
                Ok(Status::Pending) => self.released.push(released),
                Ok(Status::Complete) => failures.add(released.reclaim(queue)),
                Err(error) => {
                    self.released.push(released);
                    failures.push(Error::ReleaseSceneStatus(error));
                }
            }
        }
        failures.into_result()
    }
}

pub struct SceneImage {
    bound: BoundExternalImage,
    _shown_until_dropped: Lease,
}

impl SceneImage {
    #[must_use]
    pub const fn bound(&self) -> &BoundExternalImage {
        &self.bound
    }
}

pub(super) struct Lease {
    leased: Option<Leased>,
    hand_back: DeferredRelease<Leased>,
}

impl Drop for Lease {
    fn drop(&mut self) {
        if let Some(leased) = self.leased.take()
            && let Err(leased) = self.hand_back.defer(leased)
        {
            drop(leased);
        }
    }
}

impl VulkanRenderer {
    pub fn poll_scene_imports(&mut self) -> Result<(), Error> {
        let Some(queue) = &mut self.queue else {
            return Ok(());
        };
        queue.poll_retired();
        let queued = self.imported.queued.take_deferred();
        let mut failures = FailureList::default();
        failures.add(self.hand_back(queued));
        if let Some(queue) = &mut self.queue {
            failures.add(self.imported.drop_finished(queue));
        }
        failures.add(self.evict_dropped());
        failures.into_result()
    }

    fn hand_back(&mut self, queued: Vec<Leased>) -> Result<(), Error> {
        let imports = &mut self.imported;
        let queue = self.queue.as_mut().ok_or(Error::QueueRetired)?;
        let mut failures = FailureList::default();
        let unreleased = std::mem::take(&mut imports.unreleased);
        for Leased {
            allocation,
            acquired,
            held,
        } in unreleased.into_iter().chain(queued)
        {
            let handed_back = match allocation.recording() {
                Ok(recording) => held.release(queue, recording),
                Err(error) => Err((Box::new(held), error)),
            };
            match handed_back {
                Ok(handed_back) => imports.released.push(Released {
                    allocation,
                    acquired,
                    handed_back,
                }),
                Err((held, error)) => {
                    imports.unreleased.push(Leased {
                        allocation,
                        acquired,
                        held: *held,
                    });
                    failures.push(Error::ReleaseScene(error));
                }
            }
        }
        failures.into_result()
    }

    fn evict_dropped(&mut self) -> Result<(), Error> {
        let imports = &mut self.imported;
        let (dropped, kept) = std::mem::take(&mut imports.allocations)
            .into_iter()
            .partition::<Vec<_>, _>(|imported| {
                imported.owner.strong_count() == 0 && Rc::strong_count(&imported.allocation) == 1
            });
        imports.allocations = kept;
        if dropped.is_empty() {
            return Ok(());
        }
        let allocations = dropped.into_iter().map(|imported| imported.allocation);
        let queue = self.queue.as_mut().ok_or(Error::QueueRetired)?;
        match Completion::after_submitted(queue) {
            Ok(completion) => {
                imports.evicted.push(Evicted {
                    completion,
                    allocations: allocations.collect(),
                });
                Ok(())
            }
            Err(error) => {
                imports.kept_until_idle.extend(allocations);
                Err(error)
            }
        }
    }

    pub fn import_scene(
        &mut self,
        external: ExternalImage,
        generation: u64,
        produced_at: Duration,
    ) -> Result<PendingScene, Error> {
        self.poll_scene_imports()?;
        let allocation = self.imported_allocation(external.lent.release())?;
        let queue = self.queue.as_mut().ok_or(Error::QueueRetired)?;
        let (acquired, held) = allocation.acquire(queue, external.lent)?;
        let bound = allocation.bound(&held);
        let lease = Lease {
            leased: Some(Leased {
                allocation,
                acquired,
                held,
            }),
            hand_back: self.imported.queued.create_handle(),
        };
        Ok(PendingScene {
            scene: CompletedScene {
                generation,
                produced_at,
                content: SceneImage {
                    bound,
                    _shown_until_dropped: lease,
                },
            },
            completion: SceneCompletion::already_written(),
        })
    }

    fn imported_allocation(&mut self, release: &ExternalRelease) -> Result<Rc<Allocation>, Error> {
        let imports = &mut self.imported;
        let owner = release.exported_from();
        let existing =
            (imports.allocations.iter()).find(|imported| Weak::ptr_eq(&imported.owner, &owner));
        if let Some(imported) = existing {
            return Ok(imported.allocation.clone());
        }
        let allocation = Rc::new(Allocation::import(&self.device, release)?);
        imports.allocations.push(Imported {
            owner,
            allocation: allocation.clone(),
        });
        Ok(allocation)
    }
}
