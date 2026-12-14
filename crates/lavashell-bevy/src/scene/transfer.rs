// SPDX-License-Identifier: GPL-3.0-only

use crate::Error;
use ash::vk;
use lavashell_renderer_vulkan::vulkan::PendingRelease;
use lavashell_vulkan::{
    Commands, DeviceQueue, ExportableImage, ExternalRelease, ImageState, QueueFamily, Recording,
    ReleaseLender, Status, Submitted,
};
use std::sync::Arc;

const COPIED_OUT: ImageState =
    ImageState::new(vk::ImageLayout::TRANSFER_SRC_OPTIMAL, QueueFamily::Device);

pub(super) fn release(
    queue: &mut DeviceQueue,
    image: ExportableImage,
    commands: Commands,
    lease: Arc<dyn ReleaseLender>,
) -> Result<PendingRelease, Error> {
    let mut recording = commands.record().map_err(Error::ReleaseScene)?;
    // SAFETY: Only wgpu knows the state that it tracks for an image. The recording API of lavashell-vulkan cannot read
    // that state, so `assume` accepts the state as a promise of the caller. `capture` moves the image into `COPIED_OUT`
    // through wgpu, in the submission just before these commands on the same queue. That submission also makes the
    // writes of the render available.
    unsafe { recording.assume(&image, COPIED_OUT) }.map_err(Error::ReleaseScene)?;
    PendingRelease::submit(queue, recording, image, lease).map_err(Error::SubmitRelease)
}

pub(super) enum Transfer {
    Idle(Commands),
    Submitted(Submitted),
}

impl Transfer {
    pub fn status(&self, queue: &mut DeviceQueue) -> Result<Status, Error> {
        match self {
            Self::Idle(_) => Ok(Status::Complete),
            Self::Submitted(submitted) => submitted.status(queue).map_err(Error::TransferStatus),
        }
    }

    pub fn initialize(
        self,
        queue: &mut DeviceQueue,
        image: &ExportableImage,
    ) -> Result<Self, Error> {
        let (transfer, ()) = self.submit(queue, Error::InitializeScene, |recording| {
            recording.discard(image, vk::ImageLayout::TRANSFER_DST_OPTIMAL)?;
            recording.clear(image, vk::ClearColorValue::default())
        })?;
        Ok(transfer)
    }

    pub fn reacquire(
        self,
        queue: &mut DeviceQueue,
        release: ExternalRelease,
    ) -> Result<(Self, ExportableImage), Error> {
        self.submit(queue, Error::AcquireScene, |recording| {
            let returned = recording.reacquire(release)?;
            recording.transition(&returned, COPIED_OUT)?;
            Ok(returned)
        })
    }

    fn submit<T>(
        self,
        queue: &mut DeviceQueue,
        failed: fn(lavashell_vulkan::Error) -> Error,
        record: impl FnOnce(&mut Recording) -> Result<T, lavashell_vulkan::Error>,
    ) -> Result<(Self, T), Error> {
        let commands = match self {
            Self::Idle(commands) => commands,
            Self::Submitted(mut submitted) => match submitted
                .try_reclaim(queue)
                .map_err(Error::ReclaimTransfer)?
            {
                Some(commands) => commands,
                None => return Err(Error::PendingTransfer),
            },
        };
        let mut recording = commands.record().map_err(failed)?;
        let recorded = record(&mut recording).map_err(failed)?;
        let submitted = recording
            .finish()
            .and_then(|recorded| recorded.submit(queue))
            .map_err(failed)?;
        Ok((Self::Submitted(submitted), recorded))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::scene::{SCENE_FORMAT, SCENE_USAGE};
    use crate::test_error::TestError;
    use crate::texture_types::image_description;
    use lavashell_vulkan::{Device, DeviceRequest, Features, Image, Instance, InstanceRequest};

    #[test]
    fn a_completed_transfer_records_again() -> Result<(), TestError> {
        let instance = Instance::create(&InstanceRequest {
            api_version: vk::API_VERSION_1_1,
            extensions: &[],
        })?;
        let physical =
            (instance.physical_devices()?.first().copied()).ok_or(TestError::NoPhysicalDevice)?;
        let family = (physical.queue_families().iter())
            .position(|family| family.queue_flags.contains(vk::QueueFlags::GRAPHICS))
            .ok_or(TestError::NoGraphicsQueue)?;
        let (device, mut queue) = Device::create(
            physical,
            &DeviceRequest {
                queue_family: u32::try_from(family)?,
                extensions: &[ash::khr::external_memory_fd::NAME],
                features: Features::default(),
            },
        )?;
        let extent = vk::Extent2D {
            width: 8,
            height: 8,
        };
        let description = image_description(SCENE_FORMAT, SCENE_USAGE, extent)?;
        let image = Image::exportable(&device, &description)?;
        let commands = Commands::new(&device)?;
        let transfer = Transfer::Idle(commands).initialize(&mut queue, &image)?;
        queue.wait_until_idle()?;
        assert_eq!(transfer.status(&mut queue)?, Status::Complete);
        let transfer = transfer.initialize(&mut queue, &image)?;
        queue.wait_until_idle()?;
        assert_eq!(transfer.status(&mut queue)?, Status::Complete);
        assert_eq!(image.export()?.description(), description);
        Ok(())
    }
}
