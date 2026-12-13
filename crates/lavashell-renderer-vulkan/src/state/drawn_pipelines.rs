// SPDX-License-Identifier: GPL-3.0-only
use lavashell_error_chain::message_chain;
use lavashell_error_chain::next_step::{NamesNextStep, NextStep};
use lavashell_platform::{CacheError, CacheSlot, CacheWriter};
use lavashell_vulkan::{OfferedDrawnPipelines, RecordedDrawnPipelines};

pub(super) struct StoredDrawnPipelines {
    slot: CacheSlot,
    bytes: Option<Vec<u8>>,
}

pub(super) struct PersistedDrawnPipelines {
    recorded: RecordedDrawnPipelines,
    writer: CacheWriter,
}

impl StoredDrawnPipelines {
    pub(super) fn read(slot: CacheSlot) -> Self {
        let bytes = slot.read().unwrap_or_else(|failure| {
            log::warn!(
                "the drawn pipelines cache entry cannot be used, so the renderer builds its \
                 pipelines on demand; the cause: {}. {}",
                message_chain(&failure),
                failure.next_step()
            );
            None
        });
        Self { slot, bytes }
    }

    pub(super) fn offer(&self, offered: &mut OfferedDrawnPipelines) {
        if let Some(bytes) = &self.bytes {
            offered.offer(bytes.clone());
        }
    }

    pub(super) fn open(self, offered: &OfferedDrawnPipelines) -> Option<PersistedDrawnPipelines> {
        match CacheWriter::start(self.slot, self.bytes, warn_of_failed_write) {
            Ok(writer) => Some(PersistedDrawnPipelines {
                recorded: offered.recorded().clone(),
                writer,
            }),
            Err(failure) => {
                log::warn!(
                    "the renderer cannot start the thread that writes its drawn pipelines \
                     manifest, so it builds its pipelines on demand at the next start; the cause: \
                     {}. {}",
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
        "the drawn pipelines cache entry cannot be written, so the app builds its pipelines on \
         demand at the next start; the cause: {}. {next_step}",
        message_chain(failure)
    );
}

impl PersistedDrawnPipelines {
    pub(super) fn flush(&self) {
        let Some(manifest) = self.recorded.take() else {
            return;
        };
        if let Err(stopped) = self.writer.replace(manifest) {
            log::warn!(
                "the renderer cannot hand its drawn pipelines manifest to be written, so the app \
                 builds its pipelines on demand at the next start; the cause: {}. {}",
                message_chain(stopped),
                NextStep::ReportTheFailure
            );
        }
    }
}

impl Drop for PersistedDrawnPipelines {
    fn drop(&mut self) {
        let stopped = match self.recorded.take() {
            Some(last) => self.writer.replace_and_stop(last),
            None => self.writer.stop(),
        };
        if let Err(failure) = stopped {
            log::warn!(
                "the thread that writes the drawn pipelines manifest failed, so the app may build \
                 its pipelines on demand at the next start; the cause: {}. {}",
                message_chain(&failure),
                NextStep::ReportTheFailure
            );
        }
    }
}

#[cfg(test)]
mod tests;
