// SPDX-License-Identifier: GPL-3.0-only
use super::*;
use crate::VulkanRenderer;
use crate::test_error::TestError;
use crate::vulkan::HeadlessPresentation;
use crate::vulkan::tests::description;
use lavashell_draw::{
    BackdropBlur, BlurEdgeMode, FramePlanner, FrameSession, LeafDraft, Paint, PixelExtent,
    PixelRect, PositiveScalar, RoundedRect, WorkingColor,
};
use lavashell_test_vulkan_readback::{
    ImageContents, ReadableHostImage, ReadableImageRequest, Reader,
};
use lavashell_vulkan::{ColorFormat, ImageDescription};

const RED: [u8; 4] = [255, 0, 0, 255];
const GREEN: [u8; 4] = [0, 255, 0, 255];
const GPU_CODE_STEPS_FROM_THE_REFERENCE: u8 = 1;

fn registered() -> Store {
    let mut registered = Store::default();
    lavashell_draw_vulkan::register::register(&mut registered);
    registered
}

fn renderer() -> Result<VulkanRenderer, TestError> {
    let presentation = HeadlessPresentation::without_surfaces();
    Ok(VulkanRenderer::new(&presentation, &registered())?)
}

fn embedded(device: &Arc<Device>) -> Result<EmbeddedVulkanRenderer, TestError> {
    Ok(EmbeddedVulkanRenderer::new(device, &registered())?)
}

const HOST_FORMAT: ColorFormat = ColorFormat::R8G8B8A8Unorm;

fn host_image_request(contents: ImageContents) -> ReadableImageRequest {
    let ImageDescription { extent, usage, .. } = description(HOST_FORMAT.format());
    ReadableImageRequest {
        format: HOST_FORMAT,
        extent,
        usage,
        contents,
    }
}

fn host_extent() -> vk::Extent2D {
    description(HOST_FORMAT.format()).extent
}

fn pixel_extent(extent: vk::Extent2D) -> Result<PixelExtent, TestError> {
    Ok(PixelExtent::new(extent.width, extent.height)?)
}

fn filled_with(pixel_in_column: impl Fn(u32) -> [u8; 4]) -> Result<ImageContents, TestError> {
    let pixels = pixel_extent(host_extent())?.pixels();
    Ok(ImageContents::Uploaded(
        pixels.flat_map(|(x, _)| pixel_in_column(x)).collect(),
    ))
}

fn planned(
    extent: vk::Extent2D,
    build: impl FnOnce(&mut LeafDraft),
) -> Result<ExecutionPlan, TestError> {
    planned_on_clear(WorkingColor::TRANSPARENT, extent, build)
}

fn planned_on_clear(
    clear: WorkingColor,
    extent: vk::Extent2D,
    build: impl FnOnce(&mut LeafDraft),
) -> Result<ExecutionPlan, TestError> {
    let mut session = FrameSession::default();
    let mut draft = session.begin(pixel_extent(extent)?);
    draft.clear(clear);
    draft.draw(build);
    Ok(FramePlanner::default().plan(draft.finish_borrowed())?)
}

fn whole(extent: vk::Extent2D) -> Result<RoundedRect, TestError> {
    Ok(RoundedRect::sharp(PixelRect::from_extent(pixel_extent(
        extent,
    )?)))
}

fn left_of(column: u32, extent: vk::Extent2D) -> Result<RoundedRect, TestError> {
    let (right, bottom) = (f64::from(column), f64::from(extent.height));
    Ok(RoundedRect::sharp(PixelRect::from_edges(
        0.0, 0.0, right, bottom,
    )?))
}

fn working(color: [u8; 4]) -> WorkingColor {
    let [red, green, blue, alpha] = color;
    WorkingColor::from_srgb_u8(red, green, blue, alpha)
}

fn solid(color: [u8; 4]) -> Paint {
    Paint::solid(working(color))
}

struct HostPixels {
    texels: Vec<[u8; 4]>,
    extent: PixelExtent,
}

impl HostPixels {
    fn at(&self, x: u32, y: u32) -> Result<[u8; 4], TestError> {
        (self.texels.get(self.extent.pixel_index(x, y)).copied())
            .ok_or(TestError::Missing("a pixel of the host image"))
    }
}

struct HostDrawing {
    embedded: EmbeddedVulkanRenderer,
    reader: Reader,
}

impl HostDrawing {
    fn new(device: &Arc<Device>) -> Result<Self, TestError> {
        Ok(Self {
            embedded: embedded(device)?,
            reader: Reader::new(device)?,
        })
    }

    fn host_image(
        &mut self,
        device: &Arc<Device>,
        queue: &mut DeviceQueue,
        contents: ImageContents,
    ) -> Result<ReadableHostImage, TestError> {
        Ok(self
            .reader
            .host_image(device, queue, &host_image_request(contents))?)
    }

