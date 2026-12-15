// SPDX-License-Identifier: GPL-3.0-only
mod acquired;
mod display_timing;
mod handle;
mod request;

use crate::device_queue::retirement::{QueueUpdate, RetirementWork, Retiring};
use crate::image_memory::Sharing;
use crate::image_support::check_support;
use crate::sync::Fence;
use crate::{
    Device, DeviceFeature, DeviceQueue, Error, ExtensionSet, Image, Presentation, Status,
    Submission, Submitted, Surface,
};
pub(crate) use acquired::PRESENTABLE;
pub use acquired::{AcquiredImage, FinishedDrawing};
use acquired::{AcquiredState, FrameInFlight, FrameSemaphores};
use ash::vk;
pub use display_timing::{PastPresentationTiming, PresentTiming};
pub(crate) use handle::SwapchainHandle;
use lavashell_enum_values::FlagSet;
use lavashell_ids::UniqueId;
pub use request::{SwapchainProperty, SwapchainRequest};
use std::collections::VecDeque;
use std::ffi::CStr;
use std::sync::Arc;

struct Acquiring {
    fence: Fence,
    ready: Arc<crate::Semaphore>,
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
pub enum ImageUsageSupport {
    Supported,
    Unsupported,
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

    pub fn image_usage_support(
        device: &Device,
        format: vk::Format,
        extent: vk::Extent2D,
        usage: vk::ImageUsageFlags,
    ) -> Result<ImageUsageSupport, Error> {
        match check_support(device, format, extent, usage, Sharing::Private) {
            Ok(()) => Ok(ImageUsageSupport::Supported),
            Err(
                Error::ImageSupport(vk::Result::ERROR_FORMAT_NOT_SUPPORTED) | Error::ImageExtent,
            ) => Ok(ImageUsageSupport::Unsupported),
            Err(error) => Err(error),
        }
    }

