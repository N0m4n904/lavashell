// SPDX-License-Identifier: GPL-3.0-only
use super::device_target::PairedTarget;
use super::{
    TestDevice, VulkanTestFailure, parity_of_drawn, parity_with_reference, record, rect,
    with_test_device,
};
use lavashell_draw::{
    AffineTransform, FramePlanner, FrameSession, ImageBrush, ImageHandle, ImageSampling,
    ImageSource, OutputColorSpace, PixelExtent, PixelRect, WorkingImage, WorkingPixel,
};
use std::sync::Arc;

pub(super) fn patterned_image(width: u32, height: u32) -> Result<ImageHandle, VulkanTestFailure> {
    let pixel = |x: u32, y: u32| {
        let alpha = if (x + y).is_multiple_of(3) { 0.55 } else { 1.0 };
        let checker = f64::from((x / 2 + y) % 2);
        WorkingPixel::new([
            alpha * f64::from(x) / f64::from(width),
            alpha * f64::from(y) / f64::from(height),
            alpha * (0.15 + 0.7 * checker),
            alpha,
        ])
    };
    let pixels = (0..height)
        .flat_map(|y| (0..width).map(move |x| pixel(x, y)))
        .collect::<Result<Vec<_>, _>>()?;
    let image = WorkingImage::from_pixels(PixelExtent::new(width, height)?, pixels)?;
    ImageHandle::new(Arc::new(image)).ok_or(VulkanTestFailure::ImageIdsUsedUp)
}

pub(super) fn brush(
    image: &ImageHandle,
    destination: PixelRect,
    sampling: ImageSampling,
) -> ImageBrush {
    ImageBrush {
        image: ImageSource::Decoded {
            image: image.clone(),
            sampling,
        },
        source: PixelRect::from_extent(image.pixels().extent()),
        destination,
    }
}

fn sampling_parity(
    sampling: ImageSampling,
    image: &ImageHandle,
    destinations: [PixelRect; 2],
) -> Result<(), VulkanTestFailure> {
    let rotation = AffineTransform::new([0.94, 0.34, -0.34, 0.94, 30.0, 52.0])?;
    let [upright, rotated] = destinations.map(|destination| brush(image, destination, sampling));
    let mut session = FrameSession::default();
    let scene = record(&mut session, PixelExtent::new(128, 128)?, |draft| {
        draft.draw(|leaf| {
            leaf.draw_image(upright);
            leaf.transformed(rotation, |turned| turned.draw_image(rotated));
        });
    });
    parity_with_reference(scene)?.assert_within_bounds(&format!("{sampling:?} image"));
    Ok(())
}

#[test]
fn vulkan_matches_reference_on_nearest_image_sampling() -> Result<(), VulkanTestFailure> {
    let image = patterned_image(9, 7)?;
    let destinations = [rect(6.3, 5.7, 59.1, 47.2)?, rect(0.0, 0.0, 41.4, 30.1)?];
    sampling_parity(ImageSampling::Nearest, &image, destinations)
}

#[test]
fn vulkan_matches_reference_on_linear_image_sampling() -> Result<(), VulkanTestFailure> {
    let image = patterned_image(9, 7)?;
    let destinations = [rect(6.3, 5.7, 59.1, 47.2)?, rect(0.0, 0.0, 41.4, 30.1)?];
    sampling_parity(ImageSampling::Linear, &image, destinations)
}

#[test]
fn vulkan_matches_reference_on_mipmapped_image_sampling_above_and_below_full_size()
-> Result<(), VulkanTestFailure> {
    let image = patterned_image(83, 61)?;
    let destinations = [rect(4.6, 3.2, 31.1, 22.9)?, rect(0.0, 0.0, 96.3, 70.4)?];
    sampling_parity(ImageSampling::Mipmapped, &image, destinations)
}

