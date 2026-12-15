// SPDX-License-Identifier: GPL-3.0-only
use crate::device_queue::SubmissionId;
use crate::device_queue::retirement::RetirementWork;
use crate::{Device, Error, ExtensionSet};
use ash::vk;
use std::sync::Arc;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Status {
    Complete,
    Pending,
}

pub(crate) struct FenceHandle {
    device: Arc<Device>,
    handle: vk::Fence,
}

impl FenceHandle {
    pub(crate) fn status_raw(&self) -> Result<Status, Error> {
        // SAFETY: ash 0.38 offers vkGetFenceStatus only as an unsafe function. The fence was created on the device, of
        // which this fence has an `Arc`.
        let signaled = unsafe { self.device.ash().get_fence_status(self.handle) };
        match signaled {
            Ok(true) => Ok(Status::Complete),
            Ok(false) => Ok(Status::Pending),
            Err(status) => {
                if status == vk::Result::ERROR_DEVICE_LOST {
                    self.device.retire(RetirementWork::DeviceLost);
                }
                Err(Error::FenceStatus(status))
            }
        }
    }

    pub(crate) fn wait_raw(&self) -> Result<(), Error> {
        // SAFETY: ash 0.38 offers vkWaitForFences only as an unsafe function. The fence was created on the device, of
        // which this fence has an `Arc`. `u64::MAX` nanoseconds is the longest timeout Vulkan can express, so the wait
        // ends only when the fence signals or the device is lost.
        let waited = unsafe {
            self.device
                .ash()
                .wait_for_fences(&[self.handle], true, u64::MAX)
        };
        waited.map_err(Error::WaitFence)
    }
}

impl Drop for FenceHandle {
    fn drop(&mut self) {
        // SAFETY: ash 0.38 offers vkDestroyFence only as an unsafe function. The fence was created on the live device.
        // A fence is signaled only by a queue submission or swapchain acquisition/presentation. Active fences are
        // retired through `DeviceQueue` and `FenceWaiter`, which both hold an `Arc<FenceHandle>` until the fence has
        // signaled or the device is observed lost, so destruction is never concurrent with `vkWaitForFences` or GPU
        // use. If a wait fails without device loss during teardown, waiter shutdown, or orphan cleanup, or a rejected
        // presentation fence is still unsignaled at teardown, the handle is forgotten rather than destroyed while
        // potentially in use.
        unsafe { self.device.ash().destroy_fence(self.handle, None) };
    }
}

pub(crate) struct Fence {
    inner: Arc<FenceHandle>,
    submission: Option<SubmissionId>,
}

impl Fence {
    pub(crate) fn new(device: &Arc<Device>) -> Result<Self, Error> {
        // SAFETY: ash 0.38 offers vkCreateFence only as an unsafe function. The device is live through its `Arc`, and
        // the create info has no chain.
        let handle = unsafe {
            device
                .ash()
                .create_fence(&vk::FenceCreateInfo::default(), None)
        };
        Ok(Self {
            inner: Arc::new(FenceHandle {
                device: device.clone(),
                handle: handle.map_err(Error::CreateFence)?,
            }),
            submission: None,
        })
    }

    pub(crate) fn device(&self) -> &Arc<Device> {
        &self.inner.device
    }

    pub(crate) fn handle(&self) -> vk::Fence {
        self.inner.handle
    }

    pub(crate) fn shared(&self) -> Arc<FenceHandle> {
        Arc::clone(&self.inner)
    }

    pub(crate) const fn submission_id(&self) -> Option<SubmissionId> {
        self.submission
    }

    pub(crate) const fn set_submission_id(&mut self, id: SubmissionId) {
        self.submission = Some(id);
    }

    pub(crate) const fn is_watched(&self) -> bool {
        self.submission.is_some()
    }

    pub(crate) fn status_raw(&self) -> Result<Status, Error> {
        self.inner.status_raw()
    }

    pub(crate) fn wait_raw(&self) -> Result<(), Error> {
        self.inner.wait_raw()
    }
}

pub struct Semaphore {
    device: Arc<Device>,
    handle: vk::Semaphore,
}

impl Semaphore {
    pub fn new(device: &Arc<Device>) -> Result<Arc<Self>, Error> {
        let handle = create(device, &vk::SemaphoreCreateInfo::default())?;
        Ok(Arc::new(Self {
            device: device.clone(),
            handle,
        }))
    }

    #[must_use]
    pub fn handle(&self) -> vk::Semaphore {
        self.handle
    }

    #[must_use]
    pub fn device(&self) -> &Arc<Device> {
        &self.device
    }
}

impl Drop for Semaphore {
    fn drop(&mut self) {
        // SAFETY: The semaphore was created on the live device. The swapchain acquisition and presentation have an `Arc`
        // to the semaphore until their fence signals. Code that gives the handle to a queue has an `Arc` until that
        // work completes or retires through `DeviceQueue` (which submits a wait before destroying an unconsumed
        // semaphore, or forgets it if the wait cannot be submitted at teardown or after queue close, unless the device
        // is lost). So the semaphore does not have a pending wait or signal. ash 0.38 offers vkDestroySemaphore only
        // as an unsafe function.
        unsafe { self.device.ash().destroy_semaphore(self.handle, None) };
    }
}

pub(crate) struct SyncFdSemaphore {
    device: Arc<Device>,
    handle: vk::Semaphore,
}

impl SyncFdSemaphore {
    pub(crate) fn new(device: &Arc<Device>) -> Result<Self, Error> {
        device.require(&[ash::khr::external_semaphore_fd::NAME])?;
        let mut export = vk::ExportSemaphoreCreateInfo::default()
            .handle_types(vk::ExternalSemaphoreHandleTypeFlags::SYNC_FD);
        let handle = create(
            device,
            &vk::SemaphoreCreateInfo::default().push_next(&mut export),
        )?;
        Ok(Self {
            device: device.clone(),
            handle,
        })
    }

    pub(crate) fn handle(&self) -> vk::Semaphore {
        self.handle
    }
}

impl Drop for SyncFdSemaphore {
    fn drop(&mut self) {
        // SAFETY: ash 0.38 offers vkDestroySemaphore only as an unsafe function. The semaphore was created on the live
        // device. The `Submission` that contains the semaphore holds it until its fence completes or retires through
        // `DeviceQueue`, and the queue signals that fence after the semaphore.
        unsafe { self.device.ash().destroy_semaphore(self.handle, None) };
    }
}

fn create(device: &Device, info: &vk::SemaphoreCreateInfo) -> Result<vk::Semaphore, Error> {
    // SAFETY: ash 0.38 offers vkCreateSemaphore only as an unsafe function. The device is live while it is borrowed,
    // and the chain of `info` was built from typed structures of extensions the callers required.
    unsafe { device.ash().create_semaphore(info, None) }.map_err(Error::CreateSemaphore)
}
