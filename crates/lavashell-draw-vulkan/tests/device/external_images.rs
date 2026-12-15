// SPDX-License-Identifier: GPL-3.0-only
use super::device_target::{HeldTarget, WORKING_OUTPUT};
use super::render_target::{assert_like_reference, draw_into_held_target};
use super::{TestDevice, VulkanTestFailure, WORKING_STEP_PER_WRITE, record, with_test_device};
use ash::vk;
use lavashell_draw::{
    CanvasBackend, ColorPrimaries, DrawError, ExecutionPlan, ExternalAlpha, ExternalColor,
    ExternalImageId, FramePlanner, FrameSession, ImageBrush, ImageFilter, ImageSource,
    OutputColorSpace, PixelExtent, PixelRange, PixelRect, SampledTransfer, TransferFunction,
    WorkingImage, WorkingPixel,
};
use lavashell_test_draw_reference::{
    HostTarget, ReferenceBackend, ReferencePrecision, SampledImage, f16_channels, to_f16_bits,
};
use lavashell_test_vulkan::{ExternalEncoding, upload_external_image};
use lavashell_vulkan::{BoundExternalImage, Device};
use std::ops::RangeInclusive;
use std::sync::Arc;

pub(super) const CLEAR_AND_IMAGE_WRITES: u32 = 2;
const QUADRANT_SIDE: u32 = 8;

pub(super) struct EncodedImage {
    encoding: ExternalEncoding,
    pub(super) extent: PixelExtent,
    planes: Vec<Vec<u8>>,
}

#[derive(Clone)]
enum RgbaTexels {
    Bytes(Vec<[u8; 4]>),
    Shorts(Vec<[u16; 4]>),
    HalfFloats(Vec<[u16; 4]>),
}

pub(super) struct RgbaImage {
    pub(super) extent: PixelExtent,
    texels: RgbaTexels,
}

pub(super) struct ExternalDraw {
    color: ExternalColor,
    crop: PixelRange,
    source: PixelRect,
    filter: ImageFilter,
    target: PixelExtent,
}

impl EncodedImage {
    pub(super) fn sample_of(encoding: ExternalEncoding) -> Result<Self, VulkanTestFailure> {
        match encoding {
            ExternalEncoding::Rgba8 => Ok(premultiplied_rgba()?.encoded()),
            ExternalEncoding::Rgba16 => Ok(premultiplied_rgba()?.widened().encoded()),
            ExternalEncoding::Rgba16Float => Ok(premultiplied_rgba()?.in_half_floats()?.encoded()),
            ExternalEncoding::Ycbcr420TwoPlanes => Self::ycbcr_quadrants(),
        }
    }

    fn ycbcr_quadrants() -> Result<Self, VulkanTestFailure> {
        let extent = PixelExtent::new(2 * QUADRANT_SIDE, 2 * QUADRANT_SIDE)?;
        let chroma = PixelExtent::new(QUADRANT_SIDE, QUADRANT_SIDE)?;
        let lumas = (extent.pixels()).map(|(x, y)| luma_at(x, y)).collect();
        let differences = (chroma.pixels())
            .flat_map(|(x, y)| differences_at(x, y))
            .collect();
        Ok(Self {
            encoding: ExternalEncoding::Ycbcr420TwoPlanes,
            extent,
            planes: vec![lumas, differences],
        })
    }

    pub(super) fn bound(
        &self,
        device: &Arc<Device>,
    ) -> Result<BoundExternalImage, VulkanTestFailure> {
        let extent = vk::Extent2D {
            width: self.extent.width(),
            height: self.extent.height(),
        };
        let planes: Vec<&[u8]> = self.planes.iter().map(Vec::as_slice).collect();
        Ok(upload_external_image(
            device,
            self.encoding,
            extent,
            &planes,
        )?)
    }
}

impl RgbaImage {
    pub(super) fn of_bytes(extent: PixelExtent, texels: &[[u8; 4]]) -> Self {
        Self {
            extent,
            texels: RgbaTexels::Bytes(texels.to_vec()),
        }
    }

