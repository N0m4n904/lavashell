// SPDX-License-Identifier: GPL-3.0-only
use super::Recording;
use crate::device_queue::retirement::QueueUpdate;
use crate::{Device, DeviceQueue, Error, Image, ImageDescription, ImageState, QueueFamily};
use ash::vk;
use lavashell_ids::UniqueId;
use std::sync::Arc;

pub(crate) const FOREIGN: ImageState =
    ImageState::new(vk::ImageLayout::GENERAL, QueueFamily::Foreign);
const UNWRITTEN: ImageState = ImageState::new(vk::ImageLayout::UNDEFINED, QueueFamily::Device);

struct ResidentToken {
    id: UniqueId,
    device: Arc<Device>,
}

impl Drop for ResidentToken {
    fn drop(&mut self) {
        self.device
            .send_update(QueueUpdate::DropResident(self.id.clone()));
    }
}

pub struct ResidentImage {
    token: Arc<ResidentToken>,
    image: Arc<Image>,
    resting: ImageState,
    initial: ImageState,
    cleared_to: Option<vk::ClearColorValue>,
}

pub(super) struct TrackedResident {
    image: Arc<Image>,
    token: Arc<ResidentToken>,
    initial: ImageState,
    assumed: ImageState,
    leaves_in: ImageState,
}

pub(crate) struct Settled {
    token: Arc<ResidentToken>,
    initial: ImageState,
    assumed: ImageState,
    state: ImageState,
}

impl ResidentImage {
    pub fn new(
        device: &Arc<Device>,
        description: &ImageDescription,
        resting: vk::ImageLayout,
    ) -> Result<Self, Error> {
        let image = Image::new(device, description)?;
        Ok(Self::found_in(
            image,
            ImageState::new(resting, QueueFamily::Device),
            UNWRITTEN,
        ))
    }

    pub fn cleared(
        device: &Arc<Device>,
        description: &ImageDescription,
        resting: vk::ImageLayout,
        color: vk::ClearColorValue,
    ) -> Result<Self, Error> {
        description.require_usage(vk::ImageUsageFlags::TRANSFER_DST)?;
        let image = Image::new(device, description)?;
        Ok(Self {
            cleared_to: Some(color),
            ..Self::found_in(
                image,
                ImageState::new(resting, QueueFamily::Device),
                UNWRITTEN,
            )
        })
    }

    pub(crate) fn found_in(image: Arc<Image>, resting: ImageState, found: ImageState) -> Self {
        let device = Arc::clone(image.device());
        Self {
            token: Arc::new(ResidentToken {
                id: UniqueId::new(),
                device,
            }),
            image,
            resting,
            initial: found,
            cleared_to: None,
        }
    }

    pub(crate) fn id(&self) -> &UniqueId {
        &self.token.id
    }

    pub(crate) const fn initial_state(&self) -> ImageState {
        self.initial
    }

    #[must_use]
    pub fn image(&self) -> &Arc<Image> {
        &self.image
    }
}

impl Settled {
    pub(crate) fn id(&self) -> &UniqueId {
        &self.token.id
    }

    pub(crate) const fn initial_state(&self) -> ImageState {
        self.initial
    }

    pub(crate) const fn assumed(&self) -> ImageState {
        self.assumed
    }

    pub(crate) const fn state(&self) -> ImageState {
        self.state
    }
}

impl Recording {
    pub fn track_resident(
        &mut self,
        queue: &DeviceQueue,
        resident: &ResidentImage,
    ) -> Result<(), Error> {
        self.commands.device().require_same_device(queue.device())?;
        let key = resident.image.handle();
        if !self.residents.contains_key(&key) {
            let assumed = queue.resident_state(resident);
            let tracked = self.start_tracking(resident, assumed)?;
            drop(self.residents.insert(key, tracked));
        }
        Ok(())
    }

    pub(crate) fn track_new_resident(&mut self, resident: &ResidentImage) -> Result<(), Error> {
        let key = resident.image.handle();
        if !self.residents.contains_key(&key) {
            let tracked = self.start_tracking(resident, resident.initial)?;
            drop(self.residents.insert(key, tracked));
        }
        Ok(())
    }

    pub fn hand_back_to_foreign(
        &mut self,
        queue: &DeviceQueue,
        resident: &ResidentImage,
    ) -> Result<(), Error> {
        self.leave_resident_in(queue, resident, FOREIGN)
    }

    pub(crate) fn leave_resident_in(
        &mut self,
        queue: &DeviceQueue,
        resident: &ResidentImage,
        state: ImageState,
    ) -> Result<(), Error> {
        self.commands.device().require_same_device(queue.device())?;
        let key = resident.image.handle();
        let tracked = if let Some(known) = self.residents.remove(&key) {
            known
        } else {
            let assumed = queue.resident_state(resident);
            self.start_tracking(resident, assumed)?
        };
        let leaving = TrackedResident {
            leaves_in: state,
            ..tracked
        };
        drop(self.residents.insert(key, leaving));
        self.transition(&resident.image, state)
    }

    fn start_tracking(
        &mut self,
        resident: &ResidentImage,
        assumed: ImageState,
    ) -> Result<TrackedResident, Error> {
        if self.images.state(&resident.image).is_err() {
            self.track(&resident.image, assumed)?;
            if let Some(color) = resident.cleared_to.filter(|_| assumed == UNWRITTEN) {
                self.clear(&resident.image, color)?;
            }
        }
        Ok(TrackedResident {
            image: Arc::clone(&resident.image),
            token: Arc::clone(&resident.token),
            initial: resident.initial,
            assumed,
            leaves_in: resident.resting,
        })
    }

    pub(super) fn rest_residents(&mut self) -> Result<Vec<Settled>, Error> {
        (std::mem::take(&mut self.residents).into_values())
            .map(|tracked| {
                self.transition(&tracked.image, tracked.leaves_in)?;
                Ok(Settled {
                    token: tracked.token,
                    initial: tracked.initial,
                    assumed: tracked.assumed,
                    state: tracked.leaves_in,
                })
            })
            .collect()
    }
}
