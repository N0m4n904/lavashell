// SPDX-License-Identifier: GPL-3.0-only
use super::{ForeignImport, ForeignImporter};
use crate::test_error::TestError;
use crate::test_foreign::ForeignPresentation;
use crate::vulkan::{HeadlessPresentation, VulkanRenderer};
use lavashell_store::Store;
use lavashell_test_vulkan::ProducedForeignMemory;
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
