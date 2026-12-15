// SPDX-License-Identifier: GPL-3.0-only
use super::{LoadedCache, load_cache_entry};
use lavashell_actor::Outlet;
use lavashell_error_chain::message_chain;
use lavashell_error_chain::next_step::NamesNextStep;
use lavashell_platform::{CacheEntry, CacheError, RendererSetup};
use lavashell_store::Store;
use lavashell_vulkan::OfferedPipelineCache;

pub(super) struct StoredPipelineCache {
    bytes: Option<Vec<u8>>,
}

fn log_read_failure(failure: &CacheError) {
    log::warn!(
        "the pipeline cache entry cannot be used, so the renderer builds its GPU pipelines \
         anew; the cause: {}. {}",
        message_chain(failure),
        failure.next_step()
    );
}

impl StoredPipelineCache {
    pub(super) fn load(setup: &RendererSetup) -> Option<LoadedCache<Self>> {
        load_cache_entry(
            setup,
            CacheEntry::PipelineCache,
            log_read_failure,
            |bytes| Self { bytes },
        )
    }

    pub(super) fn offer(self, writer: Option<Outlet<Vec<u8>>>, offered: &mut Store) {
        offered.layer(|layer: &mut OfferedPipelineCache| {
            if let Some(bytes) = self.bytes {
                layer.offer(bytes);
            }
            if let Some(writer) = writer {
                layer.offer_writer(writer);
            }
        });
    }
}

#[cfg(test)]
mod tests;
