// SPDX-License-Identifier: GPL-3.0-only
use crate::DrawError;
use crate::color::WorkingPixel;
use crate::external_color::ExternalColor;
use crate::geometry::{AffineTransform, PixelExtent, PixelRange, PixelRect};
use crate::image::WorkingImage;
use lavashell_enum_values::enum_with_values;
pub use lavashell_ids::ExternalImageId;
use std::hash::{Hash, Hasher};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Weak};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct ImageId(u64);

static NEXT_IMAGE: AtomicU64 = AtomicU64::new(0);

#[derive(Clone, Debug)]
pub struct ImageHandle {
    id: ImageId,
    pixels: Arc<WorkingImage>,
}

impl ImageHandle {
    #[must_use]
    pub fn new(pixels: Arc<WorkingImage>) -> Option<Self> {
        (NEXT_IMAGE.try_update(Ordering::Relaxed, Ordering::Relaxed, |id| id.checked_add(1)))
            .ok()
            .map(|id| Self {
                id: ImageId(id),
                pixels,
            })
    }

    #[must_use]
    pub const fn id(&self) -> ImageId {
        self.id
    }

    #[must_use]
    pub fn pixels(&self) -> &WorkingImage {
        &self.pixels
    }

    #[must_use]
    pub fn downgrade(&self) -> WeakImageHandle {
        WeakImageHandle {
            id: self.id,
            pixels: Arc::downgrade(&self.pixels),
        }
    }
}

#[derive(Clone, Debug)]
pub struct WeakImageHandle {
    id: ImageId,
    pixels: Weak<WorkingImage>,
}

impl WeakImageHandle {
    #[must_use]
    pub fn upgrade(&self) -> Option<ImageHandle> {
        self.pixels.upgrade().map(|pixels| ImageHandle {
            id: self.id,
            pixels,
        })
    }

    #[must_use]
    pub fn is_alive(&self) -> bool {
        self.pixels.strong_count() > 0
    }
}

impl PartialEq for ImageHandle {
    fn eq(&self, other: &Self) -> bool {
        self.id == other.id
    }
}

impl Eq for ImageHandle {}

impl Hash for ImageHandle {
    fn hash<H: Hasher>(&self, state: &mut H) {
        self.id.hash(state);
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum ImageSource {
    Decoded {
        image: ImageHandle,
        sampling: ImageSampling,
    },
    External {
        image: ExternalImageId,
        crop: PixelRange,
        color: ExternalColor,
        filter: ImageFilter,
    },
}

enum_with_values! {
    #[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
    pub enum ImageSampling {
        Nearest,
        Linear,
        Mipmapped,
    }

    pub const ALL;
}

enum_with_values! {
    #[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
    pub enum ImageFilter {
        Nearest,
        Linear,
    }

    pub const ALL;
}

impl ImageFilter {
    #[must_use]
    pub const fn sampling(self) -> ImageSampling {
        match self {
            Self::Nearest => ImageSampling::Nearest,
            Self::Linear => ImageSampling::Linear,
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct ImageBrush {
    pub image: ImageSource,
    pub source: PixelRect,
    pub destination: PixelRect,
}

impl ImageSource {
    #[must_use]
    pub fn readable(&self, extent: PixelExtent) -> PixelRange {
        match self {
            Self::Decoded { .. } => extent.pixel_range(),
            Self::External { crop, .. } => crop.clone(),
        }
    }

    #[must_use]
    pub const fn sampling(&self) -> ImageSampling {
        match self {
            Self::Decoded { sampling, .. } => *sampling,
            Self::External { filter, .. } => filter.sampling(),
        }
    }
}

impl ImageBrush {
    pub fn image_from(&self, paint_from: AffineTransform) -> Result<AffineTransform, DrawError> {
        let (source, destination) = (self.source, self.destination);
        let [scale_x, scale_y] = [
            source.width() / destination.width(),
            source.height() / destination.height(),
        ];
        let image_from_paint = AffineTransform::new([
            scale_x,
            0.0,
            0.0,
            scale_y,
            source.min_x() - destination.min_x() * scale_x,
            source.min_y() - destination.min_y() * scale_y,
        ])?;
        image_from_paint.concat(paint_from)
    }
}

#[must_use]
pub fn mip_level_of_detail(image_from_device: AffineTransform) -> f64 {
    let [u_row, v_row] = image_from_device.linear();
    let step_along = |axis: usize| libm::hypot(u_row[axis], v_row[axis]);
    libm::log2(f64::max(step_along(0), step_along(1)))
}

impl PixelExtent {
    #[must_use]
    pub fn halved(self) -> Option<Result<Self, DrawError>> {
        let half = |side: u32| (side / 2).max(1);
        (self.width() > 1 || self.height() > 1)
            .then(|| Self::new(half(self.width()), half(self.height())))
    }
}

impl WorkingImage {
    #[must_use]
    pub fn halved(&self) -> Option<Result<Self, DrawError>> {
        let extent = self.extent();
        Some(extent.halved()?.and_then(|halved| {
            let pixels: Vec<WorkingPixel> = (0..halved.height())
                .flat_map(|y| (0..halved.width()).map(move |x| (x, y)))
                .map(|(x, y)| {
                    let columns = footprint(x, extent.width(), halved.width());
                    (footprint(y, extent.height(), halved.height()))
                        .flat_map(|(row, down)| {
                            (columns.clone()).map(move |(column, across)| {
                                self.pixel(column, row) * (across * down)
                            })
                        })
                        .fold(WorkingPixel::TRANSPARENT, |sum, part| sum + part)
                })
                .collect();
            Self::from_pixels(halved, pixels)
        }))
    }
}

fn footprint(texel: u32, side: u32, halved: u32) -> impl Iterator<Item = (u32, f64)> + Clone {
    let (start, end) = (texel * side, (texel + 1) * side);
    (start / halved..end.div_ceil(halved)).map(move |source| {
        let covered = end.min((source + 1) * halved) - start.max(source * halved);
        (source, f64::from(covered) / f64::from(side))
    })
}

#[cfg(test)]
mod tests;