    pub fn new(
        queue: &mut DeviceQueue,
        surface: &Arc<Surface>,
        request: SwapchainRequest,
        old: Option<&Self>,
    ) -> Result<Self, Error> {
        let device = Arc::clone(queue.device());
        device.require(&Self::device_extensions())?;
        if !(device.features()).contains(DeviceFeature::SwapchainMaintenance) {
            return Err(Error::MissingSwapchainMaintenance);
        }
        if surface.presentation(&device)? == Presentation::Unsupported {
            return Err(Error::SurfacePresentation);
        }
        let capabilities = surface.capabilities(&device)?;
        let formats = surface.formats(&device)?;
        let modes = surface.present_modes(&device)?;
        request
            .check(&capabilities, &formats, &modes)
            .map_err(Error::SwapchainRequest)?;
        check_support(
            &device,
            request.format.format,
            request.extent,
            request.usage,
            Sharing::Private,
        )
        .inspect_err(|error| queue.observe_error(error))?;
        if old.is_some_and(|old| {
            !Arc::ptr_eq(&old.owner.surface, surface) || !Arc::ptr_eq(&old.owner.device, &device)
        }) {
            return Err(Error::ForeignObject);
        }
        let old_swapchain = old.map_or(vk::SwapchainKHR::null(), |old| {
            if queue.retire_swapchain(&old.owner.id) {
                old.owner.raw
            } else {
                vk::SwapchainKHR::null()
            }
        });
        let info = request.info(surface.handle()).old_swapchain(old_swapchain);
        let functions = ash::khr::swapchain::Device::new(device.instance().ash(), device.ash());
        let maintenance =
            ash::ext::swapchain_maintenance1::Device::new(device.instance().ash(), device.ash());
        // SAFETY: The device has the extension enabled, as `require` checked. `&mut DeviceQueue` externally
        // synchronizes `oldSwapchain` with every presentation, acquisition, release and metadata call on it.
        // The surface and the old swapchain belong to the instance of the device. The queue family of the device
        // can present to the surface. `check` found the request supported by the surface. ash 0.38 offers
        // vkCreateSwapchainKHR only as an unsafe function.
        let raw = queue
            .observe_result(unsafe { functions.create_swapchain(&info, None) })
            .map_err(Error::CreateSwapchain)?;
        let display_timing = device.contains(ash::google::display_timing::NAME).then(|| {
            ash::google::display_timing::Device::new(device.instance().ash(), device.ash())
        });
        // SAFETY: The swapchain was just created on the live device. ash 0.38 offers vkGetSwapchainImagesKHR only as an
        // unsafe function.
        let raw_images = queue.observe_result(unsafe { functions.get_swapchain_images(raw) });
        let raw_images = match raw_images {
            Ok(images) => images,
            Err(error) => {
                // SAFETY: The swapchain was created above, no image was acquired or presented, and `functions` came
                // from the same live device. ash 0.38 offers vkDestroySwapchainKHR only as an unsafe function.
                unsafe { functions.destroy_swapchain(raw, None) };
                return Err(Error::SwapchainImages(error));
            }
        };
        let image_count = raw_images.len().max(1);
        let owner = Arc::new(SwapchainHandle {
            id: UniqueId::new(),
            raw,
            image_count,
            functions,
            maintenance,
            display_timing,
            device,
            surface: surface.clone(),
        });
        let images = (raw_images.into_iter())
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

    pub fn acquire(&mut self, queue: &mut DeviceQueue) -> Result<Acquisition, Error> {
        self.owner.device.require_same_device(queue.device())?;
        self.release_acquired(queue)?;
        self.release_completed_drawings(queue)?;
        let semaphores = self.unused_semaphores(queue)?;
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
        let acquired = queue.observe_result(acquired);
        match acquired {
            Ok((index, suboptimal)) => {
                self.acquiring.push(Acquiring {
                    fence,
                    ready: semaphores.ready.clone(),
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
                    state: AcquiredState::Acquired,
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
        queue: &mut DeviceQueue,
        drawing: FinishedDrawing,
        timing: Option<PresentTiming>,
    ) -> Result<(Presented, Arc<Submission>), Error> {
        let FinishedDrawing { image, drawing } = drawing;
        if !Arc::ptr_eq(&image.owner, &self.owner) {
            return Err(Error::ForeignObject);
        }
        self.owner.device.require_same_device(queue.device())?;
        self.release_acquired(queue)?;
        self.release_completed_drawings(queue)?;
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
        let completion = Arc::new(queue.signal()?);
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
        // SAFETY: `&mut DeviceQueue` synchronizes the queue. The swapchain is borrowed exclusively. The image
        // comes from this swapchain, as the owner check above confirmed, and the consumed drawing presents it once. The
        // finished semaphore has a pending signal after the writes to the image, and only this presentation waits on
        // it, as `FinishedDrawing` requires. The fence is new, and the device has the swapchain maintenance feature
        // enabled, as `new` checked. The present time is chained only when the device has the display timing
        // extension enabled.
        let presented = unsafe { queue.present(&self.owner.functions, &info) };
        self.finish_present(
            queue,
            classify_present(presented),
            fence,
            completion,
            image,
            drawing,
        )
    }

    fn finish_present(
        &mut self,
        queue: &mut DeviceQueue,
        outcome: PresentOutcome,
        fence: Fence,
        completion: Arc<Submission>,
        mut image: AcquiredImage,
        drawing: Option<Submitted>,
    ) -> Result<(Presented, Arc<Submission>), Error> {
        match outcome {
            PresentOutcome::Queued(presented) => {
                queue.track_frame_submission(&completion);
                image.state = AcquiredState::Presented;
                let semaphores = image.semaphores.clone();
                drop(image);
                self.frames.push_back(FrameInFlight {
                    completion: Some(completion.clone()),
                    presented: fence,
                    semaphores,
                    drawing,
                });
                Ok((presented, completion))
            }
            PresentOutcome::Rejected(outcome) => {
                image.state = AcquiredState::Presented;
                let semaphores = image.semaphores.clone();
                drop(image);
                self.retire_rejected_present(queue, fence, semaphores, drawing);
                outcome.map(|presented| (presented, completion))
            }
            PresentOutcome::NotQueued(error) => {
                drop(fence);
                drop(image);
                drop(drawing);
                drop(completion);
                Err(error)
            }
        }
    }

    fn retire_rejected_present(
        &self,
        queue: &mut DeviceQueue,
        present_fence: Fence,
        semaphores: FrameSemaphores,
        drawing: Option<Submitted>,
    ) {
        let signal = queue.signal();
        queue.track_rejected_present_fence(present_fence);
        let owner = Arc::clone(&self.owner);
        let mut fences = Vec::new();
        let drawing_payload = drawing.and_then(|submitted| {
            let (drawing_fence, payload) = submitted.take_retirement()?;
            fences.push(drawing_fence);
            Some(payload)
        });
        match signal {
            Ok(signal) => {
                if let Some((signal_fence, signal_payload)) = signal.take_parts() {
                    fences.push(signal_fence);
                    queue.push_retiring(Retiring::new(
                        fences,
                        None,
                        Box::new((semaphores, drawing_payload, signal_payload, owner)),
                    ));
                }
            }
            Err(error) => {
                if !error.is_device_lost() {
                    log::error!(
                        "a rejected swapchain presentation could not submit a retirement fence: {error}"
                    );
                }
                if !queue.is_lost() {
                    queue.retire_until_idle(Box::new((semaphores, drawing_payload, fences, owner)));
                }
            }
        }
    }

    fn unused_semaphores(&mut self, queue: &mut DeviceQueue) -> Result<FrameSemaphores, Error> {
        if let Some(semaphores) = self.unused.pop() {
            return Ok(semaphores);
        }
        let oldest = self
            .frames
            .front_mut()
            .map(|frame| frame.status(queue))
            .transpose()?;
        if oldest == Some(Status::Complete)
            && let Some(oldest) = self.frames.pop_front()
        {
            return Ok(oldest.semaphores);
        }
        FrameSemaphores::new(&self.owner.device)
    }

    fn release_completed_drawings(&mut self, queue: &mut DeviceQueue) -> Result<(), Error> {
        for frame in &mut self.frames {
            if frame.release_completed_drawing(queue)? == Status::Pending {
                break;
            }
        }
        Ok(())
    }

    fn release_acquired(&mut self, queue: &mut DeviceQueue) -> Result<(), Error> {
        let mut status = Ok(());
        self.acquiring
            .retain(|acquiring| match queue.fence_status(&acquiring.fence) {
                Ok(Status::Complete) => false,
                Ok(Status::Pending) => true,
                Err(error) => {
                    status = Err(error);
                    true
                }
            });
        status
    }

    pub fn set_mastering_display(
        &mut self,
        queue: &mut DeviceQueue,
        display: &MasteringDisplay,
    ) -> Result<(), Error> {
        let device = &self.owner.device;
        device.require_same_device(queue.device())?;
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
        // SAFETY: The swapchain belongs to the live device, which has the extension enabled, as `require` checked.
        // `&mut DeviceQueue` externally synchronizes `self.owner.raw` with other swapchain operations. ash 0.38
        // offers vkSetHdrMetadataEXT only as an unsafe function.
        unsafe { functions.set_hdr_metadata(&[self.owner.raw], &[metadata]) };
        Ok(())
    }
}

impl Drop for Swapchain {
    fn drop(&mut self) {
        self.owner
            .device
            .send_update(QueueUpdate::RetireSwapchain(self.owner.id.clone()));
        let frames = std::mem::take(&mut self.frames);
        let acquiring = std::mem::take(&mut self.acquiring);
        if frames.is_empty() && acquiring.is_empty() {
            return;
        }
        let mut fences = Vec::new();
        let mut payloads = Vec::new();
        for frame in frames {
            fences.push(frame.presented);
            let drawing_payload = frame.drawing.and_then(|submitted| {
                let (drawing_fence, payload) = submitted.take_retirement()?;
                fences.push(drawing_fence);
                Some(payload)
            });
            payloads.push((frame.semaphores, frame.completion, drawing_payload));
        }
        let mut acquired_semaphores = Vec::new();
        for item in acquiring {
            fences.push(item.fence);
            acquired_semaphores.push(item.ready);
        }
        let images = std::mem::take(&mut self.images);
        let owner = Arc::clone(&self.owner);
        self.owner
            .device
            .retire(RetirementWork::Fenced(Retiring::new(
                fences,
                None,
                Box::new((payloads, acquired_semaphores, images, owner)),
            )));
    }
}

enum PresentOutcome {
    Queued(Presented),
    Rejected(Result<Presented, Error>),
    NotQueued(Error),
}

fn classify_present(result: ash::prelude::VkResult<bool>) -> PresentOutcome {
    match result {
        Ok(suboptimal) => PresentOutcome::Queued(Presented::Shown(fit(suboptimal))),
        Err(vk::Result::ERROR_OUT_OF_DATE_KHR) => {
            PresentOutcome::Rejected(Ok(Presented::OutOfDate))
        }
        Err(
            error @ (vk::Result::ERROR_SURFACE_LOST_KHR
            | vk::Result::ERROR_FULL_SCREEN_EXCLUSIVE_MODE_LOST_EXT),
        ) => PresentOutcome::Rejected(Err(Error::Present(error))),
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
