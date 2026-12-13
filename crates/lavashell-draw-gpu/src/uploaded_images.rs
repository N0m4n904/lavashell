// SPDX-License-Identifier: GPL-3.0-only
use crate::error::GpuDrawError;
use crate::held_images::HeldImages;
use lavashell_draw::{
    DrawError, FastHashBuilder, ImageHandle, ImageId, ImageSampling, PixelExtent, PixelRange,
};
use lavashell_draw_shaders::records::LevelConstants;
use std::collections::HashMap;
use std::sync::{Arc, Weak};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ImageLevels {
    Base,
    MipChain,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct ImageKey {
    pub id: ImageId,
    pub levels: ImageLevels,
}

#[derive(Clone, Debug, PartialEq)]
pub struct ImageUse {
    pub key: ImageKey,
    pub handle: ImageHandle,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LevelPlace {
    pub left: u32,
    pub top: u32,
    pub extent: PixelExtent,
}

struct ImageUpload<Image, Levels> {
    key: ImageKey,
    image: Arc<Image>,
    levels: Option<Levels>,
}

pub struct UploadedImages<Image> {
    shared: HashMap<ImageKey, Weak<Image>, FastHashBuilder>,
}

pub struct FrameImages<Image, Levels> {
    images: HashMap<ImageKey, Arc<Image>, FastHashBuilder>,
    uploads: Vec<ImageUpload<Image, Levels>>,
}

impl ImageLevels {
    #[must_use]
    pub const fn of(sampling: ImageSampling) -> Self {
        match sampling {
            ImageSampling::Nearest | ImageSampling::Linear => Self::Base,
            ImageSampling::Mipmapped => Self::MipChain,
        }
    }

    pub fn places(self, base: PixelExtent) -> Result<Vec<LevelPlace>, DrawError> {
        let mut places = vec![LevelPlace {
            left: 0,
            top: 0,
            extent: base,
        }];
        let mut left = 0;
        while let (Self::MipChain, Some(halved)) =
            (self, places.last().and_then(|place| place.extent.halved()))
        {
            let extent = halved?;
            places.push(LevelPlace {
                left,
                top: base.height(),
                extent,
            });
            left += extent.width();
        }
        Ok(places)
    }
}

impl LevelPlace {
    #[must_use]
    pub const fn range(self) -> PixelRange {
        PixelRange {
            columns: self.left..self.left + self.extent.width(),
            rows: self.top..self.top + self.extent.height(),
        }
    }

    #[must_use]
    pub const fn constants_into(self, destination: Self) -> LevelConstants {
        LevelConstants {
            source_offset: [self.left, self.top],
            source_size: [self.extent.width(), self.extent.height()],
            destination_offset: [destination.left, destination.top],
            destination_size: [destination.extent.width(), destination.extent.height()],
        }
    }
}

impl<Image> Default for UploadedImages<Image> {
    fn default() -> Self {
        Self {
            shared: HashMap::with_hasher(FastHashBuilder::new()),
        }
    }
}

impl<Image> UploadedImages<Image> {
    pub fn prepare<Levels, Failure>(
        &mut self,
        held: &HeldImages<Image>,
        uses: &[ImageUse],
        mut upload: impl FnMut(&ImageUse) -> Result<(Image, Option<Levels>), Failure>,
    ) -> Result<FrameImages<Image, Levels>, Failure> {
        self.shared.retain(|_, image| image.strong_count() > 0);
        let mut frame = FrameImages {
            images: HashMap::with_hasher(*self.shared.hasher()),
            uploads: Vec::new(),
        };
        for image_use in uses {
            let key = image_use.key;
            if frame.images.contains_key(&key) {
                continue;
            }
            let known = (held.image(key)).or_else(|| self.shared.get(&key).and_then(Weak::upgrade));
            let image = if let Some(known) = known {
                known
            } else {
                let (image, levels) = upload(image_use)?;
                let image = Arc::new(image);
                frame.uploads.push(ImageUpload {
                    key,
                    image: Arc::clone(&image),
                    levels,
                });
                image
            };
            frame.images.extend([(key, image)]);
        }
        Ok(frame)
    }

    pub fn publish<Levels>(&mut self, frame: &FrameImages<Image, Levels>) {
        (self.shared).extend(
            (frame.uploads.iter()).map(|upload| (upload.key, Arc::downgrade(&upload.image))),
        );
    }
}

impl<Image, Levels> FrameImages<Image, Levels> {
    pub fn images(&self) -> impl Iterator<Item = (&ImageKey, &Arc<Image>)> {
        self.images.iter()
    }

    pub fn image(&self, key: ImageKey) -> Result<&Arc<Image>, GpuDrawError> {
        (self.images.get(&key)).ok_or(GpuDrawError::ImageNotHeld { image: key.id })
    }

    pub fn generations(&self) -> impl Iterator<Item = (&Arc<Image>, &Levels)> {
        (self.uploads.iter()).filter_map(|upload| Some((&upload.image, upload.levels.as_ref()?)))
    }
}

#[cfg(test)]
mod tests;
