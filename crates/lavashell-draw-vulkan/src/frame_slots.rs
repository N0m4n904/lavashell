// SPDX-License-Identifier: GPL-3.0-only
use crate::error::{BackendStep, VulkanDrawError};
use crate::frame_texture_sets::{FrameTextureSets, ReservedTextureSets, TextureLayout};
use crate::pipelines::{Pipelines, SetLayouts};
use crate::resources::{GrowingBuffer, ReservedSets, SetPool};
use crate::steps::{FrameData, Step};
use lavashell_draw::{DrawError, FrameId, FrameTimings, FramesInFlight, PassTiming, TimingLabel};
use lavashell_draw_gpu::{BufferGrowth, CountedValue, TimedSpan};
use lavashell_draw_shaders::ShaderResource;
use lavashell_vulkan::{
    Buffer, Commands, DescriptorSet, Device, DeviceQueue, ExternalSampling, GpuTimer, ImageView,
    SpanTime, Submitted, TimestampClock,
};
use std::collections::{HashMap, HashSet, VecDeque};
use std::num::NonZeroU32;
use std::sync::Arc;
use std::time::Duration;

pub(crate) struct PreparedBindings {
    frame_set: Arc<DescriptorSet>,
    words: Arc<Buffer>,
    counts: SetCounts,
}

pub(crate) struct FrameBindings<'pool> {
    pub(crate) frame_set: Arc<DescriptorSet>,
    pub(crate) words: Arc<Buffer>,
    pub(crate) textures: FrameTextureSets<'pool>,
    pub(crate) blur: ReservedSets<'pool>,
}

#[derive(Default)]
struct SetCounts {
    textures: usize,
    single_image: usize,
    external: HashMap<ExternalSampling, usize>,
    blur: usize,
}

struct BoundFrameSet {
    set: Arc<DescriptorSet>,
    space: Arc<Buffer>,
}

struct FrameBuffers {
    instance_order: GrowingBuffer,
    staged: GrowingBuffer,
    frame_set: Option<BoundFrameSet>,
}

struct SetPools {
    frame: SetPool,
    textures: SetPool,
    single_image: SetPool,
    external: HashMap<ExternalSampling, SetPool>,
    blur: SetPool,
}

pub(crate) struct FrameTimer {
    pub(crate) timer: Arc<GpuTimer>,
    pub(crate) whole_frame_span: Option<u32>,
}

struct ReclaimedSlot {
    commands: Commands,
    timings: Option<FrameTimings>,
    whole_frame_gpu: Option<Duration>,
}

struct SlotTimes {
    frame: FrameId,
    labels: Vec<TimingLabel>,
    whole_frame_span: Option<u32>,
    timer: Option<Arc<GpuTimer>>,
}

pub(crate) struct FrameSlot {
    buffers: FrameBuffers,
    pools: SetPools,
    timer: Option<Arc<GpuTimer>>,
    times: Option<SlotTimes>,
    frame: u64,
}

pub(crate) const FRAMES_IN_FLIGHT: usize = 2;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum FrameCompletion {
    Submitted,
    Awaited,
}

#[derive(Default)]
pub(crate) struct FrameSlots {
    idle: VecDeque<(Commands, FrameSlot)>,
    in_flight: VecDeque<(Submitted, FrameSlot)>,
    finished_timings: Vec<FrameTimings>,
    finished_app_frame_gpu: Vec<Duration>,
    taken: u64,
}

impl SetCounts {
    fn of(steps: &[Step]) -> Self {
        let mut counts = Self::default();
        let mut over_no_layer = HashSet::new();
        for step in steps {
            for run in step.runs() {
                let Some(layout) = TextureLayout::of(run) else {
                    continue;
                };
                let reads_destination = run.route.reads_destination();
                if run.shading.samples_a_layer()
                    || over_no_layer.insert((layout, run.mask, &run.image, reads_destination))
                {
                    counts.add(layout);
                }
            }
            counts.single_image += step.copy_passes();
            counts.blur += (step.blurs().into_iter())
                .map(|job| job.pass_sequence().len())
                .sum::<usize>();
        }
        counts
    }

    fn add(&mut self, layout: TextureLayout) {
        match layout {
            TextureLayout::Textures => self.textures += 1,
            TextureLayout::External(sampling) => *self.external.entry(sampling).or_default() += 1,
        }
    }
}

impl SetPools {
    fn reset_per_frame(&mut self) -> Result<(), VulkanDrawError> {
        self.textures.reset()?;
        self.single_image.reset()?;
        for pool in self.external.values_mut() {
            pool.reset()?;
        }
        self.blur.reset()
    }
}

