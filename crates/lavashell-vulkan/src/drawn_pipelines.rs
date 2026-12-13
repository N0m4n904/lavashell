// SPDX-License-Identifier: GPL-3.0-only
use lavashell_actor::Latest;
use std::sync::Arc;

#[derive(Default)]
pub struct OfferedDrawnPipelines {
    stored: Option<Vec<u8>>,
    recorded: RecordedDrawnPipelines,
}

#[derive(Clone, Default)]
pub struct RecordedDrawnPipelines {
    latest: Arc<Latest<Vec<u8>>>,
}

impl OfferedDrawnPipelines {
    pub fn offer(&mut self, stored: Vec<u8>) {
        self.stored = Some(stored);
    }

    #[must_use]
    pub fn stored(&self) -> Option<&[u8]> {
        self.stored.as_deref()
    }

    #[must_use]
    pub const fn recorded(&self) -> &RecordedDrawnPipelines {
        &self.recorded
    }
}

impl RecordedDrawnPipelines {
    pub fn publish(&self, manifest: Vec<u8>) {
        self.latest.publish(manifest);
    }

    #[must_use]
    pub fn take(&self) -> Option<Vec<u8>> {
        self.latest.take().map(Arc::unwrap_or_clone)
    }
}
