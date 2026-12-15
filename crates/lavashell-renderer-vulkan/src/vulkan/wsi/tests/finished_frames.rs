// SPDX-License-Identifier: GPL-3.0-only
use crate::Error;
use crate::test_error::TestError;
use crate::test_presenting::{drawing_renderer, presenting_backend};
use crate::vulkan::wsi::{DrawnFrame, FrameSlot, PresentSchedule, SurfaceTarget};
use crate::vulkan::{HeadlessPresentation, PresentTarget, PresentingBackend, VulkanRenderer};
use ash::vk;
use lavashell_core::prelude::PixelSize;
use lavashell_draw::{
    CanvasBackend, CompletedFrame, DrawError, ExecutionPlan, FrameSlotReadiness, OutputColorSpace,
    PixelExtent, SurfaceBackend, SurfaceHistory, UntimedPasses,
};
use lavashell_ids::SurfaceKey;
use lavashell_platform::{FrameOutcome, SurfaceAlpha};
use lavashell_test_vulkan::{HeadlessWindow, HeadlessWindowWithAccess};
use lavashell_vulkan::{DeviceQueue, Fit, Presented, QueuedTarget, SwapchainImageAccess};
use std::sync::Arc;

const SURFACE: PixelSize = PixelSize {
    width: 8,
    height: 8,
};

fn present_target(size: PixelSize) -> PresentTarget {
    PresentTarget {
        size,
        time: None,
        tracked_frame: None,
    }
}

fn draw_empty_frame_at(
    gpu: &mut VulkanRenderer,
    target: &mut SurfaceTarget,
    backend: &mut PresentingBackend,
    size: PixelSize,
) -> Result<FrameOutcome, TestError> {
    let plan = ExecutionPlan::empty(PixelExtent::new(size.width, size.height)?);
    let drawn = gpu.draw_in(
        target,
        backend,
        present_target(size),
        |backend, target| backend.execute_plan(target, &plan),
        || {},
    )?;
    match drawn {
        DrawnFrame::Drawn { outcome, .. } => Ok(outcome),
        DrawnFrame::Skipped(skipped) => Ok(skipped.outcome()),
    }
}

fn draw_empty_frame(
    gpu: &mut VulkanRenderer,
    target: &mut SurfaceTarget,
    backend: &mut PresentingBackend,
) -> Result<FrameOutcome, TestError> {
    draw_empty_frame_at(gpu, target, backend, SURFACE)
}

fn frames_in_flight(target: &SurfaceTarget) -> usize {
    (target.chain.as_ref()).map_or(0, |chain| chain.frames.len())
}

#[test]
fn drawn_frames_pipeline_without_waiting_on_the_first_frame() -> Result<(), TestError> {
    let mut gpu = drawing_renderer(&HeadlessPresentation::with_surfaces())?;
    assert!(!gpu.has_finished_a_frame());
    let mut target = gpu.surface_target(Arc::new(HeadlessWindow), SurfaceAlpha::Opaque)?;
    let mut backend = presenting_backend(&gpu)?;
    let first = draw_empty_frame(&mut gpu, &mut target, backend.as_mut())?;
    assert_eq!(first, FrameOutcome::Shown);
    assert_eq!(frames_in_flight(&target), 1);
    assert!(!gpu.is_lost());
    Ok(())
}

#[test]
fn checking_for_a_frame_slot_drains_completed_frames_without_blocking() -> Result<(), TestError> {
    let mut gpu = drawing_renderer(&HeadlessPresentation::with_surfaces())?;
    let mut target = gpu.surface_target(Arc::new(HeadlessWindow), SurfaceAlpha::Opaque)?;
    let mut backend = presenting_backend(&gpu)?;
    assert_eq!(
        draw_empty_frame(&mut gpu, &mut target, backend.as_mut())?,
        FrameOutcome::Shown
    );
    let chain = target
        .chain
        .as_mut()
        .ok_or(TestError::Missing("active swapchain"))?;
    assert_eq!(chain.frames.len(), 1);
    if let Some(oldest) = chain.frames.front() {
        gpu.queue_mut()?.wait_for_submission(oldest)?;
    }
    assert_eq!(chain.frame_slot(gpu.queue_mut()?)?, FrameSlot::Ready);
    assert!(chain.frames.is_empty());
    assert!(!gpu.has_finished_a_frame());
    assert_eq!(
        draw_empty_frame(&mut gpu, &mut target, backend.as_mut())?,
        FrameOutcome::Shown
    );
    let chain = target
        .chain
        .as_mut()
        .ok_or(TestError::Missing("active swapchain"))?;
    if let Some(oldest) = chain.frames.front() {
        gpu.queue_mut()?.wait_for_submission(oldest)?;
    }
    assert_eq!(chain.frame_slot(gpu.queue_mut()?)?, FrameSlot::Ready);
    assert!(gpu.has_finished_a_frame());
    Ok(())
}