fn waited<T>(result: Result<T, lavashell_vulkan::Error>) -> Result<T, VulkanDrawError> {
    result.map_err(VulkanDrawError::at(BackendStep::WaitForFrame))
}

impl FrameSlot {
    fn new(sets: &SetLayouts) -> Self {
        let pool = |layout: &Arc<_>| SetPool::new(Arc::clone(layout));
        Self {
            buffers: FrameBuffers {
                instance_order: GrowingBuffer::storage(),
                staged: GrowingBuffer::staging(),
                frame_set: None,
            },
            pools: SetPools {
                frame: pool(&sets.frame),
                textures: pool(&sets.textures),
                single_image: pool(&sets.single_image),
                external: HashMap::new(),
                blur: pool(&sets.blur),
            },
            timer: None,
            times: None,
            frame: 0,
        }
    }

    pub(crate) fn time(
        &mut self,
        frame: FrameId,
        clock: &TimestampClock,
        spans: &[TimedSpan],
        measure_whole_frame: bool,
    ) -> Result<Option<FrameTimer>, VulkanDrawError> {
        let labels = spans.iter().map(|span| span.label).collect();
        let total = spans.len() + usize::from(measure_whole_frame);
        let count =
            u32::try_from(total).map_err(VulkanDrawError::range(CountedValue::TimedSpans))?;
        let user_count = count - u32::from(measure_whole_frame);
        let whole_frame_span = measure_whole_frame.then_some(user_count);
        let Some(needed) = NonZeroU32::new(count) else {
            self.times = Some(SlotTimes {
                frame,
                labels,
                whole_frame_span: None,
                timer: None,
            });
            return Ok(None);
        };
        let timer = match self.timer.take() {
            Some(timer) if timer.spans() >= needed => timer,
            _ => Arc::new(
                GpuTimer::new(clock, needed)
                    .map_err(VulkanDrawError::at(BackendStep::TimePasses))?,
            ),
        };
        self.timer = Some(Arc::clone(&timer));
        self.times = Some(SlotTimes {
            frame,
            labels,
            whole_frame_span,
            timer: Some(Arc::clone(&timer)),
        });
        Ok(Some(FrameTimer {
            timer,
            whole_frame_span,
        }))
    }

    fn finish_timed(
        frame: FrameId,
        labels: Vec<TimingLabel>,
        whole_frame_span: Option<u32>,
        span_times: Vec<SpanTime>,
    ) -> Result<(Option<FrameTimings>, Option<Duration>), VulkanDrawError> {
        if span_times.contains(&SpanTime::Unavailable) {
            log::warn!(
                "GPU timestamp queries for frame {frame:?} were unavailable after its fence signaled; discarding frame timings"
            );
            return Ok((None, None));
        }
        let whole_frame_gpu = whole_frame_span
            .and_then(|span| usize::try_from(span).ok())
            .and_then(|index| span_times.get(index))
            .and_then(|span_time| match span_time {
                SpanTime::Elapsed(elapsed) => Some(*elapsed),
                SpanTime::Unstamped | SpanTime::Unavailable => None,
            });
        let passes = (labels.into_iter().zip(span_times))
            .map(|(label, span_time)| match span_time {
                SpanTime::Elapsed(elapsed) => Ok(PassTiming { label, elapsed }),
                SpanTime::Unstamped | SpanTime::Unavailable => {
                    Err(VulkanDrawError::UnstampedPass { label })
                }
            })
            .collect::<Result<_, _>>()?;
        Ok((Some(FrameTimings { frame, passes }), whole_frame_gpu))
    }

    fn reclaim(
        &mut self,
        queue: &mut DeviceQueue,
        submitted: Submitted,
    ) -> Result<ReclaimedSlot, VulkanDrawError> {
        let Some(SlotTimes {
            frame,
            labels,
            whole_frame_span,
            timer,
        }) = self.times.take()
        else {
            let commands = waited(queue.wait_for(submitted))?;
            self.pools.reset_per_frame()?;
            return Ok(ReclaimedSlot {
                commands,
                timings: None,
                whole_frame_gpu: None,
            });
        };
        let Some(timer) = timer else {
            let commands = waited(queue.wait_for(submitted))?;
            self.pools.reset_per_frame()?;
            let passes = Vec::new();
            return Ok(ReclaimedSlot {
                commands,
                timings: Some(FrameTimings { frame, passes }),
                whole_frame_gpu: None,
            });
        };
        let (commands, span_times) = waited(queue.wait_for_timed(submitted, &timer))?;
        self.pools.reset_per_frame()?;
        let (timings, whole_frame_gpu) =
            Self::finish_timed(frame, labels, whole_frame_span, span_times)?;
        Ok(ReclaimedSlot {
            commands,
            timings,
            whole_frame_gpu,
        })
    }

