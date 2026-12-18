// SPDX-License-Identifier: GPL-3.0-only
use super::*;
use crate::caches::FrameCaches;
use lavashell_draw::{
    ColorPrimaries, ExternalAlpha, ExternalColor, ExternalImageId, ImageFilter, ImageHandle,
    ImageSampling, ImageSource, PixelExtent, SampledTransfer, ScalarError,
};
use std::sync::Arc;

#[derive(Debug, thiserror::Error)]
enum SamplingTestFailure {
    #[error(transparent)]
    Draw(#[from] DrawError),
    #[error("the process ran out of image ids")]
    NoImageId,
}

const LEFT: [f64; 4] = [0.25, 0.5, 0.75, 1.0];
const RIGHT: [f64; 4] = [0.75, 0.25, 0.5, 1.0];
const BLACK: [f64; 4] = [0.0, 0.0, 0.0, 1.0];
const WHITE: [f64; 4] = [1.0, 1.0, 1.0, 1.0];

fn image(width: u32, height: u32, pixels: &[[f64; 4]]) -> Result<WorkingImage, DrawError> {
    let pixels = (pixels.iter().copied())
        .map(WorkingPixel::new)
        .collect::<Result<Vec<_>, _>>()?;
    WorkingImage::from_pixels(PixelExtent::new(width, height)?, pixels)
}

fn brush(
    pixels: WorkingImage,
    destination: PixelRect,
    sampling: ImageSampling,
) -> Result<ImageBrush, SamplingTestFailure> {
    let extent = pixels.extent();
    let source = PixelRect::from_extent(extent);
    let handle = ImageHandle::new(Arc::new(pixels)).ok_or(SamplingTestFailure::NoImageId)?;
    Ok(ImageBrush {
        image: ImageSource::Decoded {
            image: handle,
            sampling,
        },
        source,
        destination,
    })
}

fn sampled_at_centres(
    brush: &ImageBrush,
    centres: &[(f64, f64)],
) -> Result<Vec<[f64; 4]>, SamplingTestFailure> {
    let ImageSource::Decoded { image: handle, .. } = &brush.image else {
        return Err(SamplingTestFailure::NoImageId);
    };
    let sampler = ImageSampler::new(
        &FrameCaches::default(),
        handle,
        brush,
        AffineTransform::IDENTITY,
    )?;
    Ok((centres.iter())
        .map(|&(x, y)| Ok(sampler.sample(x, y)?.channels()))
        .collect::<Result<_, DrawError>>()?)
}

fn two_texels_stretched_twice(sampling: ImageSampling) -> Result<ImageBrush, SamplingTestFailure> {
    brush(
        image(2, 1, &[LEFT, RIGHT])?,
        PixelRect::from_edges(0.0, 0.0, 4.0, 2.0)?,
        sampling,
    )
}

fn top_left_white_of_four_by_four() -> Result<WorkingImage, DrawError> {
    let mut pixels = [BLACK; 16];
    pixels[0] = WHITE;
    image(4, 4, &pixels)
}

#[test]
fn nearest_sampling_takes_the_texel_under_the_pixel_centre() -> Result<(), SamplingTestFailure> {
    let brush = two_texels_stretched_twice(ImageSampling::Nearest)?;
    let centres = [(0.5, 0.5), (1.5, 0.5), (2.5, 1.5), (3.5, 1.5)];
    assert_eq!(
        sampled_at_centres(&brush, &centres)?,
        [LEFT, LEFT, RIGHT, RIGHT]
    );
    Ok(())
}

#[test]
fn linear_sampling_weighs_the_two_nearest_texel_centres_and_clamps_at_the_edge()
-> Result<(), SamplingTestFailure> {
    let brush = two_texels_stretched_twice(ImageSampling::Linear)?;
    let centres = [(0.5, 0.5), (1.5, 0.5), (2.5, 0.5), (3.5, 0.5)];
    let quarter_of_the_way = [0.375, 0.4375, 0.6875, 1.0];
    let three_quarters_of_the_way = [0.625, 0.3125, 0.5625, 1.0];
    assert_eq!(
        sampled_at_centres(&brush, &centres)?,
        [LEFT, quarter_of_the_way, three_quarters_of_the_way, RIGHT]
    );
    Ok(())
}

#[test]
fn mipmapped_sampling_averages_the_texels_a_shrunken_pixel_covers()
-> Result<(), SamplingTestFailure> {
    let one_sixteenth_white = [0.0625, 0.0625, 0.0625, 1.0];
    let quarter_white = [0.25, 0.25, 0.25, 1.0];
    for (side, sampling, expected) in [
        (1.0, ImageSampling::Linear, BLACK),
        (1.0, ImageSampling::Mipmapped, one_sixteenth_white),
        (2.0, ImageSampling::Mipmapped, quarter_white),
    ] {
        let brush = brush(
            top_left_white_of_four_by_four()?,
            PixelRect::from_edges(0.0, 0.0, side, side)?,
            sampling,
        )?;
        assert_eq!(
            sampled_at_centres(&brush, &[(0.5, 0.5)])?,
            [expected],
            "{side} {sampling:?}"
        );
    }
    Ok(())
}

#[test]
fn mipmapped_sampling_averages_exactly_the_texels_under_each_pixel_between_two_halvings()
-> Result<(), SamplingTestFailure> {
    let texels: Vec<_> = (0..16).map(|x| if x < 5 { WHITE } else { BLACK }).collect();
    let brush = brush(
        image(16, 1, &texels)?,
        PixelRect::from_edges(0.0, 0.0, 6.0, 1.0)?,
        ImageSampling::Mipmapped,
    )?;
    let centres = [0.5, 1.5, 2.5, 3.5, 4.5, 5.5].map(|x| (x, 0.5));
    let mostly_white = [0.875, 0.875, 0.875, 1.0];
    let expected = [WHITE, mostly_white, BLACK, BLACK, BLACK, BLACK];
    for (sampled, expected) in sampled_at_centres(&brush, &centres)?.iter().zip(expected) {
        let off = (sampled.iter().zip(expected)).map(|(got, wanted)| (got - wanted).abs());
        assert!(
            off.fold(0.0, f64::max) < 1e-9,
            "{sampled:?} != {expected:?}"
        );
    }
    Ok(())
}

#[test]
fn a_crop_draws_the_pixels_of_that_part_of_the_buffer_alone() -> Result<(), SamplingTestFailure> {
    let buffer = ImageHandle::new(Arc::new(image(4, 1, &[BLACK, LEFT, RIGHT, WHITE])?))
        .ok_or(SamplingTestFailure::NoImageId)?;
    let crop = PixelRange {
        columns: 1..3,
        rows: 0..1,
    };
    let source = PixelRect::from_edges(1.0, 0.0, 3.0, 1.0)?;
    let destination = PixelRect::from_edges(0.0, 0.0, 4.0, 1.0)?;
    for filter in ImageFilter::ALL {
        let cropped = ImageBrush {
            image: ImageSource::External {
                image: ExternalImageId::unique(),
                crop: crop.clone(),
                color: ExternalColor {
                    primaries: ColorPrimaries::Rec2020,
                    transfer: SampledTransfer::Linear,
                    alpha: ExternalAlpha::Premultiplied,
                },
                filter,
            },
            source,
            destination,
        };
        let sampler = ImageSampler::new(
            &FrameCaches::default(),
            &buffer,
            &cropped,
            AffineTransform::IDENTITY,
        )?;
        let at_the_edges = [(0.5, 0.5), (3.5, 0.5)]
            .map(|(x, y)| sampler.sample(x, y).map(WorkingPixel::channels))
            .into_iter()
            .collect::<Result<Vec<_>, _>>()?;
        assert_eq!(at_the_edges, [LEFT, RIGHT], "{filter:?}");
    }
    Ok(())
}

#[test]
fn a_position_that_is_no_number_fails_instead_of_reading_the_first_texel()
-> Result<(), SamplingTestFailure> {
    for sampling in ImageSampling::ALL {
        let brush = two_texels_stretched_twice(sampling)?;
        let ImageSource::Decoded { image: handle, .. } = &brush.image else {
            return Err(SamplingTestFailure::NoImageId);
        };
        let sampler = ImageSampler::new(
            &FrameCaches::default(),
            handle,
            &brush,
            AffineTransform::IDENTITY,
        )?;
        assert!(
            matches!(
                sampler.sample(f64::NAN, 0.5),
                Err(DrawError::Scalar(ScalarError::NotFinite(_)))
            ),
            "{sampling:?}"
        );
    }
    Ok(())
}
