// SPDX-License-Identifier: GPL-3.0-only
use crate::uploaded_images::ImageKey;
use lavashell_draw::{FastHashBuilder, FramesInFlight};
use std::collections::HashMap;
use std::sync::Arc;

struct HeldImage<Image> {
    image: Arc<Image>,
    last_used: u64,
}

pub struct HeldImages<Image> {
    images: HashMap<ImageKey, HeldImage<Image>, FastHashBuilder>,
}

impl<Image> Default for HeldImages<Image> {
    fn default() -> Self {
        Self {
            images: HashMap::with_hasher(FastHashBuilder::new()),
        }
    }
}

impl<Image> HeldImages<Image> {
    #[must_use]
    pub fn image(&self, key: ImageKey) -> Option<Arc<Image>> {
        (self.images.get(&key)).map(|held| Arc::clone(&held.image))
    }

    pub fn commit_frame<'frame>(
        &mut self,
        frame: impl IntoIterator<Item = (&'frame ImageKey, &'frame Arc<Image>)>,
        progress: FramesInFlight,
    ) where
        Image: 'frame,
    {
        self.images.extend(frame.into_iter().map(|(&key, image)| {
            let held = HeldImage {
                image: Arc::clone(image),
                last_used: progress.drawing(),
            };
            (key, held)
        }));
        (self.images).retain(|_, held| progress.may_still_read(held.last_used));
    }
}
