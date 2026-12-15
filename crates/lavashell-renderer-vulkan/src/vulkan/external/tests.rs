// SPDX-License-Identifier: GPL-3.0-only
use super::super::tests::{TestLease, cleared_red, description};
use super::*;
use crate::test_error::TestError;
use ash::vk;
use lavashell_vulkan::{DeviceQueue, Image};

fn imported(gpu: &VulkanRenderer) -> usize {
    gpu.imported.allocations.len()
}

fn settle(gpu: &mut VulkanRenderer) -> Result<(), TestError> {
    gpu.poll_scene_imports()?;
    gpu.queue_mut()?.wait_until_idle()?;
    gpu.poll_scene_imports()?;
    Ok(())
}

fn released(
    queue: &mut DeviceQueue,
    source: ExportableImage,
    lease: &Arc<TestLease>,
) -> Result<ExternalImage, TestError> {
    let recording = cleared_red(&source)?;
    Ok(ExternalImage::release(
        queue,
        recording,
        source,
        lease.clone(),
    )?)
}

#[test]
fn an_image_is_imported_once_while_its_producer_keeps_it() -> Result<(), TestError> {
    let mut producer = VulkanRenderer::headless()?;
    let mut consumer = VulkanRenderer::headless()?;
    let format = vk::Format::R8G8B8A8_SRGB;
    let mut source = Image::exportable(producer.device(), &description(format))?;
    for generation in 1..=2 {
        let lease = Arc::new(TestLease::default());
        let external = released(producer.queue_mut()?, source, &lease)?;
        let pending = consumer.import_scene(external, generation, Duration::ZERO)?;
        drop(pending);
        settle(&mut consumer)?;
        assert_eq!(Arc::strong_count(&lease), 1);
        assert_eq!(imported(&consumer), 1);
        source = lease.returned(&mut producer)?;
    }
    Ok(())
}

#[test]
fn an_image_is_dropped_once_its_producer_dropped_it_and_no_scene_reads_it() -> Result<(), TestError>
{
    let mut producer = VulkanRenderer::headless()?;
    let mut consumer = VulkanRenderer::headless()?;
    let format = vk::Format::R8G8B8A8_SRGB;
    let source = Image::exportable(producer.device(), &description(format))?;
    let lease = Arc::new(TestLease::default());
    let external = released(producer.queue_mut()?, source, &lease)?;
    let pending = consumer.import_scene(external, 1, Duration::ZERO)?;
    drop(pending);
    settle(&mut consumer)?;
    assert_eq!(imported(&consumer), 1);
    drop(lease.handed_back());
    settle(&mut consumer)?;
    assert_eq!(imported(&consumer), 0);
    Ok(())
}

#[test]
fn a_polled_release_is_complete_once_its_queue_is_idle_and_imports() -> Result<(), TestError> {
    let mut producer = VulkanRenderer::headless()?;
    let mut consumer = VulkanRenderer::headless()?;
    let format = vk::Format::R8G8B8A8_SRGB;
    let source = Image::exportable(producer.device(), &description(format))?;
    let pending = PendingRelease::submit(
        producer.queue_mut()?,
        cleared_red(&source)?,
        source,
        Arc::new(TestLease::default()),
    )?;
    producer.queue_mut()?.wait_until_idle()?;
    let ReleaseProgress::Complete(completed) = pending.poll(producer.queue_mut()?)? else {
        return Err(TestError::Missing("completed release"));
    };
    let _imported_scene_is_checked_through_the_count =
        consumer.import_scene(completed.image, 1, Duration::ZERO)?;
    assert_eq!(imported(&consumer), 1);
    Ok(())
}

#[test]
fn an_image_returns_to_its_producer_only_after_no_scene_reads_it() -> Result<(), TestError> {
    let mut producer = VulkanRenderer::headless()?;
    let mut consumer = VulkanRenderer::headless()?;
    let format = vk::Format::R8G8B8A8_SRGB;
    let source = Image::exportable(producer.device(), &description(format))?;
    let lease = Arc::new(TestLease::default());
    let external = released(producer.queue_mut()?, source, &lease)?;
    let pending = consumer.import_scene(external, 1, Duration::ZERO)?;
    settle(&mut consumer)?;
    assert!(lease.handed_back().is_none());
    drop(pending);
    settle(&mut consumer)?;
    let source = lease.returned(&mut producer)?;
    let external = released(producer.queue_mut()?, source, &lease)?;
    assert!(consumer.import_scene(external, 2, Duration::ZERO).is_ok());
    Ok(())
}

#[test]
fn an_unread_image_returns_to_its_producer() -> Result<(), TestError> {
    let mut producer = VulkanRenderer::headless()?;
    let format = vk::Format::R8G8B8A8_SRGB;
    let source = Image::exportable(producer.device(), &description(format))?;
    let lease = Arc::new(TestLease::default());
    drop(released(producer.queue_mut()?, source, &lease)?);
    let source = lease.returned(&mut producer)?;
    assert!(released(producer.queue_mut()?, source, &lease).is_ok());
    Ok(())
}

#[test]
fn an_imported_image_goes_back_to_its_producer_once() -> Result<(), TestError> {
    let mut producer = VulkanRenderer::headless()?;
    let mut consumer = VulkanRenderer::headless()?;
    let format = vk::Format::R8G8B8A8_SRGB;
    let source = Image::exportable(producer.device(), &description(format))?;
    let lease = Arc::new(TestLease::default());
    let external = released(producer.queue_mut()?, source, &lease)?;
    let pending = consumer.import_scene(external, 1, Duration::ZERO)?;
    drop(pending);
    settle(&mut consumer)?;
    settle(&mut consumer)?;
    assert_eq!(lease.handed_back_count(), 1);
    Ok(())
}
