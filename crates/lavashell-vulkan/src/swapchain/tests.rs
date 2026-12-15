// SPDX-License-Identifier: GPL-3.0-only
use super::{
    Acquisition, FinishedDrawing, Fit, FrameInFlight, FrameSemaphores, ImageUsageSupport,
    PresentOutcome, Presented, Swapchain, SwapchainRequest, classify_present,
};
use crate::sync::Fence;
use crate::tests::{
    TestError, ValidatedDevice, device_with, sole_graphics_device, validated_instance,
};
use crate::{
    Commands, Device, DeviceFeature, DeviceRequest, Error, ExtensionSet, Features, Instance,
    Status, Surface, Window,
};
use ash::vk;
use lavashell_enum_values::FlagSet;
use lavashell_test_ash::create_headless_surface;
use std::sync::Arc;

struct HeadlessWindow;

// SAFETY: A `Surface` destroys the handle that `create_surface` returns and cannot check it, so the trait is unsafe.
// `create_surface` creates a new headless surface of `instance`, and only the `Surface` that receives it destroys it.
// A headless surface has no native window that could be destroyed before it.
unsafe impl Window for HeadlessWindow {
    fn create_surface(&self, instance: &Instance) -> Result<vk::SurfaceKHR, Error> {
        instance.require(&[ash::ext::headless_surface::NAME])?;
        // SAFETY: The instance is alive and has the extension enabled, as `require` checked, and the `Surface` that
        // receives the handle destroys it before the instance.
        unsafe { create_headless_surface(instance.entry(), instance.ash()) }
            .map_err(Error::CreateSurface)
    }
}

fn open_headless_swapchain() -> Result<(ValidatedDevice, Swapchain), TestError> {
    let extensions = Surface::instance_extensions(ash::ext::headless_surface::NAME);
    let (instance, errors) = validated_instance(vk::API_VERSION_1_2, &extensions)?;
    let surface = Surface::new(&instance, Arc::new(HeadlessWindow))?;
    let (physical, queue_family) = sole_graphics_device(&instance)?;
    let (device, mut queue) = Device::create(
        physical,
        &DeviceRequest {
            queue_family,
            extensions: &Swapchain::device_extensions(),
            features: Features::new([DeviceFeature::SwapchainMaintenance]),
        },
    )?;
    let capabilities = surface.capabilities(&device)?;
    let format = (surface.formats(&device)?.first().copied()).ok_or(TestError::NoSurfaceFormat)?;
    let request = SwapchainRequest {
        min_image_count: capabilities.min_image_count,
        format,
        extent: capabilities.min_image_extent,
        usage: vk::ImageUsageFlags::COLOR_ATTACHMENT,
        transform: capabilities.current_transform,
        composite_alpha: vk::CompositeAlphaFlagsKHR::OPAQUE,
        present_mode: vk::PresentModeKHR::FIFO,
    };
    let swapchain = Swapchain::new(&mut queue, &surface, request, None)?;
    Ok((
        ValidatedDevice {
            device,
            queue,
            errors,
        },
        swapchain,
    ))
}

#[test]
fn queued_present_results_retain_their_present_fence() {
    assert!(matches!(
        classify_present(Ok(false)),
        PresentOutcome::Queued(Presented::Shown(Fit::Optimal))
    ));
    assert!(matches!(
        classify_present(Ok(true)),
        PresentOutcome::Queued(Presented::Shown(Fit::Suboptimal))
    ));
}

#[test]
fn rejected_present_results_are_classified_as_rejected() {
    assert!(matches!(
        classify_present(Err(vk::Result::ERROR_OUT_OF_DATE_KHR)),
        PresentOutcome::Rejected(Ok(Presented::OutOfDate))
    ));
    for error in [
        vk::Result::ERROR_SURFACE_LOST_KHR,
        vk::Result::ERROR_FULL_SCREEN_EXCLUSIVE_MODE_LOST_EXT,
    ] {
        assert!(matches!(
            classify_present(Err(error)),
            PresentOutcome::Rejected(Err(Error::Present(reported))) if reported == error
        ));
    }
}

#[test]
fn non_queued_present_errors_release_their_present_fence() {
    for error in [
        vk::Result::ERROR_OUT_OF_HOST_MEMORY,
        vk::Result::ERROR_OUT_OF_DEVICE_MEMORY,
        vk::Result::ERROR_DEVICE_LOST,
    ] {
        assert!(
            matches!(
                classify_present(Err(error)),
                PresentOutcome::NotQueued(Error::Present(reported)) if reported == error
            ),
            "{error:?} should not retain a present fence",
        );
    }
}

#[test]
fn completed_drawing_is_released_while_its_present_fence_is_still_pending() -> Result<(), TestError>
{
    let mut validated = device_with(&[], Features::default())?;
    let device = &validated.device;
    let queue = &mut validated.queue;
    let drawing = Commands::new(device)?.record()?.finish()?.submit(queue)?;
    let completion = Arc::new(queue.signal()?);
    queue.wait_for_submission(&completion)?;
    let mut frame = FrameInFlight {
        completion: Some(completion),
        presented: Fence::new(device)?,
        semaphores: FrameSemaphores::new(device)?,
        drawing: Some(drawing),
    };

    assert_eq!(frame.release_completed_drawing(queue)?, Status::Complete);
    assert!(frame.completion.is_none());
    assert!(frame.drawing.is_none());
    assert_eq!(frame.status(queue)?, Status::Pending);
    Ok(())
}

