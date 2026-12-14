// SPDX-License-Identifier: GPL-3.0-only
#![forbid(unsafe_code)]
use ash::vk;
use lavashell_test_vulkan::{
    ExternalEncoding, ForeignProducer, ForeignProducerError, TestDeviceError, open_test_device,
    upload_external_image,
};
use lavashell_vulkan::{Device, Error, Features, ForeignMemory, ForeignSampling, ResidentImage};
use std::sync::Arc;

#[derive(Debug, thiserror::Error)]
enum ProducerTestFailure {
    #[error(transparent)]
    TestDevice(#[from] TestDeviceError),
    #[error(transparent)]
    Producer(#[from] ForeignProducerError),
    #[error(transparent)]
    Vulkan(#[from] Error),
    #[error("the operation succeeded where the test expects a refusal")]
    Accepted,
    #[error("the validation layers reported {0:?}")]
    Reported(Vec<String>),
}

const EXTENT: vk::Extent2D = vk::Extent2D {
    width: 2,
    height: 2,
};

const PRODUCED_USAGE: vk::ImageUsageFlags = vk::ImageUsageFlags::from_raw(
    vk::ImageUsageFlags::SAMPLED.as_raw() | vk::ImageUsageFlags::TRANSFER_DST.as_raw(),
);

const RED_TEXELS: [u8; 16] = [
    255, 0, 0, 255, 255, 0, 0, 255, 255, 0, 0, 255, 255, 0, 0, 255,
];

fn on_test_device(
    test: impl FnOnce(&Arc<Device>) -> Result<(), ProducerTestFailure>,
) -> Result<(), ProducerTestFailure> {
    let (device, _queue, messenger) = open_test_device(Features::default())?;
    test(&device)?;
    let errors = messenger.errors();
    if errors.is_empty() {
        Ok(())
    } else {
        Err(ProducerTestFailure::Reported(errors))
    }
}

#[test]
fn an_uploaded_image_imports_on_the_device_it_was_produced_for() -> Result<(), ProducerTestFailure>
{
    on_test_device(|device| {
        let bound = upload_external_image(device, ExternalEncoding::Rgba8, EXTENT, &[&RED_TEXELS])?;
        assert_eq!(bound.image().image().extent(), EXTENT);
        Ok(())
    })
}

#[test]
fn an_import_with_another_usage_than_the_produced_image_is_refused()
-> Result<(), ProducerTestFailure> {
    on_test_device(|device| {
        let mut producer = ForeignProducer::on_device_of(device)?;
        let memory = producer.produce(
            ExternalEncoding::Rgba8,
            EXTENT,
            PRODUCED_USAGE,
            &[&RED_TEXELS],
        )?;
        let importable = memory
            .description()
            .importable(ForeignSampling::ReportedFormat)?;
        let sampled_only = vk::ImageUsageFlags::SAMPLED;
        let imported = ResidentImage::import_foreign(
            device,
            &memory,
            &importable,
            sampled_only,
            vk::ImageLayout::SHADER_READ_ONLY_OPTIMAL,
        );
        match imported {
            Err(Error::ForeignImportRefused(usage)) => {
                assert_eq!(usage, sampled_only);
                Ok(())
            }
            Err(other) => Err(other.into()),
            Ok(_) => Err(ProducerTestFailure::Accepted),
        }
    })
}

#[test]
fn planes_of_another_size_than_the_encoding_needs_are_refused() -> Result<(), ProducerTestFailure> {
    on_test_device(|device| {
        let mut producer = ForeignProducer::on_device_of(device)?;
        let short = &RED_TEXELS[..12];
        let refused = producer.produce(ExternalEncoding::Rgba8, EXTENT, PRODUCED_USAGE, &[short]);
        assert!(matches!(
            refused,
            Err(ForeignProducerError::PlaneBytes {
                plane: 0,
                expected: Some(16),
                given: 12,
            })
        ));
        Ok(())
    })
}

#[test]
fn admits_import_admits_only_the_producing_device_with_the_produced_usage()
-> Result<(), ProducerTestFailure> {
    on_test_device(|device| {
        let mut producer = ForeignProducer::on_device_of(device)?;
        let memory = producer.produce(
            ExternalEncoding::Rgba8,
            EXTENT,
            PRODUCED_USAGE,
            &[&RED_TEXELS],
        )?;
        assert!(memory.admits_import(device, PRODUCED_USAGE));
        assert!(!memory.admits_import(device, vk::ImageUsageFlags::SAMPLED));
        assert!(!memory.admits_import(device, PRODUCED_USAGE | vk::ImageUsageFlags::TRANSFER_SRC));
        Ok(())
    })
}

#[test]
fn an_extent_without_texels_is_refused() -> Result<(), ProducerTestFailure> {
    on_test_device(|device| {
        let mut producer = ForeignProducer::on_device_of(device)?;
        for empty in [
            vk::Extent2D {
                width: 0,
                height: 2,
            },
            vk::Extent2D {
                width: 2,
                height: 0,
            },
        ] {
            let refused = producer.produce(ExternalEncoding::Rgba8, empty, PRODUCED_USAGE, &[]);
            assert!(matches!(
                refused,
                Err(ForeignProducerError::EmptyExtent(extent)) if extent == empty
            ));
        }
        Ok(())
    })
}

#[test]
fn a_usage_the_format_does_not_support_is_refused() -> Result<(), ProducerTestFailure> {
    on_test_device(|device| {
        let mut producer = ForeignProducer::on_device_of(device)?;
        let depth_usage = PRODUCED_USAGE | vk::ImageUsageFlags::DEPTH_STENCIL_ATTACHMENT;
        let refused =
            producer.produce(ExternalEncoding::Rgba8, EXTENT, depth_usage, &[&RED_TEXELS]);
        assert!(matches!(
            refused,
            Err(ForeignProducerError::UnsupportedImage {
                encoding: ExternalEncoding::Rgba8,
                usage,
            }) if usage == depth_usage
        ));
        Ok(())
    })
}

#[test]
fn an_extent_beyond_the_largest_supported_image_is_refused() -> Result<(), ProducerTestFailure> {
    on_test_device(|device| {
        let mut producer = ForeignProducer::on_device_of(device)?;
        let unbounded = vk::Extent2D {
            width: u32::MAX,
            height: 1,
        };
        let refused = producer.produce(ExternalEncoding::Rgba8, unbounded, PRODUCED_USAGE, &[]);
        assert!(matches!(
            refused,
            Err(ForeignProducerError::ExtentBeyondSupport { extent, maximum })
                if extent == unbounded && maximum.width < unbounded.width
        ));
        Ok(())
    })
}
