// SPDX-License-Identifier: GPL-3.0-only

use super::buffer_format::ImportFormat;
use super::completion::finish_completed;
use super::deferred_release::{DeferredRelease, ReleaseQueue};
use super::{Completion, VulkanRenderer};
use crate::Error;
use ash::ext::queue_family_foreign;
use ash::khr::external_semaphore_fd;
use ash::vk;
use lavashell_draw::{ExternalAlpha, ExternalColor};
use lavashell_enum_values::FlagSet;
use lavashell_error_chain::message_chain;
use lavashell_renderer::{Sampling, StreamRejection};
use lavashell_vulkan::{
    BoundExternalImage, Commands, DMA_BUF_EXTENSIONS, Device, DeviceFeature, DeviceQueue,
    ExtensionSet, ExternalSampler, ExternalSampling, ForeignMemory, Image, ImageView,
    ImportableForeign, ResidentImage,
};
use std::cell::RefCell;
use std::collections::BTreeMap;
use std::collections::btree_map::Entry;
use std::ffi::CStr;
use std::os::fd::OwnedFd;
use std::sync::Arc;

const SAMPLED_LAYOUT: vk::ImageLayout = vk::ImageLayout::SHADER_READ_ONLY_OPTIMAL;

pub const FOREIGN_IMPORT_EXTENSIONS: [&CStr; 2] =
    [external_semaphore_fd::NAME, queue_family_foreign::NAME];

#[derive(Clone, Copy)]
enum SampledAlpha {
    Channel,
    One,
}

pub struct SampledMemory<M> {
    memory: M,
    alpha: SampledAlpha,
    format: ImportFormat,
    importable: ImportableForeign,
}

pub struct ForeignImport {
    alpha: SampledAlpha,
    resident: Arc<ResidentImage>,
    view: Arc<ImageView>,
    sampler: Arc<ExternalSampler>,
    retired: DeferredRelease<Arc<Image>>,
}

impl ForeignImport {
    #[must_use]
    pub const fn sampled_color(&self, produced: ExternalColor) -> ExternalColor {
        match self.alpha {
            SampledAlpha::Channel => produced,
            SampledAlpha::One => ExternalColor {
                alpha: ExternalAlpha::Undefined,
                ..produced
            },
        }
    }

    #[must_use]
    pub fn bound(&self) -> BoundExternalImage {
        BoundExternalImage::new(
            Arc::clone(&self.resident),
            Arc::clone(&self.view),
            Arc::clone(&self.sampler),
        )
    }
}

impl Drop for ForeignImport {
    fn drop(&mut self) {
        if let Err(image) = self.retired.defer(Arc::clone(self.resident.image())) {
            let device = Arc::clone(image.device());
            device.retire_after_submitted(Box::new(image));
        }
    }
}

struct InFlight {
    completion: Completion,
    images: Vec<Arc<Image>>,
}

impl InFlight {
    fn finish(self, queue: &mut DeviceQueue, idle: &mut Vec<Commands>) {
        drop(self.images);
        match self.completion.reclaim(queue) {
            Ok(Some(commands)) => idle.push(commands),
            Ok(None) => {}
            Err(failure) => log::warn!(
                "the renderer cannot take back the commands that handed foreign images back, so it \
                 records the next hand-back in new commands; the cause: {}",
                message_chain(&failure)
            ),
        }
    }
}

pub struct ForeignImporter {
    device: Arc<Device>,
    samplers: RefCell<BTreeMap<ExternalSampling, Arc<ExternalSampler>>>,
    in_flight: Vec<InFlight>,
    idle_commands: Vec<Commands>,
    retired: ReleaseQueue<Arc<Image>>,
}

impl VulkanRenderer {
    pub fn foreign_importer<M: ForeignMemory>(&self) -> Result<ForeignImporter, Error> {
        let device = &self.device;
        (device.require(&FOREIGN_IMPORT_EXTENSIONS))
            .and_then(|()| device.require(M::EXTENSIONS))
            .map_err(Error::ForeignExtensions)?;
        Ok(ForeignImporter::new(device.clone()))
    }

    pub fn dma_buf_importer(&self) -> Result<ForeignImporter, Error> {
        let device = &self.device;
        (device.require(&FOREIGN_IMPORT_EXTENSIONS))
            .and_then(|()| device.require(&DMA_BUF_EXTENSIONS))
            .map_err(Error::ForeignExtensions)?;
        Ok(ForeignImporter::new(device.clone()))
    }
}

impl ForeignImporter {
    fn new(device: Arc<Device>) -> Self {
        Self {
            device,
            samplers: RefCell::default(),
            in_flight: Vec::new(),
            idle_commands: Vec::new(),
            retired: ReleaseQueue::default(),
        }
    }

