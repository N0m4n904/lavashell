// SPDX-License-Identifier: GPL-3.0-only
#![forbid(unsafe_code)]
use ash::vk;
use lavashell_ids::SurfaceKey;
use lavashell_test_vulkan::{TestDeviceError, open_test_device};
use lavashell_test_vulkan_readback::{
    ImageContents, ReadableImageRequest, ReadbackError, Reader, TargetRest,
};
use lavashell_vulkan::{
    ColorFormat, Commands, Device, DeviceQueue, Features, ImageState, QueueFamily, RenderTarget,
};
use std::sync::Arc;

#[derive(Debug, thiserror::Error)]
enum ReadbackTestFailure {
    #[error(transparent)]
    TestDevice(#[from] TestDeviceError),
    #[error(transparent)]
    Vulkan(#[from] lavashell_vulkan::Error),
    #[error(transparent)]
    Readback(#[from] ReadbackError),
    #[error("the validation layers reported {0:?}")]
    Reported(Vec<String>),
    #[error("the frame did not move the render target out of the readable target")]
    NotMovedOut,
}

const EXTENT: vk::Extent2D = vk::Extent2D {
    width: 3,
    height: 2,
};

const PIXELS: usize = 6;

const READABLE_USAGE: vk::ImageUsageFlags = vk::ImageUsageFlags::from_raw(
    vk::ImageUsageFlags::COLOR_ATTACHMENT.as_raw()
        | vk::ImageUsageFlags::TRANSFER_SRC.as_raw()
        | vk::ImageUsageFlags::TRANSFER_DST.as_raw(),
);

const KEPT: TargetRest = TargetRest::Kept(vk::ImageLayout::COLOR_ATTACHMENT_OPTIMAL);

const HOST_EXIT: ImageState =
    ImageState::new(vk::ImageLayout::TRANSFER_SRC_OPTIMAL, QueueFamily::Device);

const SRGB: vk::ColorSpaceKHR = vk::ColorSpaceKHR::SRGB_NONLINEAR;

fn on_test_device(
    test: impl FnOnce(&Arc<Device>, &mut DeviceQueue, &mut Reader) -> Result<(), ReadbackTestFailure>,
) -> Result<(), ReadbackTestFailure> {
    let (device, mut queue, messenger) = open_test_device(Features::default())?;
    let mut reader = Reader::new(&device)?;
    test(&device, &mut queue, &mut reader)?;
    let errors = messenger.errors();
    if errors.is_empty() {
        Ok(())
    } else {
        Err(ReadbackTestFailure::Reported(errors))
    }
}

fn unorm(contents: ImageContents) -> ReadableImageRequest {
    ReadableImageRequest {
        format: ColorFormat::R8G8B8A8Unorm,
        extent: EXTENT,
        usage: READABLE_USAGE,
        contents,
    }
}

fn every_pixel(texel: &[u8]) -> Vec<u8> {
    texel.repeat(PIXELS)
}

fn clear_frame(
    queue: &mut DeviceQueue,
    target: &mut RenderTarget,
    color: [f32; 4],
) -> Result<(), ReadbackTestFailure> {
    let mut recording = Commands::new(target.device())?.record()?;
    recording.track_render_target(target)?;
    recording.clear(target, vk::ClearColorValue { float32: color })?;
    let submitted = recording
        .finish()?
        .submit_with_render_target(queue, target)?;
    let _idle_commands: Commands = queue.wait_for(submitted)?;
    Ok(())
}

fn hosted(host: lavashell_vulkan::HostImage) -> Result<RenderTarget, ReadbackTestFailure> {
    Ok(RenderTarget::hosted(SurfaceKey::unique(), host, SRGB)?)
}

#[test]
fn a_kept_target_reads_back_the_unorm_codes_of_its_eight_bit_pixels()
-> Result<(), ReadbackTestFailure> {
    on_test_device(|device, queue, reader| {
        let contents = ImageContents::Cleared([1.0, 0.0, 0.2, 0.6]);
        let target = reader.target(device, queue, &unorm(contents), SRGB, KEPT)?;
        assert_eq!(
            reader.read(&target, queue)?,
            every_pixel(&[255, 0, 51, 153])
        );
        Ok(())
    })
}

#[test]
fn a_kept_target_reads_back_the_little_endian_half_floats_of_its_float_pixels()
-> Result<(), ReadbackTestFailure> {
    on_test_device(|device, queue, reader| {
        let half_floats = ReadableImageRequest {
            format: ColorFormat::R16G16B16A16Sfloat,
            ..unorm(ImageContents::Cleared([0.5, 0.25, 1.0, 2.0]))
        };
        let color_space = vk::ColorSpaceKHR::EXTENDED_SRGB_LINEAR_EXT;
        let target = reader.target(device, queue, &half_floats, color_space, KEPT)?;
        let expected: [u16; 4] = [0x3800, 0x3400, 0x3C00, 0x4000];
        assert_eq!(
            reader.read(&target, queue)?,
            every_pixel(&expected.map(u16::to_le_bytes).concat())
        );
        Ok(())
    })
}

#[test]
fn a_kept_target_takes_frames_after_a_read_and_reads_back_each_of_them()
-> Result<(), ReadbackTestFailure> {
    on_test_device(|device, queue, reader| {
        let contents = ImageContents::Cleared([0.0, 0.0, 0.0, 1.0]);
        let mut target = reader.target(device, queue, &unorm(contents), SRGB, KEPT)?;
        assert_eq!(reader.read(&target, queue)?, every_pixel(&[0, 0, 0, 255]));
        target.draw(|frame| clear_frame(queue, frame, [0.0, 1.0, 0.0, 1.0]))??;
        assert_eq!(reader.read(&target, queue)?, every_pixel(&[0, 255, 0, 255]));
        target.draw(|frame| clear_frame(queue, frame, [0.0, 0.0, 1.0, 1.0]))??;
        assert_eq!(reader.read(&target, queue)?, every_pixel(&[0, 0, 255, 255]));
        Ok(())
    })
}

#[test]
fn a_target_held_in_the_external_queue_family_reads_back_each_frame()
-> Result<(), ReadbackTestFailure> {
    on_test_device(|device, queue, reader| {
        let contents = ImageContents::Cleared([1.0, 0.0, 0.0, 1.0]);
        let mut target = reader.target(device, queue, &unorm(contents), SRGB, TargetRest::Held)?;
        assert_eq!(reader.read(&target, queue)?, every_pixel(&[255, 0, 0, 255]));
        target.draw(|frame| clear_frame(queue, frame, [0.0, 1.0, 0.0, 1.0]))??;
        assert_eq!(reader.read(&target, queue)?, every_pixel(&[0, 255, 0, 255]));
        Ok(())
    })
}

#[test]
fn a_hosted_target_reads_back_its_host_pixels_before_its_frame_and_the_frame_after_it()
-> Result<(), ReadbackTestFailure> {
    on_test_device(|device, queue, reader| {
        let contents = ImageContents::Cleared([0.0, 0.0, 1.0, 1.0]);
        let rest = TargetRest::Hosted(HOST_EXIT);
        let mut target = reader.target(device, queue, &unorm(contents), SRGB, rest)?;
        assert!(target.draw(|frame| frame.starts_from_its_pixels())?);
        assert_eq!(reader.read(&target, queue)?, every_pixel(&[0, 0, 255, 255]));
        target.draw(|frame| clear_frame(queue, frame, [1.0, 1.0, 0.0, 1.0]))??;
        assert_eq!(
            reader.read(&target, queue)?,
            every_pixel(&[255, 255, 0, 255])
        );
        Ok(())
    })
}

#[test]
fn a_target_reads_back_the_bytes_uploaded_into_it_row_by_row() -> Result<(), ReadbackTestFailure> {
    on_test_device(|device, queue, reader| {
        let uploaded: Vec<u8> = (0..24).collect();
        let contents = ImageContents::Uploaded(uploaded.clone());
        let target = reader.target(device, queue, &unorm(contents), SRGB, KEPT)?;
        assert_eq!(reader.read(&target, queue)?, uploaded);
        Ok(())
    })
}

#[test]
fn a_host_image_reads_back_its_filled_pixels_until_a_frame_draws_into_it()
-> Result<(), ReadbackTestFailure> {
    on_test_device(|device, queue, reader| {
        let contents = ImageContents::Cleared([0.0, 1.0, 1.0, 1.0]);
        let mut readable = reader.host_image(device, queue, &unorm(contents))?;
        assert_eq!(
            reader.read_host_image(&readable, queue)?,
            every_pixel(&[0, 255, 255, 255])
        );
        readable.draw(|host| {
            let mut target = hosted(host)?;
            assert!(target.starts_from_its_pixels());
            clear_frame(queue, &mut target, [1.0, 0.0, 1.0, 1.0])
        })??;
        assert_eq!(
            reader.read_host_image(&readable, queue)?,
            every_pixel(&[255, 0, 255, 255])
        );
        Ok(())
    })
}

#[test]
fn a_discarding_host_image_reads_back_the_frame_drawn_into_it() -> Result<(), ReadbackTestFailure> {
    on_test_device(|device, queue, reader| {
        let mut readable = reader.host_image(device, queue, &unorm(ImageContents::Discarded))?;
        readable.draw(|host| {
            let mut target = hosted(host)?;
            assert!(!target.starts_from_its_pixels());
            clear_frame(queue, &mut target, [1.0, 1.0, 1.0, 1.0])
        })??;
        assert_eq!(
            reader.read_host_image(&readable, queue)?,
            every_pixel(&[255; 4])
        );
        Ok(())
    })
}

#[test]
fn a_host_image_refuses_a_read_while_a_frame_still_holds_it() -> Result<(), ReadbackTestFailure> {
    on_test_device(|device, queue, reader| {
        let contents = ImageContents::Cleared([1.0, 1.0, 0.0, 1.0]);
        let mut readable = reader.host_image(device, queue, &unorm(contents))?;
        let target = readable.draw(hosted)??;
        assert!(matches!(
            reader.read_host_image(&readable, queue),
            Err(ReadbackError::HostImageStillHeld)
        ));
        drop(target);
        assert_eq!(
            reader.read_host_image(&readable, queue)?,
            every_pixel(&[255, 255, 0, 255])
        );
        Ok(())
    })
}

#[test]
fn a_host_image_is_handed_to_one_frame_only() -> Result<(), ReadbackTestFailure> {
    on_test_device(|device, queue, reader| {
        let mut readable = reader.host_image(device, queue, &unorm(ImageContents::Discarded))?;
        readable.draw(drop)?;
        assert!(matches!(
            readable.draw(drop),
            Err(ReadbackError::HostImageHandedOut)
        ));
        Ok(())
    })
}

#[test]
fn a_readable_image_refuses_a_usage_without_transfer_source() -> Result<(), ReadbackTestFailure> {
    on_test_device(|device, queue, reader| {
        let unreadable = ReadableImageRequest {
            usage: READABLE_USAGE & !vk::ImageUsageFlags::TRANSFER_SRC,
            ..unorm(ImageContents::Discarded)
        };
        let refused = reader.target(device, queue, &unreadable, SRGB, KEPT);
        assert!(matches!(
            refused,
            Err(ReadbackError::Usage { missing }) if missing == vk::ImageUsageFlags::TRANSFER_SRC
        ));
        Ok(())
    })
}

#[test]
fn a_readable_image_refuses_an_upload_of_another_size() -> Result<(), ReadbackTestFailure> {
    on_test_device(|device, queue, reader| {
        let short = unorm(ImageContents::Uploaded(vec![0; 23]));
        assert!(matches!(
            reader.host_image(device, queue, &short),
            Err(ReadbackError::UploadLength {
                expected: 24,
                found: 23
            })
        ));
        Ok(())
    })
}

#[test]
fn a_reader_refuses_a_target_of_another_reader() -> Result<(), ReadbackTestFailure> {
    on_test_device(|device, queue, reader| {
        let mut other = Reader::new(device)?;
        let target = other.target(device, queue, &unorm(ImageContents::Discarded), SRGB, KEPT)?;
        assert!(matches!(
            reader.read(&target, queue),
            Err(ReadbackError::ForeignImage)
        ));
        Ok(())
    })
}

#[test]
fn a_reader_refuses_a_target_whose_render_target_was_replaced_by_one_with_its_key()
-> Result<(), ReadbackTestFailure> {
    on_test_device(|device, queue, reader| {
        let contents = ImageContents::Cleared([0.0, 1.0, 0.0, 1.0]);
        let mut target = reader.target(device, queue, &unorm(contents), SRGB, KEPT)?;
        let mut decoy_pixels =
            reader.host_image(device, queue, &unorm(ImageContents::Discarded))?;
        let key = target.key().clone();
        let decoy =
            decoy_pixels.draw(|decoy_host| RenderTarget::hosted(key, decoy_host, SRGB))??;
        let mut moved_out = None;
        let replaced = target.draw(|real| moved_out = Some(std::mem::replace(real, decoy)));
        assert!(matches!(replaced, Err(ReadbackError::TargetReplaced)));
        assert!(matches!(
            reader.read(&target, queue),
            Err(ReadbackError::TargetReplaced)
        ));
        let real = moved_out.ok_or(ReadbackTestFailure::NotMovedOut)?;
        let _decoy: RenderTarget = target.draw(|decoy| std::mem::replace(decoy, real))?;
        assert_eq!(reader.read(&target, queue)?, every_pixel(&[0, 255, 0, 255]));
        Ok(())
    })
}

#[test]
fn a_held_image_reads_back_what_was_written_into_it_once_it_is_handed_back()
-> Result<(), ReadbackTestFailure> {
    on_test_device(|device, queue, reader| {
        let mut recording = Commands::new(device)?.record()?;
        let contents = ImageContents::Cleared([0.0, 0.0, 0.0, 1.0]);
        let general = vk::ImageLayout::GENERAL;
        let (mut readable, held) =
            reader.held_image(device, queue, &mut recording, &unorm(contents), general)?;
        let white = vk::ClearColorValue { float32: [1.0; 4] };
        recording.clear(&held, white)?;
        readable.hand_back(queue, held, recording)?;
        assert_eq!(
            reader.read_held_image(&readable, queue)?,
            every_pixel(&[255; 4])
        );
        Ok(())
    })
}

#[test]
fn a_held_image_refuses_a_read_while_it_is_held() -> Result<(), ReadbackTestFailure> {
    on_test_device(|device, queue, reader| {
        let mut recording = Commands::new(device)?.record()?;
        let contents = unorm(ImageContents::Discarded);
        let general = vk::ImageLayout::GENERAL;
        let (mut readable, held) =
            reader.held_image(device, queue, &mut recording, &contents, general)?;
        assert!(matches!(
            reader.read_held_image(&readable, queue),
            Err(ReadbackError::HeldImageNotReturned)
        ));
        readable.hand_back(queue, held, recording)?;
        Ok(())
    })
}

#[test]
fn a_held_image_dropped_without_its_release_refuses_a_read() -> Result<(), ReadbackTestFailure> {
    on_test_device(|device, queue, reader| {
        let mut recording = Commands::new(device)?.record()?;
        let contents = unorm(ImageContents::Cleared([1.0, 0.0, 0.0, 1.0]));
        let attachment = vk::ImageLayout::COLOR_ATTACHMENT_OPTIMAL;
        let (readable, held) =
            reader.held_image(device, queue, &mut recording, &contents, attachment)?;
        let submitted = recording.finish()?.submit(queue)?;
        let _idle_commands: Commands = queue.wait_for(submitted)?;
        drop(held);
        assert!(matches!(
            reader.read_held_image(&readable, queue),
            Err(ReadbackError::HeldImageNotReturned)
        ));
        Ok(())
    })
}

#[test]
fn a_readable_held_image_refuses_the_held_image_of_another() -> Result<(), ReadbackTestFailure> {
    on_test_device(|device, queue, reader| {
        let mut recording = Commands::new(device)?.record()?;
        let contents = unorm(ImageContents::Discarded);
        let general = vk::ImageLayout::GENERAL;
        let (mut readable, held) =
            reader.held_image(device, queue, &mut recording, &contents, general)?;
        let (_other_readable, other_held) =
            reader.held_image(device, queue, &mut recording, &contents, general)?;
        let refused = readable.hand_back(queue, other_held, Commands::new(device)?.record()?);
        assert!(matches!(refused, Err(ReadbackError::ForeignHeldImage)));
        readable.hand_back(queue, held, recording)?;
        assert!(reader.read_held_image(&readable, queue).is_ok());
        Ok(())
    })
}
