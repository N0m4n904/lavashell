// SPDX-License-Identifier: GPL-3.0-only
mod acquired;
mod display_timing;
mod request;

use crate::sync::Fence;
use crate::{
    Device, DeviceFeature, Error, ExtensionSet, Image, Presentation, Semaphore, Status, Submission,
    Surface,
};
pub(crate) use acquired::PRESENTABLE;
pub use acquired::{AcquiredImage, FinishedDrawing};
use acquired::{FrameInFlight, FrameSemaphores};
use ash::vk;
pub use display_timing::{PastPresentationTiming, PresentTiming};
use lavashell_enum_values::FlagSet;
pub use request::{SwapchainProperty, SwapchainRequest};
use std::collections::VecDeque;
use std::ffi::CStr;
use std::sync::Arc;

pub(crate) struct SwapchainHandle {
    raw: vk::SwapchainKHR,
    functions: ash::khr::swapchain::Device,
    display_timing: Option<ash::google::display_timing::Device>,
    device: Arc<Device>,
    surface: Arc<Surface>,
}

struct Acquiring {
    fence: Fence,
    _ready: Arc<Semaphore>,
}

pub struct Swapchain {
    owner: Arc<SwapchainHandle>,
    images: Vec<Arc<Image>>,
    acquiring: Vec<Acquiring>,
    frames: VecDeque<FrameInFlight>,
    unused: Vec<FrameSemaphores>,
    request: SwapchainRequest,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Fit {
    Optimal,
    Suboptimal,
}

pub enum Acquisition {
    Image(AcquiredImage),
    NotReady,
    OutOfDate,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Presented {
    Shown(Fit),
    OutOfDate,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Chromaticity {
    pub x: f32,
    pub y: f32,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct MasteringDisplay {
    pub red: Chromaticity,
    pub green: Chromaticity,
    pub blue: Chromaticity,
    pub white: Chromaticity,
    pub max_luminance: f32,
    pub min_luminance: f32,
    pub max_content_light_level: f32,
    pub max_frame_average_light_level: f32,
}

impl Swapchain {
    #[must_use]
    pub fn device_extensions() -> [&'static CStr; 2] {
        [
            ash::khr::swapchain::NAME,
            ash::ext::swapchain_maintenance1::NAME,
        ]
    }

    pub fn new(
        device: &Arc<Device>,
        surface: &Arc<Surface>,
        request: SwapchainRequest,
        old: Option<&Self>,
    ) -> Result<Self, Error> {
        device.require(&Self::device_extensions())?;
        if !(device.features()).contains(DeviceFeature::SwapchainMaintenance) {
            return Err(Error::MissingSwapchainMaintenance);
        }
        if surface.presentation(device)? == Presentation::Unsupported {
            return Err(Error::SurfacePresentation);
        }
        let capabilities = surface.capabilities(device)?;
        let formats = surface.formats(device)?;
        let modes = surface.present_modes(device)?;
        request
            .check(&capabilities, &formats, &modes)
            .map_err(Error::SwapchainRequest)?;
        if old.is_some_and(|old| {
            !Arc::ptr_eq(&old.owner.surface, surface) || !Arc::ptr_eq(&old.owner.device, device)
        }) {
            return Err(Error::ForeignObject);
        }
        let info = request
            .info(surface.handle())
            .old_swapchain(old.map_or(vk::SwapchainKHR::null(), |old| old.owner.raw));
        let functions = ash::khr::swapchain::Device::new(device.instance().ash(), device.ash());
        // SAFETY: The device has the extension enabled, as `require` checked. The surface and the old swapchain belong
        // to the instance of the device. The queue family of the device can present to the surface. `check` found the
        // request supported by the surface. ash 0.38 offers vkCreateSwapchainKHR only as an unsafe function.
        let raw = unsafe { functions.create_swapchain(&info, None) };
        let raw = device.observe_result(raw).map_err(Error::CreateSwapchain)?;
        let display_timing = device.contains(ash::google::display_timing::NAME).then(|| {
            ash::google::display_timing::Device::new(device.instance().ash(), device.ash())
        });
        let owner = Arc::new(SwapchainHandle {
            raw,
            functions,
            display_timing,
            device: device.clone(),
            surface: surface.clone(),
        });
        // SAFETY: The swapchain was just created on the live device. ash 0.38 offers vkGetSwapchainImagesKHR only as an
        // unsafe function.
        let images = unsafe { owner.functions.get_swapchain_images(raw) };
        let images = (images.map_err(Error::SwapchainImages)?.into_iter())
            .map(|image| {
                let format = request.format.format;
                Arc::new(Image::of_swapchain(
                    &owner,
                    image,
                    format,
                    request.extent,
                    request.usage,
                ))
            })
            .collect();
        Ok(Self {
            owner,
            images,
            acquiring: Vec::new(),
            frames: VecDeque::new(),
            unused: Vec::new(),
            request,
        })
    }

    #[must_use]
    pub fn images(&self) -> &[Arc<Image>] {
        &self.images
    }

    #[must_use]
    pub fn request(&self) -> &SwapchainRequest {
        &self.request
    }

    pub fn acquire(&mut self) -> Result<Acquisition, Error> {
        self.release_acquired()?;
        self.release_completed_drawings()?;
        let semaphores = self.unused_semaphores()?;
        let owner = &self.owner;
        let fence = Fence::new(&owner.device)?;
        // SAFETY: The swapchain is live and borrowed exclusively. The semaphore and the fence belong to the device of
        // the swapchain. The fence is new. The semaphore is new, or came back unsignaled from an acquisition that
        // did not return an image, or comes from a frame whose completion and presentation finished. That frame waited on
        // the semaphore before its completion. The timeout is zero, so an acquire never blocks the calling thread. ash
        // 0.38 offers vkAcquireNextImageKHR only as an unsafe function.
        let acquired = unsafe {
            (owner.functions).acquire_next_image(
                owner.raw,
                0,
                semaphores.ready.handle(),
                fence.handle(),
            )
        };
        let acquired = owner.device.observe_result(acquired);
        match acquired {
            Ok((index, suboptimal)) => {
                self.acquiring.push(Acquiring {
                    fence,
                    _ready: semaphores.ready.clone(),
                });
                let image = (usize::try_from(index).ok())
                    .and_then(|position| self.images.get(position))
                    .ok_or(Error::UnknownSwapchainImage(index))?;
                Ok(Acquisition::Image(AcquiredImage {
                    index,
                    fit: fit(suboptimal),
                    image: image.clone(),
                    semaphores,
                    owner: self.owner.clone(),
                    drop_waits: true,
                }))
            }
            Err(vk::Result::NOT_READY | vk::Result::TIMEOUT) => {
                self.unused.push(semaphores);
                Ok(Acquisition::NotReady)
            }
            Err(vk::Result::ERROR_OUT_OF_DATE_KHR) => {
                self.unused.push(semaphores);
                Ok(Acquisition::OutOfDate)
            }
            Err(error) => Err(Error::Acquire(error)),
        }
    }

    pub fn present(
        &mut self,
        drawing: FinishedDrawing,
        timing: Option<PresentTiming>,
    ) -> Result<(Presented, Arc<Submission>), Error> {
        let FinishedDrawing { mut image, drawing } = drawing;
        if !Arc::ptr_eq(&image.owner, &self.owner) {
            return Err(Error::ForeignObject);
        }
        self.release_acquired()?;
        self.release_completed_drawings()?;
        let device = &self.owner.device;
        let times = match timing {
            Some(PresentTiming {
                present_id,
                desired_present_time,
            }) => {
                device.require(&[ash::google::display_timing::NAME])?;
                let desired_present_time = match desired_present_time {
                    Some(time) => u64::try_from(time.as_nanos()).map_err(Error::PresentTime)?,
                    None => 0,
                };
                Some([vk::PresentTimeGOOGLE {
                    present_id,
                    desired_present_time,
                }])
            }
            None => None,
        };
        let fence = Fence::new(device)?;
        let completion = Arc::new(device.signal()?);
        image.drop_waits = false;
        let mut timing =
            (times.as_ref()).map(|times| vk::PresentTimesInfoGOOGLE::default().times(times));
        let swapchains = [self.owner.raw];
        let indices = [image.index];
        let waits = [image.finished_semaphore()];
        let fences = [fence.handle()];
        let mut presentation = vk::SwapchainPresentFenceInfoEXT::default().fences(&fences);
        let mut info = vk::PresentInfoKHR::default()
            .wait_semaphores(&waits)
            .swapchains(&swapchains)
            .image_indices(&indices)
            .push_next(&mut presentation);
        if let Some(timing) = &mut timing {
            info = info.push_next(timing);
        }
        // SAFETY: The lock in `with_queue` synchronizes the queue. The swapchain is borrowed exclusively. The image
        // comes from this swapchain, as the owner check above confirmed, and the consumed drawing presents it once. The
        // finished semaphore has a pending signal after the writes to the image, and only this presentation waits on
        // it, as `FinishedDrawing` requires. The fence is new, and the device has the swapchain maintenance feature
        // enabled, as `new` checked. The present time is chained only when the device has the display timing
        // extension enabled. ash 0.38 offers vkQueuePresentKHR only as an unsafe function.
        let presented = (device)
            .with_queue(|queue| unsafe { self.owner.functions.queue_present(queue, &info) });
        match classify_present(presented) {
            PresentOutcome::Queued(outcome) => {
                self.frames.push_back(FrameInFlight {
                    completion: Some(completion.clone()),
                    presented: fence,
                    semaphores: image.semaphores.clone(),
                    drawing,
                });
                outcome.map(|outcome| (outcome, completion))
            }
            PresentOutcome::NotQueued(error) => {
                drop(fence);
                if let Err(wait_error) = completion.wait()
                    && !wait_error.is_device_lost()
                    && let Err(idle_error) = device.wait_idle()
                    && !idle_error.is_device_lost()
                {
                    log::error!(
                        "a failed swapchain presentation is released before its drawing finished: \
                         {wait_error}; waiting for the device to become idle failed: {idle_error}"
                    );
                }
                drop(drawing);
                Err(error)
            }
        }
    }

    fn unused_semaphores(&mut self) -> Result<FrameSemaphores, Error> {
        if let Some(semaphores) = self.unused.pop() {
            return Ok(semaphores);
        }
        let oldest = self.frames.front_mut().map(FrameInFlight::status);
        if oldest.transpose()? == Some(Status::Complete)
            && let Some(oldest) = self.frames.pop_front()
        {
            return Ok(oldest.semaphores);
        }
        FrameSemaphores::new(&self.owner.device)
    }

    fn release_completed_drawings(&mut self) -> Result<(), Error> {
        for frame in &mut self.frames {
            if frame.release_completed_drawing()? == Status::Pending {
                break;
            }
        }
        Ok(())
    }

    fn release_acquired(&mut self) -> Result<(), Error> {
        let mut status = Ok(());
        self.acquiring
            .retain(|acquiring| match acquiring.fence.status() {
                Ok(Status::Complete) => false,
                Ok(Status::Pending) => true,
                Err(error) => {
                    status = Err(error);
                    true
                }
            });
        status
    }

    pub fn set_mastering_display(&self, display: &MasteringDisplay) -> Result<(), Error> {
        let device = &self.owner.device;
        device.require(&[ash::ext::hdr_metadata::NAME])?;
        let functions = ash::ext::hdr_metadata::Device::new(device.instance().ash(), device.ash());
        let xy = |color: Chromaticity| vk::XYColorEXT {
            x: color.x,
            y: color.y,
        };
        let metadata = vk::HdrMetadataEXT::default()
            .display_primary_red(xy(display.red))
            .display_primary_green(xy(display.green))
            .display_primary_blue(xy(display.blue))
            .white_point(xy(display.white))
            .max_luminance(display.max_luminance)
            .min_luminance(display.min_luminance)
            .max_content_light_level(display.max_content_light_level)
            .max_frame_average_light_level(display.max_frame_average_light_level);
        // SAFETY: The swapchain belongs to the live device, which has the extension enabled, as `require` checked. ash
        // 0.38 offers vkSetHdrMetadataEXT only as an unsafe function.
        unsafe { functions.set_hdr_metadata(&[self.owner.raw], &[metadata]) };
        Ok(())
    }
}

impl SwapchainHandle {
    pub(crate) fn device(&self) -> &Arc<Device> {
        &self.device
    }
}

impl Drop for Swapchain {
    fn drop(&mut self) {
        for frame in &self.frames {
            let presented = frame.presented.wait();
            let completed = (frame.completion.as_deref()).map_or(Ok(()), Submission::wait);
            if let Err(error) = completed.and(presented)
                && !error.is_device_lost()
            {
                log::error!("a Vulkan swapchain is destroyed before its frames finished: {error}");
            }
        }
        for acquiring in &self.acquiring {
            if let Err(error) = acquiring.fence.wait()
                && !error.is_device_lost()
            {
                log::error!(
                    "a Vulkan swapchain is destroyed before its acquisitions finished: {error}"
                );
            }
        }
    }
}

impl Drop for SwapchainHandle {
    fn drop(&mut self) {
        // SAFETY: Every holder of this value finished its use before it dropped. The swapchain waited for the fence of
        // every acquisition and presentation, and for the completion of every frame. An acquired image that was not
        // presented waited for the queue. A submission that used a swapchain image completed before it dropped. So the
        // presentation engine and the queue no longer use the images or the semaphores. The surface and the device
        // outlive the swapchain, because this value contains an `Arc` of each. ash 0.38 offers vkDestroySwapchainKHR
        // only as an unsafe function.
        unsafe { self.functions.destroy_swapchain(self.raw, None) };
    }
}

enum PresentOutcome {
    Queued(Result<Presented, Error>),
    NotQueued(Error),
}

fn classify_present(result: ash::prelude::VkResult<bool>) -> PresentOutcome {
    match result {
        Ok(suboptimal) => PresentOutcome::Queued(Ok(Presented::Shown(fit(suboptimal)))),
        Err(vk::Result::ERROR_OUT_OF_DATE_KHR) => PresentOutcome::Queued(Ok(Presented::OutOfDate)),
        Err(
            error @ (vk::Result::ERROR_SURFACE_LOST_KHR
            | vk::Result::ERROR_FULL_SCREEN_EXCLUSIVE_MODE_LOST_EXT),
        ) => PresentOutcome::Queued(Err(Error::Present(error))),
        Err(error) => PresentOutcome::NotQueued(Error::Present(error)),
    }
}

fn fit(suboptimal: bool) -> Fit {
    if suboptimal {
        Fit::Suboptimal
    } else {
        Fit::Optimal
    }
}

#[cfg(test)]
mod tests;
