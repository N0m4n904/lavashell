// SPDX-License-Identifier: GPL-3.0-only
use super::{LoadedCache, load_cache_entry};
use lavashell_actor::Outlet;
use lavashell_error_chain::message_chain;
use lavashell_error_chain::next_step::{NamesNextStep, NextStep};
use lavashell_platform::{CacheEntry, CacheError, RendererSetup};
use lavashell_vulkan::{OfferedDrawnPipelines, RecordedDrawnPipelines};

pub(super) struct StoredDrawnPipelines {
    bytes: Option<Vec<u8>>,
}

pub(super) struct PersistedDrawnPipelines {
    recorded: RecordedDrawnPipelines,
    writer: Outlet<Vec<u8>>,
}

fn log_read_failure(failure: &CacheError) {
    log::warn!(
        "the drawn pipelines cache entry cannot be used, so the renderer builds its \
         pipelines on demand; the cause: {}. {}",
        message_chain(failure),
        failure.next_step()
    );
}

impl StoredDrawnPipelines {
    pub(super) fn load(setup: &RendererSetup) -> Option<LoadedCache<Self>> {
        load_cache_entry(
            setup,
            CacheEntry::DrawnPipelines,
            log_read_failure,
            |bytes| Self { bytes },
        )
    }

    pub(super) fn offer(&self, offered: &mut OfferedDrawnPipelines) {
        if let Some(bytes) = &self.bytes {
            offered.offer(bytes.clone());
        }
    }

    pub(super) fn open(
        self,
        offered: &OfferedDrawnPipelines,
        writer: Option<Outlet<Vec<u8>>>,
    ) -> Option<PersistedDrawnPipelines> {
        drop(self);
        writer.map(|writer| PersistedDrawnPipelines {
            recorded: offered.recorded().clone(),
            writer,
        })
    }
}

impl PersistedDrawnPipelines {
    pub(super) fn flush(&self) {
        let Some(manifest) = self.recorded.take() else {
            return;
        };
        if let Err(closed) = self.writer.push(manifest) {
            log::warn!(
                "the renderer cannot hand its drawn pipelines manifest to be written, so the app \
                 builds its pipelines on demand at the next start; the cause: {}. {}",
                message_chain(closed),
                NextStep::ReportTheFailure
            );
        }
    }
}

impl Drop for PersistedDrawnPipelines {
    fn drop(&mut self) {
        self.flush();
    }
}

#[cfg(test)]
mod tests;
