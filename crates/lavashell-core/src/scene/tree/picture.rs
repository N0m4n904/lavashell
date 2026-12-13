// SPDX-License-Identifier: GPL-3.0-only
use super::ContentGeneration;
use crate::geometry::{PixelSize, Rect, Size};
use crate::image::{Image, ImageFit, StreamImage};

#[derive(Clone, Debug)]
pub struct FittedImage<T> {
    generation: ContentGeneration,
    image: T,
    destination: Rect,
    frame: Rect,
}

pub type ImageLeaf = FittedImage<Image>;

pub type StreamLeaf = FittedImage<StreamImage>;

impl ImageLeaf {
    #[must_use]
    pub fn fitted(image: Image, destination: Rect, fit: ImageFit, viewport: Size) -> Self {
        let (width, height) = image.dimensions();
        let pixels = PixelSize::new(width, height);
        FittedImage::new(image, pixels, destination, fit, viewport)
    }
}

impl StreamLeaf {
    #[must_use]
    pub fn fitted(image: StreamImage, destination: Rect, fit: ImageFit, viewport: Size) -> Self {
        let pixels = image.size;
        FittedImage::new(image, pixels, destination, fit, viewport)
    }
}

impl<T: PartialEq> FittedImage<T> {
    fn new(image: T, pixels: PixelSize, destination: Rect, fit: ImageFit, viewport: Size) -> Self {
        Self {
            generation: ContentGeneration::new(),
            frame: fit.resolve(pixels, destination.size(), viewport),
            image,
            destination,
        }
    }

    #[must_use]
    pub const fn generation(&self) -> &ContentGeneration {
        &self.generation
    }

    #[must_use]
    pub fn image(&self) -> &T {
        &self.image
    }

    #[must_use]
    pub fn destination(&self) -> Rect {
        self.destination
    }

    #[must_use]
    pub fn frame(&self) -> Rect {
        self.frame
    }

    #[must_use]
    pub fn shows_same(&self, other: &Self) -> bool {
        self.image == other.image
            && self.destination == other.destination
            && self.frame == other.frame
    }
}
