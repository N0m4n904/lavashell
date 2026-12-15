// SPDX-License-Identifier: GPL-3.0-only
use super::{LoadedCache, load_cache_entry};
use lavashell_actor::Outlet;
use lavashell_error_chain::message_chain;
use lavashell_error_chain::next_step::{NamesNextStep, NextStep};
use lavashell_platform::{CacheEntry, CacheError, RendererSetup, RendererStart};
use lavashell_vulkan::{MeasuredShaderCalibration, OfferedShaderCalibration, ShaderProbes};

pub(super) struct StoredShaderCalibration {
    bytes: Option<Vec<u8>>,
}

pub(super) struct PersistedShaderCalibration {
    measured: MeasuredShaderCalibration,
    writer: Outlet<Vec<u8>>,
}

fn log_read_failure(failure: &CacheError) {
    log::warn!(
        "the shader calibration cache entry cannot be used, so the renderer measures its \
         GPU again; the cause: {}. {}",
        message_chain(failure),
        failure.next_step()
    );
}

impl StoredShaderCalibration {
    pub(super) fn load(setup: &RendererSetup) -> Option<LoadedCache<Self>> {
        load_cache_entry(
            setup,
            CacheEntry::ShaderCalibration,
            log_read_failure,
            |bytes| Self { bytes },
        )
    }

    pub(super) fn offer(&self, offered: &mut OfferedShaderCalibration) {
        if let Some(bytes) = &self.bytes {
            offered.offer(bytes.clone());
        }
    }

    pub(super) fn open(
        self,
        offered: &OfferedShaderCalibration,
        writer: Option<Outlet<Vec<u8>>>,
    ) -> Option<PersistedShaderCalibration> {
        drop(self);
        writer.map(|writer| PersistedShaderCalibration {
            measured: offered.measured().clone(),
            writer,
        })
    }
}

pub(super) const fn shader_probes(start: RendererStart) -> ShaderProbes {
    match start {
        RendererStart::Initial => ShaderProbes::Allowed,
        RendererStart::ReplacingALostDevice => ShaderProbes::Forbidden,
    }
}

impl PersistedShaderCalibration {
    pub(super) fn flush(&self) {
        let Some(record) = self.measured.take() else {
            return;
        };
        if let Err(closed) = self.writer.push(record) {
            log::warn!(
                "the renderer cannot hand its shader calibration to be written, so the app \
                 measures its GPU again at the next start; the cause: {}. {}",
                message_chain(closed),
                NextStep::ReportTheFailure
            );
        }
    }
}

impl Drop for PersistedShaderCalibration {
    fn drop(&mut self) {
        self.flush();
    }
}

#[cfg(test)]
mod tests;