#[test]
fn a_frame_that_fails_before_submission_leaves_no_frame_in_flight() -> Result<(), TestError> {
    let mut gpu = drawing_renderer(&HeadlessPresentation::with_surfaces())?;
    let mut target = gpu.surface_target(Arc::new(HeadlessWindow), SurfaceAlpha::Opaque)?;
    let mut backend = presenting_backend(&gpu)?;
    let failed = gpu.draw_in(
        &mut target,
        backend.as_mut(),
        present_target(SURFACE),
        |_, _| Err::<(), _>(DrawError::TransformOverflow),
        || {},
    );
    assert!(matches!(
        failed,
        Err(Error::DrawFrame(DrawError::TransformOverflow))
    ));
    assert_eq!(frames_in_flight(&target), 0);
    assert!(!gpu.is_lost());
    let next = draw_empty_frame(&mut gpu, &mut target, backend.as_mut())?;
    assert_eq!(next, FrameOutcome::Shown);
    assert_eq!(frames_in_flight(&target), 1);
    Ok(())
}

#[test]
fn a_replaced_presented_swapchain_stays_alive_until_its_replacement_commits_a_present()
-> Result<(), TestError> {
    let mut gpu = drawing_renderer(&HeadlessPresentation::with_surfaces())?;
    let mut target = gpu.surface_target(Arc::new(HeadlessWindow), SurfaceAlpha::Opaque)?;
    let mut backend = presenting_backend(&gpu)?;
    assert_eq!(
        draw_empty_frame_at(&mut gpu, &mut target, backend.as_mut(), SURFACE)?,
        FrameOutcome::Shown
    );
    let presented_key = target.drawn_key().cloned();
    assert!(presented_key.is_some());
    assert!(target.retired.is_none());

    let resized = PixelSize {
        width: 16,
        height: 16,
    };
    let mut before_present_called = false;
    let failed = gpu.draw_in(
        &mut target,
        backend.as_mut(),
        present_target(resized),
        |_, _| Err::<(), _>(DrawError::TransformOverflow),
        || before_present_called = true,
    );
    assert!(matches!(
        failed,
        Err(Error::DrawFrame(DrawError::TransformOverflow))
    ));
    assert!(!before_present_called);
    assert_ne!(target.drawn_key().cloned(), presented_key);
    assert_eq!(
        target.retired.as_ref().map(|chain| chain.key.clone()),
        presented_key
    );

    let resized_again = PixelSize {
        width: 24,
        height: 24,
    };
    let failed_again = gpu.draw_in(
        &mut target,
        backend.as_mut(),
        present_target(resized_again),
        |_, _| Err::<(), _>(DrawError::TransformOverflow),
        || {},
    );
    assert!(matches!(
        failed_again,
        Err(Error::DrawFrame(DrawError::TransformOverflow))
    ));
    assert_eq!(
        target.retired.as_ref().map(|chain| chain.key.clone()),
        presented_key
    );

    assert_eq!(
        draw_empty_frame_at(&mut gpu, &mut target, backend.as_mut(), resized_again)?,
        FrameOutcome::Shown
    );
    assert!(target.retired.is_none());
    Ok(())
}