    pub(super) fn of_shorts(extent: PixelExtent, texels: &[[u16; 4]]) -> Self {
        Self {
            extent,
            texels: RgbaTexels::Shorts(texels.to_vec()),
        }
    }

    pub(super) fn of_half_floats(
        extent: PixelExtent,
        texels: &[[f64; 4]],
    ) -> Result<Self, VulkanTestFailure> {
        let halves = (texels.iter())
            .map(|&texel| Ok(to_f16_bits(WorkingPixel::new(texel)?)?))
            .collect::<Result<_, VulkanTestFailure>>()?;
        Ok(Self {
            extent,
            texels: RgbaTexels::HalfFloats(halves),
        })
    }

    fn in_half_floats(&self) -> Result<Self, VulkanTestFailure> {
        Self::of_half_floats(self.extent, &self.channels())
    }

    fn widened(&self) -> Self {
        match &self.texels {
            RgbaTexels::Bytes(texels) => {
                let widen = u16::MAX / u16::from(u8::MAX);
                let shorts: Vec<_> = (texels.iter())
                    .map(|texel| texel.map(|code| u16::from(code) * widen))
                    .collect();
                Self::of_shorts(self.extent, &shorts)
            }
            RgbaTexels::Shorts(_) | RgbaTexels::HalfFloats(_) => Self {
                extent: self.extent,
                texels: self.texels.clone(),
            },
        }
    }

    pub(super) fn encoded(&self) -> EncodedImage {
        let (encoding, bytes) = match &self.texels {
            RgbaTexels::Bytes(texels) => (ExternalEncoding::Rgba8, texels.concat()),
            RgbaTexels::Shorts(texels) => (ExternalEncoding::Rgba16, native_bytes(texels)),
            RgbaTexels::HalfFloats(texels) => (ExternalEncoding::Rgba16Float, native_bytes(texels)),
        };
        EncodedImage {
            encoding,
            extent: self.extent,
            planes: vec![bytes],
        }
    }

    pub(super) fn sampled(&self) -> Result<Arc<SampledImage>, VulkanTestFailure> {
        Ok(Arc::new(SampledImage::new(self.extent, self.channels())?))
    }

    fn channels(&self) -> Vec<[f64; 4]> {
        match &self.texels {
            RgbaTexels::Bytes(texels) => (texels.iter())
                .map(|texel| texel.map(|code| f64::from(code) / f64::from(u8::MAX)))
                .collect(),
            RgbaTexels::Shorts(texels) => (texels.iter())
                .map(|texel| texel.map(|code| f64::from(code) / f64::from(u16::MAX)))
                .collect(),
            RgbaTexels::HalfFloats(texels) => {
                texels.iter().map(|&bits| f16_channels(bits)).collect()
            }
        }
    }
}

fn native_bytes(texels: &[[u16; 4]]) -> Vec<u8> {
    (texels.iter().flatten())
        .flat_map(|channel| channel.to_ne_bytes())
        .collect()
}

fn premultiplied_rgba() -> Result<RgbaImage, VulkanTestFailure> {
    let texels: Vec<_> = (0..4u8)
        .flat_map(|y| {
            (0..4u8).map(move |x| {
                let alpha = [255, 128, 64][usize::from((x + y) % 3)];
                [alpha / 3 * x, alpha / 3 * y, alpha / 2, alpha]
            })
        })
        .collect();
    Ok(RgbaImage::of_bytes(PixelExtent::new(4, 4)?, &texels))
}

fn quadrant_colour(column: u32, row: u32) -> [u8; 3] {
    match (column, row) {
        (0, 0) => [120, 90, 170],
        (_, 0) => [180, 150, 100],
        (0, _) => [70, 130, 128],
        _ => [150, 100, 110],
    }
}

