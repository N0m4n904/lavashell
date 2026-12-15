// SPDX-License-Identifier: GPL-3.0-only
use super::{ForeignImport, ForeignImporter};
use crate::Error;
use crate::test_error::TestError;
use crate::test_foreign::ForeignPresentation;
use crate::vulkan::{HeadlessPresentation, VulkanRenderer};
use ash::vk;
use lavashell_renderer::Sampling;
use lavashell_store::Store;
use lavashell_test_vulkan::{ExternalEncoding, ForeignProducer, ProducedForeignMemory};
use lavashell_vulkan::DeviceQueue;

fn hand_back_nothing(
    importer: &mut ForeignImporter,
    queue: &mut DeviceQueue,
) -> Result<(), TestError> {
    let _release_fence_of_no_images =
        importer.release(queue, std::iter::empty::<&ForeignImport>())?;
    Ok(())
}

#[test]
fn a_hand_back_records_in_the_commands_that_a_completed_hand_back_gave_back()
-> Result<(), TestError> {
    let presentation = ForeignPresentation(HeadlessPresentation::without_surfaces());
    let mut gpu = VulkanRenderer::new(&presentation, &Store::default())?;
    let mut importer = gpu.foreign_importer::<ProducedForeignMemory>()?;
    hand_back_nothing(&mut importer, gpu.queue_mut()?)?;
    gpu.queue_mut()?.wait_until_idle()?;
    importer.poll(gpu.queue_mut()?)?;
    assert_eq!(importer.idle_commands.len(), 1);
    hand_back_nothing(&mut importer, gpu.queue_mut()?)?;
    assert!(importer.idle_commands.is_empty());
    assert_eq!(importer.in_flight.len(), 1);
    Ok(())
}

#[test]
fn importing_an_rgba_foreign_memory_requests_only_sampled_usage() -> Result<(), TestError> {
    let presentation = ForeignPresentation(HeadlessPresentation::without_surfaces());
    let gpu = VulkanRenderer::new(&presentation, &Store::default())?;
    let importer = gpu.foreign_importer::<ProducedForeignMemory>()?;
    let extent = vk::Extent2D {
        width: 2,
        height: 2,
    };
    let usage = vk::ImageUsageFlags::SAMPLED | vk::ImageUsageFlags::TRANSFER_DST;
    let pixels = [255_u8, 0, 0, 255].repeat(4);
    let mut producer = ForeignProducer::on_device_of(gpu.device())?;
    let memory = producer.produce(ExternalEncoding::Rgba8, extent, usage, &[&pixels])?;
    let sampled = match importer.sampling(memory) {
        Sampling::Sampled(sampled) => sampled,
        Sampling::Rejected(rejection) => return Err(TestError::Rejected(rejection)),
    };
    let outcome = importer.import(&sampled);
    assert!(matches!(
        outcome,
        Err(Error::ImportForeign(
            lavashell_vulkan::Error::ForeignImportRefused(vk::ImageUsageFlags::SAMPLED)
        ))
    ));
    Ok(())
}