#[test]
fn a_swapchain_replaced_before_presenting_is_not_retained() -> Result<(), TestError> {
    let mut gpu = drawing_renderer(&HeadlessPresentation::with_surfaces())?;
    let mut target = gpu.surface_target(Arc::new(HeadlessWindow), SurfaceAlpha::Opaque)?;
    let mut backend = presenting_backend(&gpu)?;
    let failed = gpu.draw_in(
        &mut target,
        backend.as_mut(),
        present_target(SURFACE),
        |_, _| Err::<(), _>(DrawError::TransformOverflow),
        || {},
    );
    assert!(matches!(
        failed,
        Err(Error::DrawFrame(DrawError::TransformOverflow))
    ));
    assert!(target.retired.is_none());

    let resized = PixelSize {
        width: 16,
        height: 16,
    };
    let failed_again = gpu.draw_in(
        &mut target,
        backend.as_mut(),
        present_target(resized),
        |_, _| Err::<(), _>(DrawError::TransformOverflow),
        || {},
    );
    assert!(matches!(
        failed_again,
        Err(Error::DrawFrame(DrawError::TransformOverflow))
    ));
    assert!(target.retired.is_none());
    Ok(())
}

struct UnsupportedSurfaceBackend(Box<PresentingBackend>);

impl CanvasBackend<QueuedTarget<'_>> for UnsupportedSurfaceBackend {
    fn pass_timing(&self) -> Result<(), UntimedPasses> {
        self.0.pass_timing()
    }

    fn execute_plan(
        &mut self,
        target: &mut QueuedTarget<'_>,
        plan: &ExecutionPlan,
    ) -> Result<CompletedFrame, DrawError> {
        self.0.execute_plan(target, plan)
    }

    fn retire(&mut self, surface: &SurfaceKey) {
        self.0.retire(surface);
    }
}

impl SurfaceBackend<QueuedTarget<'_>, vk::SurfaceFormatKHR, DeviceQueue>
    for UnsupportedSurfaceBackend
{
    fn surface_encoding(&self, _: vk::SurfaceFormatKHR) -> Option<OutputColorSpace> {
        None
    }

    fn surface_history(&self, surface: &SurfaceKey) -> SurfaceHistory {
        self.0.surface_history(surface)
    }
}

fn replace_with_unpresented_chain(
    gpu: &mut VulkanRenderer,
    target: &mut SurfaceTarget,
    backend: &mut PresentingBackend,
    resized: PixelSize,
) -> Result<SurfaceKey, TestError> {
    assert_eq!(
        draw_empty_frame_at(gpu, target, backend, SURFACE)?,
        FrameOutcome::Shown
    );
    let presented_key = target
        .drawn_key()
        .cloned()
        .ok_or(TestError::Missing("presented swapchain key"))?;
    let replacement = target.current_chain(gpu.queue_mut()?, backend, resized)?;
    target.chain = Some(replacement);
    assert_eq!(
        target.retired.as_ref().map(|chain| chain.key.clone()),
        Some(presented_key.clone())
    );
    Ok(presented_key)
}

#[test]
fn a_swapchain_creation_failure_restores_the_active_swapchain_without_retiring_it()
-> Result<(), TestError> {
    let mut gpu = drawing_renderer(&HeadlessPresentation::with_surfaces())?;
    let mut target = gpu.surface_target(Arc::new(HeadlessWindow), SurfaceAlpha::Opaque)?;
    let mut backend = presenting_backend(&gpu)?;
    assert_eq!(
        draw_empty_frame_at(&mut gpu, &mut target, backend.as_mut(), SURFACE)?,
        FrameOutcome::Shown
    );
    let presented_key = target.drawn_key().cloned();
    assert!(presented_key.is_some());
    assert!(target.retired.is_none());

    let resized = PixelSize {
        width: 16,
        height: 16,
    };
    let mut unsupported = UnsupportedSurfaceBackend(backend);
    let failed = gpu.draw_in(
        &mut target,
        &mut unsupported,
        present_target(resized),
        |_, _| Ok(()),
        || {},
    );
    let mut backend = unsupported.0;
    assert!(matches!(failed, Err(Error::NoSurfaceFormat)));
    assert_eq!(target.drawn_key().cloned(), presented_key);
    assert!(target.retired.is_none());

    assert_eq!(
        draw_empty_frame_at(&mut gpu, &mut target, backend.as_mut(), resized)?,
        FrameOutcome::Shown
    );
    assert_ne!(target.drawn_key().cloned(), presented_key);
    assert!(target.retired.is_none());
    Ok(())
}