    pub fn adopt_resident(
        &self,
        resident: ResidentImage,
        sampling: ExternalSampling,
    ) -> Result<ForeignImport, Error> {
        let external_sampler = self.sampler(sampling)?;
        let view = external_sampler
            .view(resident.image())
            .map_err(|error| Error::SampleForeign(error.into()))?;
        Ok(ForeignImport {
            alpha: SampledAlpha::Channel,
            resident: Arc::new(resident),
            view,
            sampler: external_sampler,
            retired: self.retired.create_handle(),
        })
    }
    #[must_use]
    pub fn device(&self) -> &Arc<Device> {
        &self.device
    }

    #[must_use]
    pub fn sampling<M: ForeignMemory>(&self, memory: M) -> Sampling<SampledMemory<M>> {
        let foreign = &memory.description().format;
        let converts = (self.device.features()).contains(DeviceFeature::SamplerYcbcrConversion);
        let format = match ImportFormat::of(foreign, converts) {
            Ok(format) => format,
            Err(rejection) => return Sampling::Rejected(rejection),
        };
        let Ok(importable) = memory.description().importable(format.sampling()) else {
            return Sampling::Rejected(StreamRejection::UnusableBuffer);
        };
        let alpha = if foreign.components.a == vk::ComponentSwizzle::ONE {
            SampledAlpha::One
        } else {
            SampledAlpha::Channel
        };
        Sampling::Sampled(SampledMemory {
            memory,
            alpha,
            format,
            importable,
        })
    }

    pub fn import<M: ForeignMemory>(
        &self,
        sampled: &SampledMemory<M>,
    ) -> Result<ForeignImport, Error> {
        let format = sampled.format;
        let resident = ResidentImage::import_foreign(
            &self.device,
            &sampled.memory,
            &sampled.importable,
            ImportFormat::usage(),
            SAMPLED_LAYOUT,
        )
        .map_err(Error::ImportForeign)?;
        let external_sampler =
            self.sampler(format.external_sampling(&sampled.memory.description().format))?;
        let view = external_sampler
            .view(resident.image())
            .map_err(|error| Error::SampleForeign(error.into()))?;
        Ok(ForeignImport {
            alpha: sampled.alpha,
            resident: Arc::new(resident),
            view,
            sampler: external_sampler,
            retired: self.retired.create_handle(),
        })
    }

    fn sampler(&self, sampling: ExternalSampling) -> Result<Arc<ExternalSampler>, Error> {
        match self.samplers.borrow_mut().entry(sampling) {
            Entry::Occupied(known) => Ok(Arc::clone(known.get())),
            Entry::Vacant(missing) => {
                let sampler =
                    ExternalSampler::new(&self.device, sampling).map_err(Error::SampleForeign)?;
                Ok(Arc::clone(missing.insert(sampler)))
            }
        }
    }

    pub fn release<'a>(
        &mut self,
        queue: &mut DeviceQueue,
        imports: impl IntoIterator<Item = &'a ForeignImport>,
    ) -> Result<Option<OwnedFd>, Error> {
        let commands = match self.idle_commands.pop() {
            Some(idle) => Ok(idle),
            None => Commands::new(&self.device),
        };
        let mut recording =
            (commands.and_then(Commands::record)).map_err(Error::HandBackForeign)?;
        for import in imports {
            (recording.hand_back_to_foreign(queue, &import.resident))
                .map_err(Error::HandBackForeign)?;
        }
        let (submitted, fence) = (recording.finish())
            .and_then(|recorded| recorded.submit_signaling_sync_fd(queue))
            .map_err(Error::SignalRelease)?;
        self.in_flight.push(InFlight {
            completion: Completion::of_commands(submitted),
            images: self.retired.take_deferred(),
        });
        Ok(fence)
    }

    pub fn completion(&self, queue: &mut DeviceQueue) -> Result<Completion, Error> {
        Completion::after_submitted(queue)
    }

    pub fn poll(&mut self, queue: &mut DeviceQueue) -> Result<(), Error> {
        queue.poll_retired();
        let idle = &mut self.idle_commands;
        finish_completed(
            &mut self.in_flight,
            queue,
            |in_flight| &in_flight.completion,
            |in_flight, queue| in_flight.finish(queue, idle),
        )?;
        let retired = self.retired.take_deferred();
        if !retired.is_empty() {
            let completion = Completion::after_submitted(queue)?;
            self.in_flight.push(InFlight {
                completion,
                images: retired,
            });
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests;
