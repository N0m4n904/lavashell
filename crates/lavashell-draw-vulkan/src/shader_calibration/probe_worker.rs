// SPDX-License-Identifier: GPL-3.0-only
mod probing;

use super::probe_scenes::{PROBE_FRAME, PROBE_SIDE, ProbeScene, ProbeSize};
use crate::frame_slots::FrameCompletion;
use crate::output_encode::OutputTexels;
use crate::pipelines::PipelineKey;
use crate::surface_state::created;
use crate::{VulkanDrawBackend, VulkanDrawError};
use ash::vk;
use lavashell_actor::{Actor, Closed, Flow, Merge, MergeEffect, Sender};
use lavashell_draw::{DrawError, ExecutionPlan};
use lavashell_draw_gpu::CostTable;
use lavashell_draw_shaders::Partition;
use lavashell_error_chain::message_chain;
use lavashell_vulkan::{Commands, Device, GraphicsPipeline, Image, ImageDescription, RenderTarget};
use probing::{FrameTiming, ProbeFrame, Probing};
use std::collections::HashMap;
use std::collections::hash_map::Entry;
use std::num::TryFromIntError;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

pub(crate) enum ProbeRequest {
    Tick {
        gpu_headroom: Option<Duration>,
    },
    Prebuild {
        partition: Arc<Partition>,
        keys: Vec<PipelineKey>,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) enum ProbeRequestKind {
    Tick,
    Prebuild,
}

pub(crate) enum ProbeReply {
    Calibrated(CostTable),
    Prebuilt {
        partition: Arc<Partition>,
        pipelines: Vec<(PipelineKey, Arc<GraphicsPipeline>)>,
    },
}

#[derive(Debug, thiserror::Error)]
pub(crate) enum ProbeFailure {
    #[error("a probe frame cannot be drawn")]
    Draw(#[from] DrawError),
    #[error("the device times its frames but reported no time for a probe frame")]
    MissingTiming,
    #[error(
        "the device does not time its frames, and the probe did not wait for its frame to \
         finish, so the time of the frame is unknown"
    )]
    UnawaitedFrame,
    #[error("a probe frame was measured to take no time")]
    ZeroFrameTime,
    #[error("a probe pair has no sample from a finished round")]
    MissingSamples,
    #[error("a probe count or time is beyond the range of its type")]
    Range(#[from] TryFromIntError),
    #[error("the renderer that asked for the calibration is gone")]
    RendererGone(#[from] Closed),
}

const PROBE_TEXELS: OutputTexels = OutputTexels::Rgba8;
const PROBE_COLOR_SPACE: vk::ColorSpaceKHR = vk::ColorSpaceKHR::SRGB_NONLINEAR;
const PROBE_RESTING: vk::ImageLayout = vk::ImageLayout::COLOR_ATTACHMENT_OPTIMAL;

struct ProbeSession {
    probing: Probing,
    target: RenderTarget,
    plans: HashMap<ProbeScene, (ProbeSize, ExecutionPlan)>,
}

enum ProbeSessionState {
    Unstarted,
    Active(Box<ProbeSession>),
    Finished,
}

pub(crate) struct ProbeWorker {
    backend: VulkanDrawBackend,
    session: ProbeSessionState,
    replies: Sender<ProbeReply>,
    cancelled: Arc<AtomicBool>,
}

impl Merge for ProbeRequest {
    type Key = ProbeRequestKind;

    fn effect(&self) -> MergeEffect<Self::Key> {
        MergeEffect::Overwrites(match self {
            Self::Tick { .. } => ProbeRequestKind::Tick,
            Self::Prebuild { .. } => ProbeRequestKind::Prebuild,
        })
    }
}

impl Merge for ProbeReply {
    type Key = ();

    fn effect(&self) -> MergeEffect<Self::Key> {
        MergeEffect::Appends
    }
}

fn probe_target(device: &Arc<Device>) -> Result<RenderTarget, VulkanDrawError> {
    let image = created(Image::new(
        device,
        &ImageDescription {
            format: PROBE_TEXELS.format().format(),
            extent: vk::Extent2D {
                width: PROBE_SIDE,
                height: PROBE_SIDE,
            },
            usage: vk::ImageUsageFlags::COLOR_ATTACHMENT,
        },
    ))?;
    let mut recording = created(Commands::new(device).and_then(Commands::record))?;
    created(recording.discard(&image, PROBE_RESTING))?;
    let (submitted, target) = created((recording.finish()).and_then(|recorded| {
        recorded.submit_as_render_target(&image, PROBE_RESTING, PROBE_COLOR_SPACE)
    }))?;
    drop(created(submitted.reclaim())?);
    Ok(target)
}

fn clock_floor(device: &Arc<Device>) -> Result<Duration, ProbeFailure> {
    let min_ticks = Probing::clock_floor_ticks()?;
    let nanosecond_floor = Duration::from_nanos(min_ticks);
    match device.timestamp_clock() {
        Ok(clock) => match clock.duration_of_ticks(min_ticks) {
            Ok(duration) => Ok(duration.max(nanosecond_floor)),
            Err(failure) => {
                log::info!(
                    "the draw backend uses nanosecond timing resolution for shader calibration, \
                     since the GPU timestamp period cannot be scaled: {}",
                    message_chain(&failure)
                );
                Ok(nanosecond_floor)
            }
        },
        Err(failure) => {
            log::info!(
                "the draw backend calibrates its shader groups with submission wall times, since \
                 GPU timestamps are unavailable: {}",
                message_chain(&failure)
            );
            Ok(nanosecond_floor)
        }
    }
}

impl ProbeSession {
    fn new(device: &Arc<Device>) -> Result<Self, ProbeFailure> {
        let clock_floor = clock_floor(device)?;
        Ok(Self {
            probing: Probing::new(clock_floor),
            target: probe_target(device).map_err(DrawError::from)?,
            plans: HashMap::new(),
        })
    }

    fn draw(
        &mut self,
        backend: &mut VulkanDrawBackend,
        frame: ProbeFrame,
    ) -> Result<FrameTiming, ProbeFailure> {
        backend.route_by(Arc::new(frame.partition()));
        let scene = frame.scene();
        let size = frame.size();
        let plan = match self.plans.entry(scene) {
            Entry::Occupied(existing) if existing.get().0 == size => &existing.into_mut().1,
            Entry::Occupied(mut existing) => {
                *existing.get_mut() = (size, scene.plan(size)?);
                &existing.into_mut().1
            }
            Entry::Vacant(missing) => &missing.insert((size, scene.plan(size)?)).1,
        };
        let drawn = backend.draw_frame(&mut self.target, plan, FrameCompletion::Awaited)?;
        let wall = drawn.submitted_until_finished;
        match drawn.completed.timings {
            Ok(timings) => (timings.finished.iter())
                .filter(|finished| finished.frame == timings.drawn)
                .flat_map(|finished| &finished.passes)
                .find(|pass| pass.label == PROBE_FRAME)
                .map(|pass| FrameTiming {
                    gpu: pass.elapsed,
                    wall,
                })
                .ok_or(ProbeFailure::MissingTiming),
            Err(_untimed_frames_take_the_time_from_submission_until_finished) => {
                let elapsed = wall.ok_or(ProbeFailure::UnawaitedFrame)?;
                Ok(FrameTiming {
                    gpu: elapsed,
                    wall: Some(elapsed),
                })
            }
        }
    }
}

impl ProbeWorker {
    pub(crate) const fn start(
        backend: VulkanDrawBackend,
        replies: Sender<ProbeReply>,
        cancelled: Arc<AtomicBool>,
    ) -> Self {
        Self {
            backend,
            session: ProbeSessionState::Unstarted,
            replies,
            cancelled,
        }
    }

    fn should_stop(&self) -> bool {
        self.cancelled.load(Ordering::Acquire) || self.backend.resources.device.is_lost()
    }

    fn ensure_session(&mut self) -> Result<(), ProbeFailure> {
        if matches!(self.session, ProbeSessionState::Unstarted) {
            let started = ProbeSession::new(&self.backend.resources.device)?;
            self.session = ProbeSessionState::Active(Box::new(started));
        }
        Ok(())
    }

    fn probe_once(&mut self, gpu_headroom: Option<Duration>) -> Result<Flow, ProbeFailure> {
        if self.should_stop() {
            return Ok(Flow::Stop);
        }
        self.ensure_session()?;
        let ProbeSessionState::Active(session) = &mut self.session else {
            return Ok(Flow::Continue);
        };
        session.probing.observe_gpu_headroom(gpu_headroom);
        let Some(frame) = session.probing.next_frame() else {
            return Ok(Flow::Continue);
        };
        let time = session.draw(&mut self.backend, frame)?;
        let Some(table) = session.probing.record(time)? else {
            return Ok(Flow::Continue);
        };
        if let ProbeSessionState::Active(finished) =
            std::mem::replace(&mut self.session, ProbeSessionState::Finished)
        {
            self.backend.retire_surface(finished.target.key());
        }
        self.replies.deliver(ProbeReply::Calibrated(table))?;
        Ok(Flow::Continue)
    }

    fn prebuild(
        &mut self,
        partition: Arc<Partition>,
        keys: Vec<PipelineKey>,
    ) -> Result<Flow, ProbeFailure> {
        for &key in &keys {
            if self.should_stop() {
                return Ok(Flow::Stop);
            }
            self.backend.pipelines_mut().prepare([key])?;
        }
        let pipelines = self.backend.pipelines().built(keys);
        self.replies.deliver(ProbeReply::Prebuilt {
            partition,
            pipelines,
        })?;
        Ok(Flow::Continue)
    }
}

impl Actor for ProbeWorker {
    type Input = ProbeRequest;
    type Error = ProbeFailure;

    fn handle(&mut self, input: ProbeRequest) -> Result<Flow, ProbeFailure> {
        match input {
            ProbeRequest::Tick { gpu_headroom } => self.probe_once(gpu_headroom),
            ProbeRequest::Prebuild { partition, keys } => self.prebuild(partition, keys),
        }
    }
}

#[cfg(test)]
mod tests;
