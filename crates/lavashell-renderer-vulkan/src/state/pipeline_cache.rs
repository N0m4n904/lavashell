// SPDX-License-Identifier: GPL-3.0-only
use lavashell_error_chain::message_chain;
use lavashell_error_chain::next_step::{NamesNextStep, NextStep};
use lavashell_platform::{CacheError, CacheSlot, CacheWriter};
use lavashell_store::Store;
use lavashell_vulkan::OfferedPipelineCache;

pub(super) struct StoredPipelineCache {
    slot: CacheSlot,
    bytes: Option<Vec<u8>>,
}

pub(super) struct PersistedPipelineCache {
    writer: CacheWriter,
}

impl StoredPipelineCache {
    pub(super) fn read(slot: CacheSlot) -> Self {
        let bytes = slot.read().unwrap_or_else(|failure| {
            log::warn!(
                "the pipeline cache entry cannot be used, so the renderer builds its GPU pipelines \
                 anew; the cause: {}. {}",
                message_chain(&failure),
                failure.next_step()
            );
            None
        });
        Self { slot, bytes }
    }

    pub(super) fn offer_and_open(self, offered: &mut Store) -> Option<PersistedPipelineCache> {
        let initial = self.bytes.clone();
        let writer = match CacheWriter::start(self.slot, self.bytes, warn_of_failed_write) {
            Ok(writer) => Some(writer),
            Err(failure) => {
                log::warn!(
                    "the renderer cannot start the thread that writes its pipeline cache, so it \
                     does not keep the GPU pipelines it builds for the next start; the cause: {}. \
                     {}",
                    message_chain(&failure),
                    NextStep::FreeSystemResources
                );
                None
            }
        };
        offered.layer(|layer: &mut OfferedPipelineCache| {
            if let Some(bytes) = initial {
                layer.offer(bytes);
            }
            if let Some(writer) = &writer {
                layer.offer_writer(writer.outlet());
            }
        });
        writer.map(|writer| PersistedPipelineCache { writer })
    }
}

fn warn_of_failed_write(failure: CacheError) {
    let next_step = failure.next_step();
    log::warn!(
        "the pipeline cache entry cannot be written, so the app builds its GPU pipelines anew at \
         the next start; the cause: {}. {next_step}",
        message_chain(failure)
    );
}

impl Drop for PersistedPipelineCache {
    fn drop(&mut self) {
        if let Err(failure) = self.writer.stop() {
            log::warn!(
                "the thread that writes the pipeline cache failed, so the app may build its GPU \
                 pipelines anew at the next start; the cause: {}. {}",
                message_chain(&failure),
                NextStep::ReportTheFailure
            );
        }
    }
}

#[cfg(test)]
mod tests;