fn scaled_destination(
    image: &ImageHandle,
    [left, top]: [f64; 2],
    scale: f64,
) -> Result<PixelRect, VulkanTestFailure> {
    let extent = image.pixels().extent();
    let side = |length: u32| (f64::from(length) * scale).max(1.3);
    Ok(rect(
        left,
        top,
        left + side(extent.width()),
        top + side(extent.height()),
    )?)
}

#[test]
fn vulkan_matches_reference_on_mipmapped_images_of_odd_and_single_texel_sides()
-> Result<(), VulkanTestFailure> {
    let rotation = AffineTransform::new([0.94, 0.34, -0.34, 0.94, 30.0, 52.0])?;
    for (width, height) in [
        (13, 9),
        (1, 7),
        (7, 1),
        (1, 1),
        (2, 1),
        (1, 2),
        (3, 3),
        (5, 5),
        (64, 64),
    ] {
        let image = patterned_image(width, height)?;
        let upright = [
            scaled_destination(&image, [2.3, 1.6], 0.71)?,
            scaled_destination(&image, [70.4, 3.1], 0.27)?,
            scaled_destination(&image, [101.2, 40.7], 0.09)?,
            scaled_destination(&image, [4.6, 66.2], 0.43)?,
        ];
        let rotated = scaled_destination(&image, [0.0, 0.0], 0.37)?;
        let mut session = FrameSession::default();
        let scene = record(&mut session, PixelExtent::new(128, 128)?, |draft| {
            draft.draw(|leaf| {
                for destination in upright {
                    leaf.draw_image(brush(&image, destination, ImageSampling::Mipmapped));
                }
                leaf.transformed(rotation, |turned| {
                    turned.draw_image(brush(&image, rotated, ImageSampling::Mipmapped));
                });
            });
        });
        parity_with_reference(scene)?
            .assert_within_bounds(&format!("mipmapped {width}x{height} image"));
    }
    Ok(())
}

#[test]
fn two_surfaces_of_one_device_draw_a_shared_image_like_the_reference_and_keep_it_once_one_retires()
-> Result<(), VulkanTestFailure> {
    let image = patterned_image(83, 61)?;
    let brushes = [
        brush(
            &image,
            rect(4.6, 3.2, 31.1, 22.9)?,
            ImageSampling::Mipmapped,
        ),
        brush(
            &image,
            rect(30.0, 40.0, 126.3, 110.4)?,
            ImageSampling::Linear,
        ),
    ];
    let mut session = FrameSession::default();
    let scene = record(&mut session, PixelExtent::new(128, 128)?, |draft| {
        draft.draw(|leaf| brushes.into_iter().for_each(|brush| leaf.draw_image(brush)));
    });
    let plan = FramePlanner::default().plan(scene)?;
    with_test_device(
        |TestDevice {
             device,
             queue,
             backend,
             reader,
             ..
         }| {
            let space = OutputColorSpace::SrgbRgba8;
            let mut first = PairedTarget::new(device, queue, reader, scene.extent(), space)?;
            let mut second = PairedTarget::new(device, queue, reader, scene.extent(), space)?;
            let uploading = first.draw(backend, queue, reader, &plan);
            let sharing = second.draw(backend, queue, reader, &plan);
            first.retire(backend);
            let remaining = second.draw(backend, queue, reader, &plan);
            second.retire(backend);
            let (uploading, sharing, remaining) = (uploading?, sharing?, remaining?);
            assert!(
                sharing.completed.metrics.uploaded_bytes
                    < uploading.completed.metrics.uploaded_bytes
            );
            assert_eq!(
                remaining.completed.metrics.uploaded_bytes,
                sharing.completed.metrics.uploaded_bytes
            );
            for drawn in [&sharing, &remaining] {
                assert_eq!(drawn.working, uploading.working);
                assert_eq!(drawn.output, uploading.output);
            }
            parity_of_drawn(scene, &plan, &uploading)?.assert_within_bounds("shared image");
            Ok(())
        },
    )
}
