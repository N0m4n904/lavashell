// SPDX-License-Identifier: GPL-3.0-only
use lavashell_error_chain::message_chain;
use lavashell_error_chain::next_step::{NamesNextStep, NextStep};
use lavashell_platform::{CacheError, CacheSlot, CacheWriter};
use lavashell_store::Store;
use lavashell_vulkan::{Device, OfferedPipelineCache, PipelineCache};
use std::sync::Arc;

pub(super) struct StoredPipelineCache {
    slot: CacheSlot,
    bytes: Option<Vec<u8>>,
}

pub(super) struct PersistedPipelineCache {
    cache: Arc<PipelineCache>,
    writer: Option<CacheWriter>,
    pipelines_at_last_attempt: u64,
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

    pub(super) fn offer(&self, offered: &mut Store) {
        offered.layer(|layer: &mut OfferedPipelineCache| {
            if let Some(bytes) = &self.bytes {
                layer.offer(bytes.clone());
            }
        });
    }

    pub(super) fn open(
        self,
        offered: &Store,
        device: &Arc<Device>,
    ) -> Option<PersistedPipelineCache> {
        let cache = match offered.get::<OfferedPipelineCache>()?.cache(device) {
            Ok(cache) => cache,
            Err(failure) => {
                log::warn!(
                    "the renderer cannot open its pipeline cache, so it does not keep the GPU \
                     pipelines it builds for the next start; the cause: {}. {}",
                    message_chain(&failure),
                    failure.next_step()
                );
                return None;
            }
        };
        match CacheWriter::start(self.slot, self.bytes, warn_of_failed_write) {
            Ok(writer) => Some(PersistedPipelineCache {
                cache,
                writer: Some(writer),
                pipelines_at_last_attempt: 0,
            }),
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
        }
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

fn read_cache_bytes(cache: &PipelineCache) -> Option<Vec<u8>> {
    (cache.bytes())
        .inspect_err(|failure| {
            if !failure.is_device_lost() {
                log::warn!(
                    "the renderer cannot read its pipeline cache back from the GPU, so the app \
                     builds its GPU pipelines anew at the next start; the cause: {}. {}",
                    message_chain(failure),
                    failure.next_step()
                );
            }
        })
        .ok()
}

impl PersistedPipelineCache {
    pub(super) fn flush(&mut self, device_lost: bool) {
        let Some(writer) = &self.writer else {
            return;
        };
        let built = self.cache.pipelines_built();
        if built == self.pipelines_at_last_attempt || device_lost {
            return;
        }
        self.pipelines_at_last_attempt = built;
        let cache = Arc::clone(&self.cache);
        if let Err(stopped) = writer.replace_from(move || read_cache_bytes(&cache)) {
            log::warn!(
                "the renderer cannot hand its pipeline cache to be written, so the app builds its \
                 GPU pipelines anew at the next start; the cause: {}. {}",
                message_chain(stopped),
                NextStep::ReportTheFailure
            );
        }
    }

    pub(super) fn finish(mut self, device_lost: bool) {
        let Some(mut writer) = self.writer.take() else {
            return;
        };
        let built = self.cache.pipelines_built();
        let stopped = if built > 0 && !device_lost {
            let cache = Arc::clone(&self.cache);
            writer.replace_from_and_stop(move || read_cache_bytes(&cache))
        } else {
            writer.stop()
        };
        if let Err(failure) = stopped {
            log::warn!(
                "the thread that writes the pipeline cache failed, so the app may build its GPU \
                 pipelines anew at the next start; the cause: {}. {}",
                message_chain(&failure),
                NextStep::ReportTheFailure
            );
        }
    }
}

impl Drop for PersistedPipelineCache {
    fn drop(&mut self) {
        let Some(mut writer) = self.writer.take() else {
            return;
        };
        if let Err(failure) = writer.stop() {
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