#[test]
fn an_out_of_date_present_keeps_the_retired_swapchain_alive() -> Result<(), TestError> {
    let mut gpu = drawing_renderer(&HeadlessPresentation::with_surfaces())?;
    let mut target = gpu.surface_target(Arc::new(HeadlessWindow), SurfaceAlpha::Opaque)?;
    let mut backend = presenting_backend(&gpu)?;
    let resized = PixelSize {
        width: 16,
        height: 16,
    };
    let presented_key =
        replace_with_unpresented_chain(&mut gpu, &mut target, backend.as_mut(), resized)?;

    let mut chain = target
        .chain
        .take()
        .ok_or(TestError::Missing("replacement swapchain"))?;
    let completion = Arc::new(gpu.queue_mut()?.signal()?);
    let outcome = target.complete_present(
        &mut chain,
        gpu.queue_mut()?,
        Ok((Presented::OutOfDate, completion)),
        Fit::Optimal,
        None,
    )?;
    target.chain = Some(chain);

    assert_eq!(outcome, FrameOutcome::Stale);
    assert!(target.stale);
    assert!(!target.chain.as_ref().is_some_and(|chain| chain.presented));
    assert_eq!(
        target.retired.as_ref().map(|chain| chain.key.clone()),
        Some(presented_key)
    );

    assert_eq!(
        draw_empty_frame_at(&mut gpu, &mut target, backend.as_mut(), resized)?,
        FrameOutcome::Shown
    );
    assert!(target.retired.is_none());
    Ok(())
}

#[test]
fn a_present_error_keeps_the_retired_swapchain_alive() -> Result<(), TestError> {
    let mut gpu = drawing_renderer(&HeadlessPresentation::with_surfaces())?;
    let mut target = gpu.surface_target(Arc::new(HeadlessWindow), SurfaceAlpha::Opaque)?;
    let mut backend = presenting_backend(&gpu)?;
    let resized = PixelSize {
        width: 16,
        height: 16,
    };
    let presented_key =
        replace_with_unpresented_chain(&mut gpu, &mut target, backend.as_mut(), resized)?;

    let mut chain = target
        .chain
        .take()
        .ok_or(TestError::Missing("replacement swapchain"))?;
    let failed = target.complete_present(
        &mut chain,
        gpu.queue_mut()?,
        Err(lavashell_vulkan::Error::Present(
            vk::Result::ERROR_SURFACE_LOST_KHR,
        )),
        Fit::Optimal,
        None,
    );
    target.chain = Some(chain);

    assert!(matches!(
        failed,
        Err(Error::Present(lavashell_vulkan::Error::Present(
            vk::Result::ERROR_SURFACE_LOST_KHR
        )))
    ));
    assert!(!target.chain.as_ref().is_some_and(|chain| chain.presented));
    assert_eq!(
        target.retired.as_ref().map(|chain| chain.key.clone()),
        Some(presented_key)
    );

    assert_eq!(
        draw_empty_frame_at(&mut gpu, &mut target, backend.as_mut(), resized)?,
        FrameOutcome::Shown
    );
    assert!(target.retired.is_none());
    Ok(())
}

#[test]
fn repeated_scene_draw_errors_do_not_leak_acquired_swapchain_images() -> Result<(), TestError> {
    let mut gpu = drawing_renderer(&HeadlessPresentation::with_surfaces())?;
    let mut target = gpu.surface_target(Arc::new(HeadlessWindow), SurfaceAlpha::Opaque)?;
    let mut backend = presenting_backend(&gpu)?;
    assert_eq!(
        draw_empty_frame(&mut gpu, &mut target, backend.as_mut())?,
        FrameOutcome::Shown
    );
    let presented_key = target.drawn_key().cloned();
    for attempt in 0..8usize {
        let failed = gpu.draw_in(
            &mut target,
            backend.as_mut(),
            present_target(SURFACE),
            |_backend, _target| Err::<(), DrawError>(DrawError::TransformOverflow),
            || {},
        );
        assert!(
            matches!(failed, Err(Error::DrawFrame(DrawError::TransformOverflow))),
            "attempt {attempt}"
        );
        assert!(target.stale);
        if attempt > 0 {
            assert!(target.chain.is_none());
            assert_eq!(
                target.retired.as_ref().map(|chain| chain.key.clone()),
                presented_key
            );
        }
    }
    assert_eq!(
        draw_empty_frame(&mut gpu, &mut target, backend.as_mut())?,
        FrameOutcome::Shown
    );
    assert!(target.retired.is_none());
    Ok(())
}