    fn try_reclaim(
        &mut self,
        queue: &mut DeviceQueue,
        submitted: &mut Submitted,
    ) -> Result<Option<ReclaimedSlot>, VulkanDrawError> {
        let timer = self
            .times
            .as_ref()
            .and_then(|times| times.timer.as_ref().map(Arc::clone));
        let reclaimed = match timer {
            Some(timer) => waited(submitted.try_reclaim_timed(queue, &timer))?
                .map(|(commands, span_times)| (commands, Some(span_times))),
            None => waited(submitted.try_reclaim(queue))?.map(|commands| (commands, None)),
        };
        let Some((commands, span_times)) = reclaimed else {
            return Ok(None);
        };
        self.pools.reset_per_frame()?;
        let Some(SlotTimes {
            frame,
            labels,
            whole_frame_span,
            ..
        }) = self.times.take()
        else {
            return Ok(Some(ReclaimedSlot {
                commands,
                timings: None,
                whole_frame_gpu: None,
            }));
        };
        let Some(span_times) = span_times else {
            let passes = Vec::new();
            return Ok(Some(ReclaimedSlot {
                commands,
                timings: Some(FrameTimings { frame, passes }),
                whole_frame_gpu: None,
            }));
        };
        let (timings, whole_frame_gpu) =
            Self::finish_timed(frame, labels, whole_frame_span, span_times)?;
        Ok(Some(ReclaimedSlot {
            commands,
            timings,
            whole_frame_gpu,
        }))
    }

    pub(crate) fn prepare_bindings(
        &mut self,
        device: &Arc<Device>,
        queue: &mut DeviceQueue,
        frame: &FrameData,
        space: &Arc<Buffer>,
    ) -> Result<PreparedBindings, VulkanDrawError> {
        let buffers = &mut self.buffers;
        let (order, growth) = (buffers.instance_order).upload(
            device,
            queue,
            bytemuck::cast_slice(&frame.instance_order),
        )?;
        let frame_set = match &buffers.frame_set {
            Some(bound) if growth == BufferGrowth::Kept && Arc::ptr_eq(&bound.space, space) => {
                Arc::clone(&bound.set)
            }
            Some(_) | None => {
                buffers.frame_set = None;
                let bind = VulkanDrawError::at(BackendStep::BindFrameData);
                self.pools.frame.reset()?;
                let mut set = self.pools.frame.reserve(1)?.allocate()?;
                let tables = [
                    (ShaderResource::FrameWords, space),
                    (ShaderResource::InstanceOrder, &order),
                ];
                for (resource, buffer) in tables {
                    (set.write_storage_buffer(resource.binding().binding, buffer))
                        .map_err(&bind)?;
                }
                let set = Arc::new(set);
                buffers.frame_set = Some(BoundFrameSet {
                    set: Arc::clone(&set),
                    space: Arc::clone(space),
                });
                set
            }
        };
        Ok(PreparedBindings {
            frame_set,
            words: Arc::clone(space),
            counts: SetCounts::of(&frame.steps),
        })
    }

    pub(crate) fn bind_pools(
        &mut self,
        prepared: PreparedBindings,
        pipelines: &Pipelines,
        blank: &Arc<ImageView>,
    ) -> Result<FrameBindings<'_>, VulkanDrawError> {
        let PreparedBindings {
            frame_set,
            words,
            counts,
        } = prepared;
        let missing: Vec<_> = (counts.external.keys())
            .filter(|sampling| !self.pools.external.contains_key(sampling))
            .map(|&sampling| {
                let layout = Arc::clone(pipelines.external().set_layout(sampling)?);
                Ok((sampling, SetPool::new(layout)))
            })
            .collect::<Result<_, VulkanDrawError>>()?;
        self.pools.external.extend(missing);
        let external = (self.pools.external.iter_mut())
            .filter_map(|(&sampling, pool)| {
                let sets = *counts.external.get(&sampling)?;
                Some(pool.reserve(sets).map(|reserved| (sampling, reserved)))
            })
            .collect::<Result<_, VulkanDrawError>>()?;
        let reserved = ReservedTextureSets {
            textures: self.pools.textures.reserve(counts.textures)?,
            single_image: self.pools.single_image.reserve(counts.single_image)?,
            external,
        };
        Ok(FrameBindings {
            frame_set,
            words,
            textures: FrameTextureSets::new(
                Arc::clone(blank),
                Arc::clone(&pipelines.shapes().linear_sampler),
                reserved,
            ),
            blur: self.pools.blur.reserve(counts.blur)?,
        })
    }

    pub(crate) fn stage(
        &mut self,
        device: &Arc<Device>,
        queue: &mut DeviceQueue,
        bytes: &[u8],
    ) -> Result<Arc<Buffer>, VulkanDrawError> {
        let (buffer, _growth_needs_no_rebinding) =
            self.buffers.staged.upload(device, queue, bytes)?;
        Ok(buffer)
    }
}

