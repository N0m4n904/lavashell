// SPDX-License-Identifier: GPL-3.0-only
use super::StateError;
use crate::vulkan::{
    CompletedScene, SCENE_COLOR, SceneCompletion, SceneImage, SceneMailbox, SceneSource,
    VulkanRenderer,
};
use lavashell_core::prelude::ScaledViewport;
use lavashell_draw::ExternalImageId;
use lavashell_error_chain::message_chain;
use lavashell_error_chain::next_step::{NamesNextStep, NextStep};
use lavashell_renderer::SceneFrame;
use std::sync::Arc;
use std::time::Duration;

pub(super) struct SceneImages {
    source: Box<dyn SceneSource>,
    mailbox: Option<SceneMailbox<SceneImage, SceneCompletion>>,
    image: ExternalImageId,
    rejected: bool,
}

pub(super) struct ShownScene {
    pub image: ExternalImageId,
    pub scene: Arc<CompletedScene<SceneImage>>,
}

impl ShownScene {
    pub fn frame(&self) -> SceneFrame {
        SceneFrame {
            image: self.image.clone(),
            generation: self.scene.generation,
            color: SCENE_COLOR,
        }
    }
}

impl SceneImages {
    pub fn new(source: Box<dyn SceneSource>) -> Self {
        Self {
            source,
            mailbox: None,
            image: ExternalImageId::unique(),
            rejected: false,
        }
    }

    pub fn shown(&self) -> Option<ShownScene> {
        let scene = self.mailbox.as_ref()?.latest()?;
        Some(ShownScene {
            image: self.image.clone(),
            scene,
        })
    }

    pub fn wake(&self) -> Option<Duration> {
        (self.mailbox.as_ref())
            .filter(|mailbox| mailbox.can_publish())
            .map(|_| self.source.next_deadline())
    }

    pub fn tick(
        &mut self,
        gpu: &mut VulkanRenderer,
        now: Duration,
        scaled_viewport: ScaledViewport,
        frames_in_flight: Option<usize>,
    ) -> Result<(), StateError> {
        (gpu.poll_scene_imports()).map_err(StateError::ReleaseSceneImports)?;
        if let Some(capacity) = frames_in_flight {
            match &mut self.mailbox {
                Some(mailbox) => mailbox.set_capacity(capacity),
                None => self.mailbox = Some(SceneMailbox::new(capacity)),
            }
        }
        let Some(mailbox) = &mut self.mailbox else {
            return Ok(());
        };
        (mailbox.poll(|completion| completion.status(gpu.queue_mut())))
            .map_err(StateError::SceneCompletion)?;
        if now >= self.source.next_deadline() && mailbox.can_publish() {
            let produced = match self.source.produce(gpu, now, scaled_viewport) {
                Ok(produced) => {
                    self.rejected = false;
                    produced
                }
                Err(error) => {
                    let error = StateError::ProduceScene(error);
                    if !gpu.queue_mut().is_lost() && error.next_step() == NextStep::ChangeTheScene {
                        if !std::mem::replace(&mut self.rejected, true) {
                            log::error!(
                                "cannot advance the embedded scene: {}",
                                message_chain(&error)
                            );
                        }
                        return Ok(());
                    }
                    return Err(error);
                }
            };
            if let Some(pending) = produced {
                (mailbox.publish(pending.scene, pending.completion))
                    .map_err(StateError::PublishScene)?;
                (mailbox.poll(|completion| completion.status(gpu.queue_mut())))
                    .map_err(StateError::SceneCompletion)?;
            }
        }
        Ok(())
    }
}
