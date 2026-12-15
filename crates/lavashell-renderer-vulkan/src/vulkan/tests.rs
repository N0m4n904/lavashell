// SPDX-License-Identifier: GPL-3.0-only
use super::*;
use crate::test_error::TestError;
use lavashell_actor::ConsistentCell;
use lavashell_vulkan::{
    Commands, DeviceFeatureRequests, ExportableImage, ExternalRelease, ImageDescription,
    PhysicalDevice, Presentation, Recording, ReleaseLender, RequestableFeature,
};
use std::time::Duration;

const SURFACE: PixelSize = PixelSize {
    width: 8,
    height: 8,
};

const USAGE: vk::ImageUsageFlags = vk::ImageUsageFlags::from_raw(
    vk::ImageUsageFlags::COLOR_ATTACHMENT.as_raw()
        | vk::ImageUsageFlags::SAMPLED.as_raw()
        | vk::ImageUsageFlags::TRANSFER_SRC.as_raw()
        | vk::ImageUsageFlags::TRANSFER_DST.as_raw(),
);

pub(super) fn description(format: vk::Format) -> ImageDescription {
    let PixelSize { width, height } = SURFACE;
    ImageDescription {
        format,
        extent: vk::Extent2D { width, height },
        usage: USAGE,
    }
}

#[derive(Default)]
pub(super) struct TestLease {
    releases: ConsistentCell<Vec<ExternalRelease>>,
}

impl ReleaseLender for TestLease {
    fn take_back(&self, release: ExternalRelease) {
        self.releases.update(|releases| releases.push(release));
    }
}

impl TestLease {
    pub fn handed_back(&self) -> Option<ExternalRelease> {
        let mut release = None;
        self.releases.update(|releases| release = releases.pop());
        release
    }

    pub fn handed_back_count(&self) -> usize {
        let mut count = 0;
        self.releases.update(|releases| count = releases.len());
        count
    }

    pub fn returned(&self, producer: &mut VulkanRenderer) -> Result<ExportableImage, TestError> {
        let release = (self.handed_back()).ok_or(TestError::Missing("handed back scene image"))?;
        let mut recording = Commands::new(producer.device())?.record()?;
        let image = recording.reacquire(release)?;
        let submitted = recording.finish()?.submit(producer.queue_mut()?)?;
        drop(producer.queue_mut()?.wait_for(submitted)?);
        Ok(image)
    }
}

pub(super) fn cleared_red(image: &ExportableImage) -> Result<Recording, TestError> {
    let mut recording = Commands::new(image.device())?.record()?;
    recording.discard(image, vk::ImageLayout::TRANSFER_DST_OPTIMAL)?;
    let red = vk::ClearColorValue {
        float32: [1.0, 0.0, 0.0, 1.0],
    };
    recording.clear(image, red)?;
    Ok(recording)
}

#[test]
fn a_device_without_display_timing_presents_a_timed_frame_at_once() -> Result<(), TestError> {
    let gpu = VulkanRenderer::headless()?;
    assert!(!gpu.supports_presentation_time());
    let requested = Some(Duration::from_nanos(1));
    assert!(gpu.presentation_time(requested)?.is_none());
    Ok(())
}

struct WindowlessPresentation;

impl PresentationBackend for WindowlessPresentation {
    fn surface_extension(&self) -> Option<&'static std::ffi::CStr> {
        None
    }

    fn supports(
        &self,
        _: &PhysicalDevice<'_>,
        _: u32,
    ) -> Result<Presentation, lavashell_vulkan::Error> {
        Ok(Presentation::Supported)
    }

    fn transform(&self) -> Option<vk::SurfaceTransformFlagsKHR> {
        None
    }
}

#[test]
fn the_presenter_creates_its_device_with_the_registered_features_that_the_device_supports()
-> Result<(), TestError> {
    let instance = Instance::create(&InstanceRequest {
        api_version: vk::API_VERSION_1_1,
        extensions: &[],
    })
    .map_err(Error::Instance)?;
    let mut registered = Store::default();
    registered.layer(|requests: &mut DeviceFeatureRequests| {
        requests.request(RequestableFeature::DualSourceBlending);
        requests.request(RequestableFeature::RobustBufferAccess);
    });
    let (device, queue) = create_device(&instance, &WindowlessPresentation, &registered, None)?;
    let offered = device.physical_device().features();
    let enabled = Features::new([
        DeviceFeature::DualSourceBlending,
        DeviceFeature::RobustBufferAccess,
    ]);
    assert_eq!(device.features(), enabled.intersection(offered));
    queue.retire_device();
    Ok(())
}
