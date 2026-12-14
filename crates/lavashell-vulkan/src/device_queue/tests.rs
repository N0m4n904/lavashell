// SPDX-License-Identifier: GPL-3.0-only
use super::PendingSemaphore;
use super::retirement::RetirementWork;
use crate::sync::Fence;
use crate::tests::{TestError, ValidatedDevice, device_with};
use crate::{Device, DeviceQueue, Features, Semaphore};
use ash::vk;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

fn open_device() -> Result<ValidatedDevice, TestError> {
    device_with(&[], Features::default())
}

fn signal_semaphore(
    device: &Arc<Device>,
    queue: &mut DeviceQueue,
) -> Result<(Arc<Semaphore>, Fence), TestError> {
    let semaphore = Semaphore::new(device)?;
    let fence = Fence::new(device)?;
    let signals = [semaphore.handle()];
    let info = vk::SubmitInfo::default().signal_semaphores(&signals);
    // SAFETY: The batch has no command buffers and waits on nothing. `semaphore` and `fence` are
    // newly created on the device and live until the caller waits on `fence` and consumes `semaphore`.
    unsafe { queue.submit(&info, &fence) }?;
    Ok((semaphore, fence))
}

#[test]
fn a_signaled_rejected_present_fence_is_destroyed_by_poll_retired() -> Result<(), TestError> {
    let mut validated = open_device()?;
    let fence = Fence::new(&validated.device)?;
    // SAFETY: The batch has no command buffers, waits on nothing and signals nothing; `fence` is
    // freshly created on the device and lives in `rejected_present_fences` until signaled.
    unsafe { validated.queue.submit(&vk::SubmitInfo::default(), &fence) }?;
    validated.queue.wait_fence(&fence)?;
    validated.queue.track_rejected_present_fence(fence);
    assert_eq!(validated.queue.rejected_present_fences.len(), 1);
    validated.queue.poll_retired();
    assert!(validated.queue.rejected_present_fences.is_empty());
    Ok(())
}

#[test]
fn an_unsignaled_rejected_present_fence_is_forgotten_at_teardown() -> Result<(), TestError> {
    let ValidatedDevice {
        mut queue,
        device,
        errors,
    } = open_device()?;
    let device_weak = Arc::downgrade(&device);
    let unsignaled = Fence::new(&device)?;
    queue.track_rejected_present_fence(unsignaled);
    drop(device);
    queue.retire_device();
    assert!(device_weak.upgrade().is_some());
    drop(errors);
    Ok(())
}

#[test]
fn resources_retired_until_idle_are_dropped_only_after_queue_idle() -> Result<(), TestError> {
    let mut validated = open_device()?;
    let marker = Arc::new(());
    let weak = Arc::downgrade(&marker);
    validated.queue.retire_until_idle(Box::new(marker));
    let signal = validated.queue.signal()?;
    validated.queue.wait_for_submission(&signal)?;
    drop(signal);
    validated.queue.poll_retired();
    assert!(weak.upgrade().is_some());
    validated.queue.wait_until_idle()?;
    assert!(weak.upgrade().is_none());
    Ok(())
}

#[test]
fn unsubmitted_semaphores_are_consumed_and_run_on_complete_during_wait_and_drain()
-> Result<(), TestError> {
    for use_wait_until_idle in [true, false] {
        let mut validated = open_device()?;
        let (semaphore, signal_fence) = signal_semaphore(&validated.device, &mut validated.queue)?;
        let semaphore_weak = Arc::downgrade(&semaphore);
        let ran = Arc::new(AtomicBool::new(false));
        let ran_in_callback = Arc::clone(&ran);
        validated
            .queue
            .unsubmitted_semaphores
            .push_back(PendingSemaphore {
                semaphore,
                on_complete: Some(Box::new(move |_queue| {
                    ran_in_callback.store(true, Ordering::Release);
                })),
                payload: Box::new(()),
            });
        if use_wait_until_idle {
            validated.queue.wait_until_idle()?;
        } else {
            validated.queue.drain_retired()?;
        }
        validated.queue.wait_fence(&signal_fence)?;
        drop(signal_fence);
        assert!(ran.load(Ordering::Acquire));
        assert!(semaphore_weak.upgrade().is_none());
        assert!(validated.queue.unsubmitted_semaphores.is_empty());
    }
    Ok(())
}

#[test]
fn orphaned_consume_semaphore_after_idle_close_is_forgotten_instead_of_destroyed()
-> Result<(), TestError> {
    let ValidatedDevice {
        mut queue,
        device,
        errors,
    } = open_device()?;
    let (semaphore, signal_fence) = signal_semaphore(&device, &mut queue)?;
    queue.wait_fence(&signal_fence)?;
    drop(signal_fence);
    queue.retire_device();
    let semaphore_weak = Arc::downgrade(&semaphore);
    let ran = Arc::new(AtomicBool::new(false));
    let ran_in_callback = Arc::clone(&ran);
    device.retire(RetirementWork::ConsumeSemaphore {
        semaphore,
        on_complete: Some(Box::new(move |_queue| {
            ran_in_callback.store(true, Ordering::Release);
        })),
        payload: Box::new(()),
    });
    assert!(!ran.load(Ordering::Acquire));
    assert!(semaphore_weak.upgrade().is_some());
    drop((device, errors));
    Ok(())
}