impl FrameSlots {
    pub(crate) fn take(
        &mut self,
        device: &Arc<Device>,
        queue: &mut DeviceQueue,
        sets: &SetLayouts,
    ) -> Result<(Commands, FrameSlot), VulkanDrawError> {
        let (commands, mut slot) = if let Some(reused) = self.take_least_recently_used(queue)? {
            reused
        } else {
            let commands =
                Commands::new(device).map_err(VulkanDrawError::at(BackendStep::RecordFrame))?;
            (commands, FrameSlot::new(sets))
        };
        slot.frame = self.taken;
        self.taken += 1;
        Ok((commands, slot))
    }

    fn take_least_recently_used(
        &mut self,
        queue: &mut DeviceQueue,
    ) -> Result<Option<(Commands, FrameSlot)>, VulkanDrawError> {
        if self.idle.len() + self.in_flight.len() < FRAMES_IN_FLIGHT {
            return Ok(None);
        }
        if let Some(idle) = self.idle.pop_front() {
            return Ok(Some(idle));
        }
        (self.in_flight.pop_front())
            .map(|(oldest, mut slot)| {
                let reclaimed = slot.reclaim(queue, oldest)?;
                self.finished_timings.extend(reclaimed.timings);
                self.finished_app_frame_gpu
                    .extend(reclaimed.whole_frame_gpu);
                Ok((reclaimed.commands, slot))
            })
            .transpose()
    }

    pub(crate) fn reclaim_finished(
        &mut self,
        queue: &mut DeviceQueue,
    ) -> Result<(), VulkanDrawError> {
        while let Some((mut oldest, mut slot)) = self.in_flight.pop_front() {
            let Some(reclaimed) = slot.try_reclaim(queue, &mut oldest)? else {
                self.in_flight.push_front((oldest, slot));
                break;
            };
            drop(oldest);
            self.finished_timings.extend(reclaimed.timings);
            self.finished_app_frame_gpu
                .extend(reclaimed.whole_frame_gpu);
            self.idle.push_back((reclaimed.commands, slot));
        }
        Ok(())
    }

    fn waits_for_the_oldest(&self) -> bool {
        self.idle.is_empty() && self.in_flight.len() >= FRAMES_IN_FLIGHT
    }

    pub(crate) fn progress(&self) -> Result<FramesInFlight, DrawError> {
        let first_unfinished = (self.in_flight)
            .get(usize::from(self.waits_for_the_oldest()))
            .map_or(self.taken, |(_, slot)| slot.frame);
        FramesInFlight::new(self.taken, first_unfinished)
    }

    pub(crate) fn finished_a_frame(&self) -> bool {
        let first_unfinished = (self.in_flight.front()).map_or(self.taken, |(_, slot)| slot.frame);
        first_unfinished > 0
    }

    pub(crate) fn finish(
        &mut self,
        queue: &mut DeviceQueue,
        submitted: Submitted,
        slot: FrameSlot,
        completion: FrameCompletion,
    ) -> Result<(), VulkanDrawError> {
        match completion {
            FrameCompletion::Awaited => self.completed(queue, submitted, slot),
            FrameCompletion::Submitted => {
                self.submitted(submitted, slot);
                Ok(())
            }
        }
    }

    fn submitted(&mut self, submitted: Submitted, slot: FrameSlot) {
        self.in_flight.push_back((submitted, slot));
    }

    fn completed(
        &mut self,
        queue: &mut DeviceQueue,
        submitted: Submitted,
        mut slot: FrameSlot,
    ) -> Result<(), VulkanDrawError> {
        let reclaimed = slot.reclaim(queue, submitted)?;
        self.finished_timings.extend(reclaimed.timings);
        self.finished_app_frame_gpu
            .extend(reclaimed.whole_frame_gpu);
        self.idle.push_back((reclaimed.commands, slot));
        Ok(())
    }

    pub(crate) fn take_finished_timings(&mut self) -> Vec<FrameTimings> {
        std::mem::take(&mut self.finished_timings)
    }

    pub(crate) fn take_finished_app_frame_gpu(&mut self) -> Vec<Duration> {
        std::mem::take(&mut self.finished_app_frame_gpu)
    }
}

#[cfg(test)]
mod tests;