struct BusyOnLostDeviceBackend(Box<PresentingBackend>);

impl CanvasBackend<QueuedTarget<'_>> for BusyOnLostDeviceBackend {
    fn pass_timing(&self) -> Result<(), UntimedPasses> {
        self.0.pass_timing()
    }

    fn execute_plan(
        &mut self,
        target: &mut QueuedTarget<'_>,
        plan: &ExecutionPlan,
    ) -> Result<CompletedFrame, DrawError> {
        self.0.execute_plan(target, plan)
    }

    fn retire(&mut self, surface: &SurfaceKey) {
        self.0.retire(surface);
    }
}

impl SurfaceBackend<QueuedTarget<'_>, vk::SurfaceFormatKHR, DeviceQueue>
    for BusyOnLostDeviceBackend
{
    fn surface_encoding(&self, format: vk::SurfaceFormatKHR) -> Option<OutputColorSpace> {
        self.0.surface_encoding(format)
    }

    fn surface_history(&self, surface: &SurfaceKey) -> SurfaceHistory {
        self.0.surface_history(surface)
    }

    fn frame_slot_readiness(
        &self,
        surface: SurfaceKey,
        _: usize,
        queue: &mut DeviceQueue,
    ) -> Result<FrameSlotReadiness, DrawError> {
        drop(surface);
        queue.observe_error(&lavashell_vulkan::Error::DeviceLost);
        Ok(FrameSlotReadiness::Busy)
    }
}

#[test]
fn draw_in_fails_with_device_lost_instead_of_drawing_once_queue_is_lost() -> Result<(), TestError> {
    let mut gpu = drawing_renderer(&HeadlessPresentation::with_surfaces())?;
    let mut target = gpu.surface_target(Arc::new(HeadlessWindow), SurfaceAlpha::Opaque)?;
    let mut backend = presenting_backend(&gpu)?;
    assert_eq!(
        draw_empty_frame(&mut gpu, &mut target, backend.as_mut())?,
        FrameOutcome::Shown
    );
    gpu.queue_mut()?
        .observe_error(&lavashell_vulkan::Error::DeviceLost);
    let plan = ExecutionPlan::empty(PixelExtent::new(SURFACE.width, SURFACE.height)?);
    let result = gpu.draw_in(
        &mut target,
        backend.as_mut(),
        present_target(SURFACE),
        |backend, target| backend.execute_plan(target, &plan),
        || {},
    );
    assert!(matches!(
        result,
        Err(Error::DeviceLost(error)) if error.is_device_lost()
    ));
    Ok(())
}

fn opened_drawn_target()
-> Result<(VulkanRenderer, SurfaceTarget, Box<PresentingBackend>), TestError> {
    let mut gpu = drawing_renderer(&HeadlessPresentation::with_surfaces())?;
    let mut target = gpu.surface_target(Arc::new(HeadlessWindow), SurfaceAlpha::Opaque)?;
    let mut backend = presenting_backend(&gpu)?;
    assert_eq!(
        draw_empty_frame(&mut gpu, &mut target, backend.as_mut())?,
        FrameOutcome::Shown
    );
    Ok((gpu, target, backend))
}

