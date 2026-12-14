// SPDX-License-Identifier: GPL-3.0-only

use super::extract::ExtractedOverlay;
use crate::{Error, ShowFrameError};
use bevy::prelude::*;
use lavashell_actor::{
    ActorHome, Closed, Latest, Merge, MergeEffect, Receiver, SystemClock, mailbox,
};
use lavashell_core::frame::FrameTime;
use lavashell_core::geometry::Viewport;
use lavashell_core::scene::tree::ApplyError;
use lavashell_core::surface::{SurfaceId, SurfaceIds};
use lavashell_core::view::frame_into_at;
use lavashell_core::view::{FrameError, TextMeasurer, View};
use lavashell_error_chain::message_chain;
use lavashell_runtime::scene_pipeline::{BuilderReport, BuiltSurface, ScenePipeline};
use lavashell_runtime::scheduler::FrameSequence;
use std::collections::BTreeMap;
use std::sync::Arc;

struct BuiltUpdate(Arc<BuiltSurface>);

impl Merge for BuiltUpdate {
    type Key = ();

    fn effect(&self) -> MergeEffect<()> {
        MergeEffect::Overwrites(())
    }
}

#[derive(Resource)]
pub struct OverlayFrame {
    surface: SurfaceId,
    scene: ScenePipeline,
    built_reports: Receiver<BuiltUpdate>,
    latest_built: Option<Arc<BuiltSurface>>,
    restart: Arc<Latest<ApplyError>>,
    sent: BTreeMap<FrameSequence, SentFrame>,
    pub sequence: u64,
}

#[derive(Clone, Copy)]
pub(super) struct SentFrame {
    pub(super) sequence: u64,
    pub(super) viewport: Viewport,
    pub(super) timing: FrameTime,
}

impl OverlayFrame {
    fn start() -> Result<Self, Error> {
        let (built_sender, built_reports) = mailbox();
        let restart = Arc::new(Latest::new());
        let published = Arc::clone(&restart);
        let observer = move |report: BuilderReport| -> Result<(), Closed> {
            match report {
                BuilderReport::Built { built, .. } | BuilderReport::StateChanged { built, .. } => {
                    built_sender.deliver(BuiltUpdate(built))?;
                }
                BuilderReport::Restart { error, .. } => {
                    published.publish(error);
                }
            }
            Ok(())
        };
        Ok(Self {
            surface: SurfaceIds::default()
                .next_id()
                .map_err(Error::NumberOverlaySurface)?,
            scene: ScenePipeline::start(
                &ActorHome::Threads,
                Box::new(observer),
                &SystemClock::start(),
            )
            .map_err(Error::StartScene)?,
            built_reports,
            latest_built: None,
            restart,
            sent: BTreeMap::new(),
            sequence: 0,
        })
    }

    fn drain_built(&mut self) {
        if let Ok(arrived) = self.built_reports.take_arrived()
            && let Some(BuiltUpdate(built)) = arrived.into_iter().last()
        {
            self.latest_built = Some(built);
        }
    }

    #[must_use]
    pub fn needs_frame(&self, view: &View) -> bool {
        view.needs_frame() || self.restart.read().is_some()
    }

    pub fn show_frame_at(
        &mut self,
        view: &mut View,
        viewport: Viewport,
        text: &mut impl TextMeasurer,
        timing: FrameTime,
    ) -> Result<(), ShowFrameError> {
        if let Some(error) = self.restart.take() {
            self.scene.restart_view(self.surface, view, &error);
        }
        let end = FrameSequence(self.sent.last_key_value().map_or(0, |(last, _)| last.0 + 1));
        let mut sink = self.scene.sink(self.surface, Some(end));
        let failures = match frame_into_at(view, viewport, text, timing, &mut sink) {
            Ok(failures) => failures,
            Err(FrameError::Mirror(error)) => return Err(ShowFrameError::Mirror(error)),
            Err(FrameError::Packet(error)) => return Err(ShowFrameError::Packet(error)),
            Err(FrameError::NumberSceneNode(error)) => {
                return Err(ShowFrameError::NumberSceneNode(error));
            }
            Err(FrameError::ChildIndex(error)) => return Err(ShowFrameError::ChildIndex(error)),
            Err(FrameError::Sink(Closed)) => {
                return Err(match self.scene.wait_for_stop() {
                    Err(failure) => ShowFrameError::Scene(failure),
                    Ok(()) => ShowFrameError::SceneStopped,
                });
            }
        };
        for failure in failures {
            log::error!("{}", message_chain(failure));
        }
        self.drain_built();
        if let Some(built) = self.latest_built.as_ref().and_then(|built| built.sequence) {
            self.sent = self.sent.split_off(&built);
        }
        let sent = SentFrame {
            sequence: self.sequence,
            viewport,
            timing,
        };
        let _earlier_frame_with_the_same_end_is_superseded = self.sent.insert(end, sent);
        Ok(())
    }

    pub(super) fn extracted(&mut self) -> ExtractedOverlay {
        self.drain_built();
        let built = self
            .latest_built
            .clone()
            .unwrap_or_else(BuiltSurface::empty);
        let sent = (built.sequence).and_then(|sequence| self.sent.get(&sequence).copied());
        ExtractedOverlay {
            surface: self.surface,
            sent,
            built,
        }
    }
}

pub(super) struct StartOverlayScene;

impl Command<Result<(), Error>> for StartOverlayScene {
    fn apply(self, world: &mut World) -> Result<(), Error> {
        world.insert_resource(OverlayFrame::start()?);
        Ok(())
    }
}

#[cfg(test)]
mod tests;
