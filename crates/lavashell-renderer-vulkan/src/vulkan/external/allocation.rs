// SPDX-License-Identifier: GPL-3.0-only
use crate::Error;
use ash::vk;
use lavashell_draw::{ColorPrimaries, ExternalAlpha, ExternalColor, SampledTransfer};
use lavashell_vulkan::{
    BoundExternalImage, Commands, Device, DeviceQueue, ExternalRelease, ExternalSampler,
    ExternalSampling, HeldImage, ImageView, ImportedImage, LentRelease, Recording, Submitted,
};
use std::cell::RefCell;
use std::sync::Arc;

const SCENE_FORMAT: vk::Format = vk::Format::R8G8B8A8_SRGB;

pub(crate) const SCENE_COLOR: ExternalColor = ExternalColor {
    primaries: ColorPrimaries::Srgb,
    transfer: SampledTransfer::Linear,
    alpha: ExternalAlpha::Undefined,
};

pub(super) struct Allocation {
    image: ImportedImage,
    view: Arc<ImageView>,
    sampler: Arc<ExternalSampler>,
    spare: RefCell<Vec<Commands>>,
}

impl Allocation {
    pub fn import(device: &Arc<Device>, release: &ExternalRelease) -> Result<Self, Error> {
        let description = release.description();
        if description.format != SCENE_FORMAT {
            return Err(Error::SceneFormat(description.format));
        }
        let image = ImportedImage::new(device, release).map_err(Error::ImportScene)?;
        let sampler =
            ExternalSampler::new(device, ExternalSampling::Rgba).map_err(Error::ImportScene)?;
        let view =
            (sampler.view(image.image())).map_err(|error| Error::ImportScene(error.into()))?;
        Ok(Self {
            image,
            view,
            sampler,
            spare: RefCell::new(Vec::new()),
        })
    }

    pub fn acquire(
        &self,
        queue: &mut DeviceQueue,
        lent: LentRelease,
    ) -> Result<(Submitted, HeldImage), Error> {
        let mut recording = self.recording().map_err(Error::AcquireScene)?;
        let held = (recording.acquire(&self.image, lent, vk::ImageLayout::GENERAL))
            .map_err(Error::AcquireScene)?;
        let submitted = (recording
            .finish()
            .and_then(|recorded| recorded.submit(queue)))
        .map_err(Error::AcquireScene)?;
        Ok((submitted, held))
    }

    pub fn bound(&self, held: &HeldImage) -> BoundExternalImage {
        BoundExternalImage::new(
            Arc::clone(held.resident()),
            Arc::clone(&self.view),
            Arc::clone(&self.sampler),
        )
    }

    pub fn recording(&self) -> Result<Recording, lavashell_vulkan::Error> {
        let spare = self.spare.borrow_mut().pop();
        spare
            .map_or_else(|| Commands::new(self.image.device()), Ok)
            .and_then(Commands::record)
    }

    pub fn returned(&self, commands: impl IntoIterator<Item = Commands>) {
        self.spare.borrow_mut().extend(commands);
    }
}