fn luma_at(x: u32, y: u32) -> u8 {
    let [luma, ..] = quadrant_colour(x / QUADRANT_SIDE, y / QUADRANT_SIDE);
    luma
}

fn differences_at(x: u32, y: u32) -> [u8; 2] {
    let chroma_side = QUADRANT_SIDE / 2;
    let [_luma_lies_in_the_other_plane, blue, red] =
        quadrant_colour(x / chroma_side, y / chroma_side);
    [blue, red]
}

// https://www.itu.int/rec/R-REC-BT.709
fn bt709_narrow_to_rgb(luma: u8, [blue_difference, red_difference]: [u8; 2]) -> [f64; 3] {
    const RED_WEIGHT: f64 = 0.2126;
    const BLUE_WEIGHT: f64 = 0.0722;
    let luma = (f64::from(luma) - 16.0) / 219.0;
    let blue_difference = (f64::from(blue_difference) - 128.0) / 224.0;
    let red_difference = (f64::from(red_difference) - 128.0) / 224.0;
    let red = luma + 2.0 * (1.0 - RED_WEIGHT) * red_difference;
    let blue = luma + 2.0 * (1.0 - BLUE_WEIGHT) * blue_difference;
    let green = (luma - RED_WEIGHT * red - BLUE_WEIGHT * blue) / (1.0 - RED_WEIGHT - BLUE_WEIGHT);
    [red, green, blue]
}

fn working_bounds_of_decodings(lumas: &[u8], differences: &[[u8; 2]]) -> [(f64, f64); 3] {
    let decodings: Vec<_> = (lumas.iter())
        .flat_map(|&luma| (differences.iter()).map(move |&pair| bt709_narrow_to_rgb(luma, pair)))
        .collect();
    let linear_bound = |extreme: fn(f64, f64) -> f64, start: f64| -> [f64; 3] {
        std::array::from_fn(|channel| {
            let encoded =
                (decodings.iter()).fold(start, |bound, decoded| extreme(bound, decoded[channel]));
            TransferFunction::Srgb.decode(encoded)
        })
    };
    let (low, high) = (
        linear_bound(f64::min, f64::INFINITY),
        linear_bound(f64::max, f64::NEG_INFINITY),
    );
    let gamut = ColorPrimaries::Srgb.to_primaries(ColorPrimaries::Rec2020);
    gamut.rows().map(|row| {
        (row.iter().zip(low.iter().zip(high))).fold(
            (0.0, 0.0),
            |(least, most), (weight, (low, high))| {
                let (from_low, from_high) = (weight * low, weight * high);
                (
                    least + from_low.min(from_high),
                    most + from_low.max(from_high),
                )
            },
        )
    })
}

fn texels_within_one_of(texel: u32, last: u32) -> RangeInclusive<u32> {
    texel.saturating_sub(1)..=(texel + 1).min(last)
}

fn lies_within_the_decodings_its_reconstruction_reaches(
    drawn: &WorkingImage,
    (x, y): (u32, u32),
) -> bool {
    let (last_luma, last_chroma) = (2 * QUADRANT_SIDE - 1, QUADRANT_SIDE - 1);
    let lumas: Vec<_> = (texels_within_one_of(y / 2, last_luma))
        .flat_map(|row| {
            texels_within_one_of(x / 2, last_luma).map(move |column| luma_at(column, row))
        })
        .collect();
    let differences: Vec<_> = (texels_within_one_of(y / 4, last_chroma))
        .flat_map(|row| {
            texels_within_one_of(x / 4, last_chroma).map(move |column| differences_at(column, row))
        })
        .collect();
    let step = |value: f64| {
        WORKING_STEP_PER_WRITE * f64::from(CLEAR_AND_IMAGE_WRITES) * value.abs().max(1.0)
    };
    let pixel = drawn.pixel(x, y);
    let colour_within = (pixel.color_channels().into_iter())
        .zip(working_bounds_of_decodings(&lumas, &differences))
        .all(|(channel, (low, high))| low - step(low) <= channel && channel <= high + step(high));
    colour_within && (pixel.alpha() - 1.0).abs() <= step(1.0)
}

