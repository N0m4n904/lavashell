// SPDX-License-Identifier: GPL-3.0-only
use crate::choreographer_actor::ChoreographerInput;
use crate::scene_item::{SceneFrame, SceneItem};
use crate::scene_pipeline::{BuilderObserver, BuilderReport, BuiltSurface};
use crate::scheduler::FrameSequence;
use lavashell_actor::{Actor, Closed, Flow, Merge, MergeEffect, Sender};
use lavashell_core::scene::tree::ApplyError;
use lavashell_core::scene::{ChangeSink, SceneBuilder};
use lavashell_core::surface::{SurfaceId, SurfaceState};
use std::collections::BTreeMap;
use std::sync::Arc;

pub(crate) enum BuilderInput {
    Frames(Vec<(SurfaceId, SceneFrame)>),
    Retire(SurfaceId),
}

impl Merge for BuilderInput {
    type Key = ();

    fn effect(&self) -> MergeEffect<()> {
        MergeEffect::Appends
    }
}

pub(crate) struct BuilderActor {
    scenes: BTreeMap<SurfaceId, Scene>,
    choreographer: Sender<ChoreographerInput>,
    observer: BuilderObserver,
}

#[derive(Default)]
struct Scene {
    builder: SceneBuilder,
    sequence: Option<FrameSequence>,
    state: SurfaceState,
    latest: Arc<BuiltSurface>,
    stale: bool,
}

struct Applied {
    scene: Result<Option<usize>, ApplyError>,
    state_changed: bool,
}

impl BuilderActor {
    pub(crate) fn new(
        choreographer: Sender<ChoreographerInput>,
        observer: BuilderObserver,
    ) -> Self {
        Self {
            scenes: BTreeMap::new(),
            choreographer,
            observer,
        }
    }
}

impl Actor for BuilderActor {
    type Input = BuilderInput;
    type Error = ApplyError;

    fn handle(&mut self, input: BuilderInput) -> Result<Flow, ApplyError> {
        let frames = match input {
            BuilderInput::Frames(frames) => frames,
            BuilderInput::Retire(surface) => {
                let _retired_scene_is_not_needed = self.scenes.remove(&surface);
                return Ok(Flow::Continue);
            }
        };
        let mut reports = Vec::new();
        let mut sizes = Vec::new();
        for (surface, frame) in frames {
            let sequence = frame.end;
            let scene = self.scenes.entry(surface).or_default();
            let Applied {
                scene: built,
                state_changed,
            } = scene.apply(frame);
            let publish = state_changed || matches!(built, Ok(Some(_)));
            let state_only = matches!((sequence, &built), (None, Ok(None))) && state_changed;
            match built {
                Ok(Some(size)) => sizes.push((surface, size)),
                Ok(None) => {}
                Err(error) if scene.builder.is_empty() => return Err(error),
                Err(error) => reports.push(BuilderReport::Restart { surface, error }),
            }
            if publish {
                scene.latest = Arc::new(scene.built());
            }
            let built = Arc::clone(&scene.latest);
            let report = if state_only {
                BuilderReport::StateChanged { surface, built }
            } else {
                BuilderReport::Built {
                    surface,
                    sequence,
                    built,
                }
            };
            reports.push(report);
        }
        let observed = reports.into_iter().try_for_each(&mut self.observer);
        if observed.is_err() {
            return Ok(Flow::Stop);
        }
        if let Err(Closed) = self.choreographer.deliver(ChoreographerInput::Ask(sizes)) {
            log::debug!(
                "the choreographer ended before the scene builder asked it for the next frames"
            );
        }
        Ok(Flow::Continue)
    }
}

impl Drop for BuilderActor {
    fn drop(&mut self) {
        if let Err(Closed) = self.choreographer.deliver(ChoreographerInput::Stop) {
            log::debug!("the choreographer ended before the scene builder");
        }
    }
}

impl Scene {
    fn apply(&mut self, frame: SceneFrame) -> Applied {
        let builds = frame.restart || !self.stale;
        let mut scene_changed = frame.restart;
        let mut state_changed = false;
        let mut built = if frame.restart {
            (self.builder.restart()).and_then(|()| self.builder.remove_namespaces())
        } else {
            Ok(())
        };
        for item in frame.items {
            match item {
                SceneItem::Surface(change) => {
                    state_changed = true;
                    self.state.apply(change);
                }
                SceneItem::Scene(change) => {
                    scene_changed = true;
                    if builds && built.is_ok() {
                        built = change.apply(&mut self.builder);
                    }
                }
            }
        }
        if !builds || !scene_changed {
            return Applied {
                scene: Ok(None),
                state_changed,
            };
        }
        let built = built.and_then(|()| self.builder.end_frame());
        self.stale = built.is_err();
        if built.is_ok() {
            self.sequence = frame.end;
        }
        Applied {
            scene: built.map(|()| Some(self.builder.size())),
            state_changed,
        }
    }

    fn built(&self) -> BuiltSurface {
        BuiltSurface {
            sequence: self.sequence,
            scene: self.builder.snapshot(),
            state: self.state.clone(),
        }
    }
}

#[cfg(test)]
mod tests;