    fn drawn_pixels(
        self,
        queue: &mut DeviceQueue,
        mut readable: ReadableHostImage,
        plan: &ExecutionPlan,
    ) -> Result<HostPixels, TestError> {
        let Self {
            mut embedded,
            mut reader,
        } = self;
        let color_space = vk::ColorSpaceKHR::SRGB_NONLINEAR;
        let completed = readable.draw(|host| {
            embedded.draw(queue, host, color_space, std::num::NonZeroUsize::MIN, plan)
        })??;
        assert!(completed.metrics.pass_count > 0);
        drop(embedded);
        let bytes = reader.read_host_image(&readable, queue)?;
        let (texels, _partial_texel) = bytes.as_chunks::<4>();
        Ok(HostPixels {
            texels: texels.to_vec(),
            extent: pixel_extent(readable.extent())?,
        })
    }
}

fn pixels_unlike(
    pixels: &HostPixels,
    expected_in_column: impl Fn(u32) -> [u8; 4],
) -> Result<Vec<(u32, u32)>, TestError> {
    let mut unlike = Vec::new();
    for (x, y) in pixels.extent.pixels() {
        let drawn = pixels.at(x, y)?;
        if (drawn.into_iter().zip(expected_in_column(x)))
            .any(|(drawn, expected)| drawn.abs_diff(expected) > GPU_CODE_STEPS_FROM_THE_REFERENCE)
        {
            unlike.push((x, y));
        }
    }
    Ok(unlike)
}

#[test]
fn a_frame_drawn_into_a_host_image_through_the_registered_backend_covers_the_image_in_its_color()
-> Result<(), TestError> {
    let mut gpu = renderer()?;
    let device = Arc::clone(gpu.device());
    let mut drawing = HostDrawing::new(&device)?;
    let readable = drawing.host_image(&device, gpu.queue_mut()?, ImageContents::Discarded)?;
    let extent = readable.extent();
    let covered = whole(extent)?;
    let plan = planned(extent, |leaf| leaf.fill_rounded_rect(covered, solid(GREEN)))?;
    let pixels = drawing.drawn_pixels(gpu.queue_mut()?, readable, &plan)?;
    assert_eq!(pixels_unlike(&pixels, |_| GREEN)?, []);
    Ok(())
}

#[test]
fn an_overlay_over_a_filled_host_image_keeps_the_host_pixels_where_nothing_draws()
-> Result<(), TestError> {
    let mut gpu = renderer()?;
    let device = Arc::clone(gpu.device());
    let mut drawing = HostDrawing::new(&device)?;
    let readable = drawing.host_image(&device, gpu.queue_mut()?, filled_with(|_| GREEN)?)?;
    let extent = readable.extent();
    let middle = extent.width / 2;
    let left = left_of(middle, extent)?;
    let plan = planned(extent, |leaf| leaf.fill_rounded_rect(left, solid(RED)))?;
    let pixels = drawing.drawn_pixels(gpu.queue_mut()?, readable, &plan)?;
    let expected = |x| if x < middle { RED } else { GREEN };
    assert_eq!(pixels_unlike(&pixels, expected)?, []);
    Ok(())
}

#[test]
fn an_opaque_clear_over_a_filled_host_image_covers_the_host_pixels() -> Result<(), TestError> {
    let mut gpu = renderer()?;
    let device = Arc::clone(gpu.device());
    let mut drawing = HostDrawing::new(&device)?;
    let readable = drawing.host_image(&device, gpu.queue_mut()?, filled_with(|_| GREEN)?)?;
    let extent = readable.extent();
    let plan = planned_on_clear(working(RED), extent, |_| {})?;
    let pixels = drawing.drawn_pixels(gpu.queue_mut()?, readable, &plan)?;
    assert_eq!(pixels_unlike(&pixels, |_| RED)?, []);
    Ok(())
}

#[test]
fn a_backdrop_blur_over_a_filled_host_image_mixes_the_host_pixels_across_their_edge()
-> Result<(), TestError> {
    let mut gpu = renderer()?;
    let device = Arc::clone(gpu.device());
    let mut drawing = HostDrawing::new(&device)?;
    let middle = host_extent().width / 2;
    let filled = filled_with(|x| if x < middle { RED } else { GREEN })?;
    let readable = drawing.host_image(&device, gpu.queue_mut()?, filled)?;
    let extent = readable.extent();
    let blur = BackdropBlur {
        region: whole(extent)?,
        sigma: PositiveScalar::new(1.5)?,
        edge_mode: BlurEdgeMode::Clamp,
        tint: None,
    };
    let plan = planned(extent, |leaf| leaf.backdrop_blur(blur))?;
    let pixels = drawing.drawn_pixels(gpu.queue_mut()?, readable, &plan)?;
    for y in 0..extent.height {
        for x in [middle - 1, middle] {
            let [red, green, ..] = pixels.at(x, y)?;
            assert!(
                red > 0 && green > 0,
                "({x}, {y}) holds red {red} and green {green}"
            );
        }
    }
    Ok(())
}
