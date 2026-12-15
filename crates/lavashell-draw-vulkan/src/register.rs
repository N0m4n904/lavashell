// SPDX-License-Identifier: GPL-3.0-only
use crate::device_record::DeviceRecordKey;
use crate::drawn_pipelines::DrawnPipelinesStore;
use crate::error::BackendStep;
use crate::shader_calibration::{CalibrationKey, CalibrationStore};
use crate::{BACKEND_NAME, BackendStores, VulkanDrawBackend, VulkanDrawError};
use ash::vk;
use lavashell_draw::{DrawError, ProgramLayer, SurfaceBackend, register_backend};
use lavashell_enum_values::FlagSet;
use lavashell_store::{ContenderRank, ProbeOutcome, Store};
use lavashell_vulkan::{
    Device, DeviceFeature, DeviceFeatureRequests, DeviceQueue, OfferedDevice,
    OfferedDrawnPipelines, OfferedPipelineCache, OfferedShaderCalibration, PipelineCache,
    QueuedTarget, RequestableFeature,
};
use std::sync::Arc;

pub fn register(store: &mut Store) {
    store.layer::<DeviceFeatureRequests>(|requests| {
        requests.request(RequestableFeature::DualSourceBlending);
        requests.request(RequestableFeature::RobustBufferAccess);
    });
    register_backend::<PresentingBackend>(
        store,
        BACKEND_NAME,
        ContenderRank::Preferred,
        Arc::new(|registered, offered| {
            probe(registered, offered, |backend| -> Box<PresentingBackend> {
                Box::new(backend)
            })
        }),
    );
}

type PresentingBackend =
    dyn for<'queue> SurfaceBackend<QueuedTarget<'queue>, vk::SurfaceFormatKHR, DeviceQueue>;

fn backend_for(
    registered: &Store,
    offered: &Store,
) -> Option<Result<VulkanDrawBackend, DrawError>> {
    let device = offered
        .get::<OfferedDevice>()
        .and_then(OfferedDevice::device)?;
    Some(start_backend(registered, offered, device).map_err(DrawError::from))
}

fn start_backend(
    registered: &Store,
    offered: &Store,
    device: &Arc<Device>,
) -> Result<VulkanDrawBackend, VulkanDrawError> {
    let robust = DeviceFeature::RobustBufferAccess;
    if !device.features().contains(robust) {
        return Err(VulkanDrawError::at(BackendStep::CreatePipelines)(
            lavashell_vulkan::Error::FeatureNotEnabled(robust),
        ));
    }
    let programs =
        ProgramLayer::registered_in(registered).map_err(VulkanDrawError::ReadPrograms)?;
    let offered_cache = offered.get::<OfferedPipelineCache>();
    let initial = offered_cache.and_then(OfferedPipelineCache::initial);
    let cache = PipelineCache::new(device, initial)
        .map_err(VulkanDrawError::at(BackendStep::CreatePipelines))?;
    let pipeline_cache = offered_cache
        .and_then(OfferedPipelineCache::writer)
        .cloned();
    let properties = device.physical_device().properties();
    let calibration = offered
        .get::<OfferedShaderCalibration>()
        .map(|calibration| {
            let key = CalibrationKey::of(&properties);
            let store = CalibrationStore::new(key, calibration.measured().clone());
            (store, calibration.stored(), calibration.probes())
        });
    let drawn_pipelines = offered.get::<OfferedDrawnPipelines>().map(|offered| {
        let key = DeviceRecordKey::of(&properties);
        DrawnPipelinesStore::restore(key, offered.stored(), offered.recorded().clone())
    });
    VulkanDrawBackend::with_stores(
        cache,
        &programs,
        BackendStores {
            pipeline_cache,
            calibration,
            drawn_pipelines,
        },
    )
}

fn probe<Backend: ?Sized>(
    registered: &Store,
    offered: &Store,
    boxed: impl FnOnce(VulkanDrawBackend) -> Box<Backend>,
) -> ProbeOutcome<Box<Backend>, DrawError> {
    match backend_for(registered, offered) {
        None => ProbeOutcome::Unavailable,
        Some(Ok(backend)) => ProbeOutcome::Ready(boxed(backend)),
        Some(Err(failure)) => ProbeOutcome::Failed(failure),
    }
}

#[cfg(test)]
mod tests;
