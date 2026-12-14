// SPDX-License-Identifier: GPL-3.0-only
use crate::{
    Commands, Device, DeviceQueue, Error, ExportableImage, Image, ImageDescription, ImageState,
    LentRelease, PendingReturn, QueueFamily, RecordableImage, RecordedImage, Recording,
    RenderTarget, ResidentImage, Status, Submitted,
};
use ash::vk;
use std::sync::{Arc, Weak};

const RELEASED: ImageState = ImageState::new(vk::ImageLayout::GENERAL, QueueFamily::External);

pub struct PendingExternalRelease {
    submitted: Submitted,
    image: ExportableImage,
}

pub struct ExternalRelease {
    image: ExportableImage,
}

pub struct ImportedImage {
    image: Arc<Image>,
    exported_from: Weak<Image>,
}

pub struct HeldImage {
    lent: LentRelease,
    resident: Arc<ResidentImage>,
}

impl ExportableImage {
    pub fn release(
        self,
        queue: &mut DeviceQueue,
        mut recording: Recording,
    ) -> Result<PendingExternalRelease, Error> {
        recording.transition(&self, RELEASED)?;
        Ok(PendingExternalRelease {
            submitted: recording.finish()?.submit(queue)?,
            image: self,
        })
    }
}

impl PendingExternalRelease {
    pub fn status(&self, queue: &mut DeviceQueue) -> Result<Status, Error> {
        self.submitted.status(queue)
    }

    pub fn finish(self, queue: &mut DeviceQueue) -> Result<(ExternalRelease, Commands), Error> {
        let commands = queue.wait_for(self.submitted)?;
        Ok((ExternalRelease { image: self.image }, commands))
    }
}

impl ExternalRelease {
    #[must_use]
    pub fn description(&self) -> ImageDescription {
        self.image.description()
    }

    #[must_use]
    pub fn exported_from(&self) -> Weak<Image> {
        self.image.exported_from()
    }
}

impl ImportedImage {
    pub fn new(device: &Arc<Device>, release: &ExternalRelease) -> Result<Self, Error> {
        let image = Image::import(device, &release.image.export()?)?;
        Ok(Self {
            image,
            exported_from: release.exported_from(),
        })
    }

    #[must_use]
    pub fn device(&self) -> &Arc<Device> {
        self.image.device()
    }

    #[must_use]
    pub const fn image(&self) -> &Arc<Image> {
        &self.image
    }
}

impl RecordableImage for HeldImage {
    fn recorded_image(&self) -> RecordedImage<'_> {
        RecordedImage::of(self.resident.image())
    }
}

impl HeldImage {
    #[must_use]
    pub const fn resident(&self) -> &Arc<ResidentImage> {
        &self.resident
    }

    pub fn release(
        self,
        queue: &mut DeviceQueue,
        recording: Recording,
    ) -> Result<PendingReturn, (Box<Self>, Error)> {
        match self.submit_release(queue, recording) {
            Ok(submitted) => Ok(PendingReturn::new(submitted, self.lent)),
            Err(error) => Err((Box::new(self), error)),
        }
    }

    fn submit_release(
        &self,
        queue: &mut DeviceQueue,
        mut recording: Recording,
    ) -> Result<Submitted, Error> {
        self.leave_released(queue, &mut recording)?;
        recording.finish()?.submit(queue)
    }

    pub fn submit_as_render_target(
        self,
        queue: &mut DeviceQueue,
        mut recording: Recording,
        color_space: vk::ColorSpaceKHR,
    ) -> Result<(Submitted, RenderTarget), Error> {
        self.leave_released(queue, &mut recording)?;
        let recorded = recording.finish()?;
        let image = self.resident.image();
        recorded.submit_as_new_render_target(queue, image, RELEASED, color_space, Some(self.lent))
    }

    fn leave_released(&self, queue: &DeviceQueue, recording: &mut Recording) -> Result<(), Error> {
        if Arc::strong_count(&self.resident) > 1 {
            return Err(Error::HeldImageBound);
        }
        recording.leave_resident_in(queue, &self.resident, RELEASED)
    }
}

impl Recording {
    pub fn acquire(
        &mut self,
        image: &ImportedImage,
        lent: LentRelease,
        resting: vk::ImageLayout,
    ) -> Result<HeldImage, Error> {
        if !Weak::ptr_eq(&image.exported_from, &lent.release().exported_from()) {
            return Err(Error::ForeignRelease);
        }
        let resting = ImageState::new(resting, QueueFamily::Device);
        let resident = ResidentImage::found_in(Arc::clone(&image.image), resting, RELEASED);
        self.track_new_resident(&resident)?;
        self.transition(&image.image, resting)?;
        Ok(HeldImage {
            lent,
            resident: Arc::new(resident),
        })
    }

    pub fn reacquire(&mut self, release: ExternalRelease) -> Result<ExportableImage, Error> {
        self.track(release.image.recorded_image().image(), RELEASED)?;
        Ok(release.image)
    }
}
