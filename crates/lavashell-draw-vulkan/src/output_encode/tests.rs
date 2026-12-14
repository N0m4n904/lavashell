// SPDX-License-Identifier: GPL-3.0-only
use super::*;
use crate::test_device::{
    DeviceTestFailure, create_hosted_target, create_render_target, open_test_device_and_queue,
    with_presenting_target,
};

fn encode_load(
    device: &Arc<Device>,
    target: &RenderTarget,
) -> Result<AttachmentLoad, DeviceTestFailure> {
    let output = OutputImage::of(target, device)?;
    let pass = EncodePasses::default().pass(device, &output)?;
    Ok(pass.attachment().load)
}

fn extent() -> vk::Extent2D {
    vk::Extent2D {
        width: 4,
        height: 4,
    }
}

#[test]
fn an_encode_loads_the_pixels_of_a_target_that_keeps_them() -> Result<(), DeviceTestFailure> {
    let (device, mut queue) = open_test_device_and_queue()?;
    let kept = create_render_target(&device, &mut queue, extent())?;
    assert_eq!(encode_load(&device, &kept)?, AttachmentLoad::Load);
    Ok(())
}

#[test]
fn an_encode_leaves_the_pixels_of_a_hosted_target_unloaded() -> Result<(), DeviceTestFailure> {
    let (device, mut queue) = open_test_device_and_queue()?;
    let hosted = create_hosted_target(&device, &mut queue, extent())?;
    assert_eq!(encode_load(&device, &hosted)?, AttachmentLoad::DontCare);
    Ok(())
}

#[test]
fn an_encode_leaves_the_pixels_of_an_acquired_swapchain_image_unloaded()
-> Result<(), DeviceTestFailure> {
    let load = with_presenting_target(|device, acquired| {
        assert!(!acquired.keeps_its_pixels());
        encode_load(device, acquired)
    })?;
    assert_eq!(load, AttachmentLoad::DontCare);
    Ok(())
}

#[test]
fn targets_of_one_format_that_keep_and_replace_their_pixels_share_one_encode_pipeline()
-> Result<(), DeviceTestFailure> {
    let (device, mut queue) = open_test_device_and_queue()?;
    let kept = OutputImage::of(
        &create_render_target(&device, &mut queue, extent())?,
        &device,
    )?;
    let hosted = OutputImage::of(
        &create_hosted_target(&device, &mut queue, extent())?,
        &device,
    )?;
    assert_eq!(kept.encoding(), hosted.encoding());
    let mut passes = EncodePasses::default();
    let (kept_pass, hosted_pass) = (passes.pass(&device, &kept)?, passes.pass(&device, &hosted)?);
    assert!(!Arc::ptr_eq(&kept_pass, &hosted_pass));
    assert!(Arc::ptr_eq(&passes.pass(&device, &hosted)?, &hosted_pass));
    Ok(())
}