#[test]
fn a_rejected_presentation_retires_its_frame_without_waiting_for_the_present_fence()
-> Result<(), TestError> {
    let (validated, mut swapchain) = open_headless_swapchain()?;
    let ValidatedDevice {
        mut queue,
        device,
        errors,
    } = validated;
    let Acquisition::Image(image) = swapchain.acquire(&mut queue)? else {
        return Err(TestError::NoSwapchainImage);
    };
    let mut recording = Commands::new(&device)?.record()?;
    recording.discard(image.image(), vk::ImageLayout::PRESENT_SRC_KHR)?;
    let FinishedDrawing { image, drawing } = recording
        .finish()?
        .submit_for_presentation(&mut queue, image)?;
    let ready_weak = Arc::downgrade(&image.semaphores.ready);
    let finished_weak = Arc::downgrade(&image.semaphores.finished);
    let unsignaled_present_fence = Fence::new(&device)?;
    let completion = Arc::new(queue.signal()?);

    let (presented, returned_completion) = swapchain.finish_present(
        &mut queue,
        classify_present(Err(vk::Result::ERROR_OUT_OF_DATE_KHR)),
        unsignaled_present_fence,
        completion,
        image,
        drawing,
    )?;
    assert_eq!(presented, Presented::OutOfDate);
    assert!(swapchain.frames.is_empty());
    let after_retirement = queue.signal()?;
    queue.wait_for_submission(&after_retirement)?;
    drop((after_retirement, returned_completion));
    swapchain.release_acquired(&mut queue)?;
    queue.poll_retired();
    assert!(ready_weak.upgrade().is_none());
    assert!(finished_weak.upgrade().is_none());
    drop(swapchain);
    queue.retire_device();
    drop((device, errors));
    Ok(())
}

#[test]
fn a_non_queued_presentation_consumes_its_semaphore_and_releases_the_acquired_image()
-> Result<(), TestError> {
    let (validated, mut swapchain) = open_headless_swapchain()?;
    let ValidatedDevice {
        mut queue,
        device,
        errors,
    } = validated;
    let image_count = swapchain.images().len();
    let Acquisition::Image(image) = swapchain.acquire(&mut queue)? else {
        return Err(TestError::NoSwapchainImage);
    };
    let mut recording = Commands::new(&device)?.record()?;
    recording.discard(image.image(), vk::ImageLayout::PRESENT_SRC_KHR)?;
    let FinishedDrawing { image, drawing } = recording
        .finish()?
        .submit_for_presentation(&mut queue, image)?;
    let ready_weak = Arc::downgrade(&image.semaphores.ready);
    let finished_weak = Arc::downgrade(&image.semaphores.finished);
    let fence = Fence::new(&device)?;
    let completion = Arc::new(queue.signal()?);

    let outcome = swapchain.finish_present(
        &mut queue,
        classify_present(Err(vk::Result::ERROR_OUT_OF_HOST_MEMORY)),
        fence,
        completion,
        image,
        drawing,
    );
    assert!(matches!(
        outcome,
        Err(Error::Present(vk::Result::ERROR_OUT_OF_HOST_MEMORY))
    ));
    queue.wait_until_idle()?;
    swapchain.release_acquired(&mut queue)?;
    assert!(ready_weak.upgrade().is_none());
    assert!(finished_weak.upgrade().is_none());

    let mut held = Vec::with_capacity(image_count);
    while held.len() < image_count {
        let Acquisition::Image(next) = swapchain.acquire(&mut queue)? else {
            return Err(TestError::NoSwapchainImage);
        };
        held.push(next);
    }
    drop(held);
    queue.wait_until_idle()?;
    drop(swapchain);
    queue.retire_device();
    drop((device, errors));
    Ok(())
}

#[test]
fn recreating_a_swapchain_marks_the_old_swapchain_retired() -> Result<(), TestError> {
    let (mut validated, old) = open_headless_swapchain()?;
    let old_id = old.owner.id.clone();
    assert!(!validated.queue.is_swapchain_retired(&old_id));
    let surface = Arc::clone(&old.owner.surface);
    let request = *old.request();
    let replacement = Swapchain::new(&mut validated.queue, &surface, request, Some(&old))?;
    assert!(validated.queue.is_swapchain_retired(&old_id));
    assert!(!validated.queue.is_swapchain_retired(&replacement.owner.id));
    drop(old);
    assert!(!validated.queue.is_swapchain_retired(&old_id));
    drop(replacement);
    Ok(())
}

#[test]
fn image_usage_support_reports_supported_and_unsupported_combinations() -> Result<(), TestError> {
    let validated = device_with(&[], Features::default())?;
    let usage = vk::ImageUsageFlags::COLOR_ATTACHMENT | vk::ImageUsageFlags::TRANSFER_DST;
    let supported = Swapchain::image_usage_support(
        &validated.device,
        vk::Format::R8G8B8A8_UNORM,
        vk::Extent2D {
            width: 1,
            height: 1,
        },
        usage,
    )?;
    assert_eq!(supported, ImageUsageSupport::Supported);

    let unsupported_format_usage = Swapchain::image_usage_support(
        &validated.device,
        vk::Format::D32_SFLOAT,
        vk::Extent2D {
            width: 1,
            height: 1,
        },
        vk::ImageUsageFlags::COLOR_ATTACHMENT,
    )?;
    assert_eq!(unsupported_format_usage, ImageUsageSupport::Unsupported);

    let oversized = Swapchain::image_usage_support(
        &validated.device,
        vk::Format::R8G8B8A8_UNORM,
        vk::Extent2D {
            width: u32::MAX,
            height: u32::MAX,
        },
        usage,
    )?;
    assert_eq!(oversized, ImageUsageSupport::Unsupported);
    Ok(())
}