fn external_plan(
    image: &ExternalImageId,
    draw: &ExternalDraw,
) -> Result<ExecutionPlan, VulkanTestFailure> {
    let brush = ImageBrush {
        image: ImageSource::External {
            image: image.clone(),
            crop: draw.crop.clone(),
            color: draw.color,
            filter: draw.filter,
        },
        source: draw.source,
        destination: PixelRect::from_extent(draw.target),
    };
    let mut session = FrameSession::default();
    let scene = record(&mut session, draw.target, |draft| {
        draft.draw(|leaf| leaf.draw_image(brush));
    });
    Ok(FramePlanner::default().plan(scene)?)
}

pub(super) fn drawn_on_vulkan(
    encoded: &EncodedImage,
    draw: &ExternalDraw,
) -> Result<WorkingImage, VulkanTestFailure> {
    let image = ExternalImageId::unique();
    let plan = external_plan(&image, draw)?;
    draw_into_held_target(draw.target, [0.0; 4], |backend, queue, reader, held| {
        held.draw(|target| {
            encoded
                .bound(target.device())
                .map(|bound| target.bind_external(image, bound))
        })??;
        let _drawn_frame =
            held.draw(|target| backend.execute_plan(&mut target.on(queue), &plan))??;
        held.working(reader, queue)
    })
}

pub(super) fn drawn_on_reference(
    sampled: Arc<SampledImage>,
    draw: &ExternalDraw,
) -> Result<WorkingImage, VulkanTestFailure> {
    let image = ExternalImageId::unique();
    let plan = external_plan(&image, draw)?;
    let mut host = HostTarget::new(draw.target, OutputColorSpace::WorkingRgba16F);
    *host.external_mut() = [(image, sampled)].into_iter().collect();
    let mut reference = ReferenceBackend::new(ReferencePrecision::WorkingRgba16F);
    let _reference_frame = reference.execute_plan(&mut host, &plan)?;
    Ok(host.working().clone())
}

fn assert_rgba_like_reference(
    rgba: &RgbaImage,
    draw: &ExternalDraw,
) -> Result<(), VulkanTestFailure> {
    let drawn = drawn_on_vulkan(&rgba.encoded(), draw)?;
    let reference = drawn_on_reference(rgba.sampled()?, draw)?;
    assert_like_reference(&drawn, &reference, CLEAR_AND_IMAGE_WRITES);
    Ok(())
}

pub(super) const fn srgb_encoded(alpha: ExternalAlpha) -> ExternalColor {
    ExternalColor {
        primaries: ColorPrimaries::Srgb,
        transfer: SampledTransfer::Srgb,
        alpha,
    }
}

pub(super) fn whole_image_at_twice_its_size(
    extent: PixelExtent,
    filter: ImageFilter,
    color: ExternalColor,
) -> Result<ExternalDraw, VulkanTestFailure> {
    Ok(ExternalDraw {
        color,
        crop: extent.pixel_range(),
        source: PixelRect::from_extent(extent),
        filter,
        target: PixelExtent::new(extent.width() * 2, extent.height() * 2)?,
    })
}

#[test]
fn vulkan_matches_reference_on_an_external_rgba_image_of_each_alpha_kind_with_each_sampling()
-> Result<(), VulkanTestFailure> {
    let rgba = premultiplied_rgba()?;
    for filter in ImageFilter::ALL {
        for alpha in ExternalAlpha::ALL {
            let draw = whole_image_at_twice_its_size(rgba.extent, filter, srgb_encoded(alpha))?;
            assert_rgba_like_reference(&rgba, &draw)?;
        }
    }
    Ok(())
}

