// SPDX-License-Identifier: GPL-3.0-only
use crate::error::ReadbackError;
use ash::vk;
use lavashell_enum_values::FlagSet;
use lavashell_vulkan::{
    Buffer, BufferDescription, BufferMemoryKind, BufferUse, BufferUses, ColorFormat, Commands,
    CopyExtent, CopyRegion, Device, DeviceQueue, Error, ExternalRelease, Image, ImageDescription,
    ImageState, ImportedImage, KeepAlive, QueueFamily, RecordableImage, Recording, ReleaseLender,
};
use std::num::{NonZeroU32, NonZeroU64};
use std::sync::Arc;
use std::sync::atomic::{self, Ordering};

pub(crate) const RELEASED: ImageState =
    ImageState::new(vk::ImageLayout::GENERAL, QueueFamily::External);

const READABLE_USAGE: vk::ImageUsageFlags = vk::ImageUsageFlags::from_raw(
    vk::ImageUsageFlags::TRANSFER_SRC.as_raw() | vk::ImageUsageFlags::TRANSFER_DST.as_raw(),
);

pub(crate) struct DroppedOnReturn;

impl ReleaseLender for DroppedOnReturn {
    fn take_back(&self, release: ExternalRelease) {
        drop(release);
    }
}

pub enum ImageContents {
    Discarded,
    Cleared([f32; 4]),
    Uploaded(Vec<u8>),
}

pub struct ReadableImageRequest {
    pub format: ColorFormat,
    pub extent: vk::Extent2D,
    pub usage: vk::ImageUsageFlags,
    pub contents: ImageContents,
}

pub(crate) struct ReadableImage {
    reader_handle: vk::Image,
    reader_device: Arc<Device>,
    _reader_image: KeepAlive,
    imported: ImportedImage,
    format: ColorFormat,
    region: CopyRegion,
}

impl ReadableImage {
    pub(crate) fn new(
        reader: &Arc<Device>,
        reader_queue: &mut DeviceQueue,
        consumer: &Arc<Device>,
        request: &ReadableImageRequest,
    ) -> Result<(Self, ExternalRelease), ReadbackError> {
        let missing = READABLE_USAGE & !request.usage;
        if !missing.is_empty() {
            return Err(ReadbackError::Usage { missing });
        }
        let region = whole_region(request.extent)?;
        let description = ImageDescription {
            format: request.format.format(),
            extent: request.extent,
            usage: request.usage,
        };
        let exportable =
            Image::exportable(reader, &description).map_err(ReadbackError::CreateImage)?;
        let (reader_handle, reader_image) = (exportable.handle(), exportable.keep_alive());
        let (release, _idle_commands): (ExternalRelease, Commands) = Commands::new(reader)
            .and_then(Commands::record)
            .and_then(|mut recording| {
                recording.discard(&exportable, vk::ImageLayout::GENERAL)?;
                exportable
                    .release(reader_queue, recording)?
                    .finish(reader_queue)
            })
            .map_err(ReadbackError::ReleaseFromReader)?;
        let imported =
            ImportedImage::new(consumer, &release).map_err(ReadbackError::ImportImage)?;
        let readable = Self {
            reader_handle,
            reader_device: Arc::clone(reader),
            _reader_image: reader_image,
            imported,
            format: request.format,
            region,
        };
        Ok((readable, release))
    }

    pub(crate) fn image(&self) -> &Arc<Image> {
        self.imported.image()
    }

    pub(crate) const fn imported(&self) -> &ImportedImage {
        &self.imported
    }

    pub(crate) fn consumer(&self) -> &Arc<Device> {
        self.imported.device()
    }

    pub(crate) const fn reader_handle(&self) -> vk::Image {
        self.reader_handle
    }

    pub(crate) fn is_held_elsewhere(&self) -> bool {
        let held_elsewhere = Arc::strong_count(self.image()) > 1;
        atomic::fence(Ordering::Acquire);
        held_elsewhere
    }

    pub(crate) fn is_read_by(&self, reader: &Arc<Device>) -> bool {
        Arc::ptr_eq(&self.reader_device, reader)
    }

    pub(crate) const fn format(&self) -> ColorFormat {
        self.format
    }

    pub(crate) fn extent(&self) -> vk::Extent2D {
        self.image().extent()
    }

    pub(crate) fn byte_size(&self) -> vk::DeviceSize {
        let extent = self.extent();
        u64::from(self.format.texel_bytes()) * u64::from(extent.width) * u64::from(extent.height)
    }

    pub(crate) fn record_contents(
        &self,
        consumer_queue: &mut DeviceQueue,
        recording: &mut Recording,
        image: &impl RecordableImage,
        contents: &ImageContents,
    ) -> Result<(), ReadbackError> {
        match contents {
            ImageContents::Discarded => Ok(()),
            ImageContents::Cleared(color) => recording
                .clear(image, vk::ClearColorValue { float32: *color })
                .map_err(ReadbackError::Fill),
            ImageContents::Uploaded(bytes) => {
                let staged = self.staged(consumer_queue, bytes)?;
                (recording.copy_buffer_to_image(&staged, image, self.region))
                    .map_err(ReadbackError::Fill)
            }
        }
    }

    fn staged(
        &self,
        consumer_queue: &mut DeviceQueue,
        bytes: &[u8],
    ) -> Result<Arc<Buffer>, ReadbackError> {
        let expected = self.byte_size();
        let length = NonZeroU64::new(expected)
            .filter(|size| u64::try_from(bytes.len()).is_ok_and(|found| found == size.get()))
            .ok_or(ReadbackError::UploadLength {
                expected,
                found: bytes.len(),
            })?;
        let description = BufferDescription {
            size: length,
            uses: BufferUses::new([BufferUse::TransferSource]),
            memory: BufferMemoryKind::HostUpload,
        };
        let staged = Buffer::new(self.consumer(), description)
            .and_then(|staged| staged.write(consumer_queue, 0, bytes).map(|()| staged))
            .map_err(|failure| ReadbackError::Fill(Error::from(failure)))?;
        Ok(staged)
    }
}

fn whole_region(extent: vk::Extent2D) -> Result<CopyRegion, ReadbackError> {
    let empty = ReadbackError::EmptyExtent {
        width: extent.width,
        height: extent.height,
    };
    match (
        NonZeroU32::new(extent.width),
        NonZeroU32::new(extent.height),
    ) {
        (Some(width), Some(height)) => Ok(CopyRegion {
            x: 0,
            y: 0,
            extent: CopyExtent { width, height },
        }),
        (None, _) | (_, None) => Err(empty),
    }
}
