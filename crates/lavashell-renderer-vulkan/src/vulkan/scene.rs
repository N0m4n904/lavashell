// SPDX-License-Identifier: GPL-3.0-only

use super::{CompletedScene, Completion, SceneImage, VulkanRenderer};
use crate::Error;
use lavashell_core::prelude::ScaledViewport;
use lavashell_renderer::CompletionStatus;
use lavashell_vulkan::DeviceQueue;
use std::time::Duration;

pub struct SceneCompletion(Option<Completion>);

impl SceneCompletion {
    pub(super) fn already_written() -> Self {
        Self(None)
    }

    pub fn status(&self, queue: &mut DeviceQueue) -> Result<CompletionStatus, Error> {
        self.0
            .as_ref()
            .map_or(Ok(CompletionStatus::Complete), |completion| {
                completion.status(queue)
            })
    }
}

pub struct PendingScene {
    pub scene: CompletedScene<SceneImage>,
    pub completion: SceneCompletion,
}

pub trait SceneSource {
    fn next_deadline(&self) -> Duration;

    fn produce(
        &mut self,
        gpu: &mut VulkanRenderer,
        now: Duration,
        scaled_viewport: ScaledViewport,
    ) -> Result<Option<PendingScene>, Error>;
}