#[test]
fn vulkan_filters_an_external_rgba_image_between_its_decoded_texels_as_the_reference_does()
-> Result<(), VulkanTestFailure> {
    let black_and_white = RgbaImage::of_bytes(
        PixelExtent::new(2, 1)?,
        &[[0, 0, 0, 255], [255, 255, 255, 255]],
    );
    let draw = whole_image_at_twice_its_size(
        black_and_white.extent,
        ImageFilter::Linear,
        srgb_encoded(ExternalAlpha::Undefined),
    )?;
    assert_rgba_like_reference(&black_and_white, &draw)
}

#[test]
fn vulkan_draws_each_pixel_of_an_external_ycbcr_image_within_the_decodings_its_chroma_reconstruction_reaches()
-> Result<(), VulkanTestFailure> {
    let encoded = EncodedImage::ycbcr_quadrants()?;
    for filter in ImageFilter::ALL {
        let draw = whole_image_at_twice_its_size(
            encoded.extent,
            filter,
            srgb_encoded(ExternalAlpha::Undefined),
        )?;
        let drawn = drawn_on_vulkan(&encoded, &draw)?;
        let outside: Vec<_> = (draw.target.pixels())
            .filter(|&pixel| !lies_within_the_decodings_its_reconstruction_reaches(&drawn, pixel))
            .collect();
        assert!(
            outside.is_empty(),
            "{filter:?}: these pixels lie outside every decoding their chroma reconstruction reaches: {outside:?}"
        );
    }
    Ok(())
}

#[test]
fn vulkan_samples_a_cropped_frame_only_inside_its_crop() -> Result<(), VulkanTestFailure> {
    let inside = [200, 40, 40, 255];
    let rgba = RgbaImage::of_bytes(
        PixelExtent::new(4, 1)?,
        &[[0, 0, 0, 255], inside, inside, [255, 255, 255, 255]],
    );
    for filter in ImageFilter::ALL {
        let draw = ExternalDraw {
            color: srgb_encoded(ExternalAlpha::Premultiplied),
            crop: PixelRange {
                columns: 1..3,
                rows: 0..1,
            },
            source: PixelRect::from_edges(1.0, 0.0, 3.0, 1.0)?,
            filter,
            target: PixelExtent::new(4, 1)?,
        };
        let drawn = drawn_on_vulkan(&rgba.encoded(), &draw)?;
        let reference = drawn_on_reference(rgba.sampled()?, &draw)?;
        assert_like_reference(&drawn, &reference, CLEAR_AND_IMAGE_WRITES);
        let filled = drawn.pixel(0, 0);
        assert!(
            drawn.pixels().iter().all(|&pixel| pixel == filled),
            "{filter:?}: the crop of one colour drew pixels of another"
        );
    }
    Ok(())
}

#[test]
fn an_external_image_bound_for_one_frame_of_a_kept_render_target_is_unbound_in_the_next()
-> Result<(), VulkanTestFailure> {
    let rgba = premultiplied_rgba()?;
    let draw = whole_image_at_twice_its_size(
        rgba.extent,
        ImageFilter::Nearest,
        srgb_encoded(ExternalAlpha::Premultiplied),
    )?;
    let image = ExternalImageId::unique();
    let plan = external_plan(&image, &draw)?;
    let refusal = with_test_device(
        |TestDevice {
             device,
             queue,
             backend,
             reader,
             ..
         }| {
            let mut held =
                HeldTarget::new(device, queue, reader, draw.target, WORKING_OUTPUT, [0.0; 4])?;
            let refusal = (|| {
                held.draw(|target| {
                    (rgba.encoded().bound(target.device()))
                        .map(|bound| target.bind_external(image.clone(), bound))
                })??;
                drop(held.draw(|target| backend.execute_plan(&mut target.on(queue), &plan))??);
                queue.wait_until_idle()?;
                Ok(held
                    .draw(|target| backend.execute_plan(&mut target.on(queue), &plan))?
                    .err())
            })();
            held.retire(backend);
            refusal
        },
    )?;
    assert!(matches!(
        refusal,
        Some(DrawError::UnboundExternalImage(unbound)) if unbound == image
    ));
    Ok(())
}