#[test]
fn a_lost_device_never_returns_skipped_across_busy_and_skip_paths() -> Result<(), TestError> {
    let schedule = PresentSchedule {
        presentation_time: None,
        tracked_frame: None,
    };

    {
        let (mut gpu, mut target, backend) = opened_drawn_target()?;
        let chain = target
            .chain
            .as_mut()
            .ok_or(TestError::Missing("active swapchain"))?;
        gpu.queue_mut()?.wait_until_idle()?;
        assert_eq!(chain.frame_slot(gpu.queue_mut()?)?, FrameSlot::Ready);
        assert!(chain.frames.is_empty());
        let mut busy = BusyOnLostDeviceBackend(backend);
        let result = target.draw(
            gpu.queue_mut()?,
            &mut busy,
            SURFACE,
            schedule,
            |_, _| Ok(()),
            || {},
        );
        assert!(matches!(
            result,
            Err(Error::DeviceLost(error)) if error.is_device_lost()
        ));
    }

    {
        let (mut gpu, mut target, mut backend) = opened_drawn_target()?;
        let chain = target
            .chain
            .as_mut()
            .ok_or(TestError::Missing("active swapchain"))?;
        gpu.queue_mut()?.wait_until_idle()?;
        assert_eq!(chain.frame_slot(gpu.queue_mut()?)?, FrameSlot::Ready);
        assert!(chain.frames.is_empty());
        gpu.queue_mut()?
            .observe_error(&lavashell_vulkan::Error::DeviceLost);
        let result = gpu.draw_in(
            &mut target,
            backend.as_mut(),
            present_target(SURFACE),
            |_, _| Ok(()),
            || {},
        );
        assert!(matches!(
            result,
            Err(Error::DeviceLost(error)) if error.is_device_lost()
        ));
    }

    {
        let (mut gpu, mut target, mut backend) = opened_drawn_target()?;
        let result = gpu.draw_in(
            &mut target,
            backend.as_mut(),
            present_target(SURFACE),
            |_, queued| {
                queued
                    .queue_mut()
                    .observe_error(&lavashell_vulkan::Error::DeviceLost);
                Err::<(), DrawError>(DrawError::TargetBusy)
            },
            || {},
        );
        assert!(matches!(
            result,
            Err(Error::DeviceLost(error)) if error.is_device_lost()
        ));
    }

    Ok(())
}

#[test]
fn a_write_only_window_creates_a_non_srgb_swapchain_without_sampled_usage() -> Result<(), TestError>
{
    let mut gpu = drawing_renderer(&HeadlessPresentation::with_surfaces())?;
    let mut backend = presenting_backend(&gpu)?;

    let mut write_only = gpu.surface_target(
        Arc::new(HeadlessWindowWithAccess(SwapchainImageAccess::WriteOnly)),
        SurfaceAlpha::Opaque,
    )?;
    assert_eq!(
        draw_empty_frame(&mut gpu, &mut write_only, backend.as_mut())?,
        FrameOutcome::Shown
    );
    let write_only_request = *write_only
        .chain
        .as_ref()
        .ok_or(TestError::Missing("write-only swapchain"))?
        .swapchain
        .request();
    assert!(!crate::color::is_hardware_srgb(
        write_only_request.format.format
    ));
    assert!(
        !write_only_request
            .usage
            .contains(vk::ImageUsageFlags::SAMPLED)
    );

    let mut sampled_srgb = gpu.surface_target(Arc::new(HeadlessWindow), SurfaceAlpha::Opaque)?;
    assert_eq!(
        draw_empty_frame(&mut gpu, &mut sampled_srgb, backend.as_mut())?,
        FrameOutcome::Shown
    );
    let sampled_srgb_request = *sampled_srgb
        .chain
        .as_ref()
        .ok_or(TestError::Missing("sampled sRGB swapchain"))?
        .swapchain
        .request();
    let capabilities = sampled_srgb.surface.capabilities(&sampled_srgb.device)?;
    let formats = sampled_srgb.surface.formats(&sampled_srgb.device)?;
    if formats
        .iter()
        .any(|offered| crate::color::is_hardware_srgb(offered.format))
    {
        assert!(crate::color::is_hardware_srgb(
            sampled_srgb_request.format.format
        ));
        if capabilities
            .supported_usage_flags
            .contains(vk::ImageUsageFlags::SAMPLED)
        {
            assert!(
                sampled_srgb_request
                    .usage
                    .contains(vk::ImageUsageFlags::SAMPLED)
            );
        }
    }
    Ok(())
}
