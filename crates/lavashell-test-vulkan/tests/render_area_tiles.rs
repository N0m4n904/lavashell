// SPDX-License-Identifier: GPL-3.0-only
#![forbid(unsafe_code)]
use ash::vk;
use lavashell_test_vulkan::{TestDeviceError, open_test_device_reporting_render_area_tiles};
use lavashell_vulkan::{
    AttachmentLayout, AttachmentLoad, ColorAttachment, ColorFormat, Features, Framebuffer, Image,
    ImageDescription, ImageView, RenderPass,
};

#[derive(Debug, thiserror::Error)]
enum TilesTestFailure {
    #[error(transparent)]
    TestDevice(#[from] TestDeviceError),
    #[error(transparent)]
    Vulkan(#[from] lavashell_vulkan::Error),
    #[error(transparent)]
    View(#[from] lavashell_vulkan::ViewError),
    #[error("the validation layers reported {0:?}")]
    Reported(Vec<String>),
}

#[test]
fn a_device_reporting_render_area_tiles_aligns_render_areas_to_whole_tiles()
-> Result<(), TilesTestFailure> {
    let (device, _queue, messenger) =
        open_test_device_reporting_render_area_tiles::<32, 16>(Features::default())?;
    let extent = vk::Extent2D {
        width: 160,
        height: 120,
    };
    let description = ImageDescription {
        format: vk::Format::R8G8B8A8_UNORM,
        extent,
        usage: vk::ImageUsageFlags::COLOR_ATTACHMENT,
    };
    let image = Image::new(&device, &description)?;
    let pass = RenderPass::new(
        &device,
        ColorAttachment {
            format: ColorFormat::R8G8B8A8Unorm,
            load: AttachmentLoad::Clear,
            final_layout: AttachmentLayout::ColorAttachment,
        },
    )?;
    let framebuffer = Framebuffer::new(&pass, &ImageView::new(&image)?)?;
    let odd = vk::Rect2D {
        offset: vk::Offset2D { x: 13, y: 17 },
        extent: vk::Extent2D {
            width: 113,
            height: 79,
        },
    };
    let aligned = framebuffer.aligned_area(odd)?;
    for (start, length, inner_start, inner_length, tile, room) in [
        (
            aligned.offset.x,
            aligned.extent.width,
            13,
            113,
            32,
            extent.width,
        ),
        (
            aligned.offset.y,
            aligned.extent.height,
            17,
            79,
            16,
            extent.height,
        ),
    ] {
        let start = i64::from(start);
        let end = start + i64::from(length);
        let (tile, room) = (i64::from(tile), i64::from(room));
        assert!(start <= inner_start && inner_start + inner_length <= end);
        assert_eq!(start % tile, 0, "{aligned:?}");
        assert!(end % tile == 0 || end == room, "{aligned:?}");
    }
    let errors = messenger.errors();
    if errors.is_empty() {
        Ok(())
    } else {
        Err(TilesTestFailure::Reported(errors))
    }
}
