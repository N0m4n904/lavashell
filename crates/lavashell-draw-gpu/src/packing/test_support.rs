// SPDX-License-Identifier: GPL-3.0-only
use crate::error::GpuDrawError;
use crate::frame_inputs::{BoundExternalImages, ProgramSupport, RootInputs, SampledExternal};
use crate::instance_space::InstanceSpace;
use crate::packing::{FrameData, FrameShading, PathTileCache, PieceRouting, SurfacePacking};
use crate::staged_bytes::{MaskStaging, TexelStaging, staged_byte_range};
use crate::steps::{GeometryRun, RootStart, Shading, Step};
use lavashell_draw::{
    AtlasFormat, DrawError, ExecutionPlan, ExternalImageId, FramePlanner, FrameSession,
    FramesInFlight, GlyphAtlas, GlyphAtlasHost, LeafDraft, OutputColorSpace, OutputHeadroom,
    PixelExtent, PixelRect, ProgramId,
};
use lavashell_draw_shaders::records::{InstanceRecord, Words};
use lavashell_draw_shaders::{DualSource, Partition, ShaderGroup};
use lavashell_test_draw_gpu::StandInSampling;
use std::num::NonZeroUsize;

pub(crate) struct UnlimitedAtlasHost {
    pub(crate) side: u32,
    pub(crate) frames: FramesInFlight,
}

impl GlyphAtlasHost for UnlimitedAtlasHost {
    fn largest_image_side(&self) -> u32 {
        self.side
    }

    fn frames_in_flight(&self) -> FramesInFlight {
        self.frames
    }

    fn spare_memory_bytes(&self) -> Option<u64> {
        None
    }
}

pub(super) struct NoPrograms;

impl ProgramSupport for NoPrograms {
    fn draws_program(&self, _: ProgramId) -> bool {
        false
    }
}

pub(super) struct NoExternalImages;

impl BoundExternalImages for NoExternalImages {
    type Sampling = StandInSampling;

    fn sampled(&self, _: &ExternalImageId) -> Option<SampledExternal<StandInSampling>> {
        None
    }
}

pub(crate) fn mask_staging() -> Result<MaskStaging, GpuDrawError> {
    MaskStaging::new(|format| {
        let texel_bytes = match format {
            AtlasFormat::R8 => NonZeroUsize::MIN,
            AtlasFormat::R16F => NonZeroUsize::MIN.saturating_add(1),
            AtlasFormat::Rgba8 | AtlasFormat::Rgba8Srgb => NonZeroUsize::MIN.saturating_add(3),
            AtlasFormat::Rgba16F => NonZeroUsize::MIN.saturating_add(7),
        };
        Ok(TexelStaging {
            texel_bytes: texel_bytes.get(),
            offset_alignment: texel_bytes,
        })
    })
}

pub(super) struct SurfacePacker {
    pub(super) frame: FrameData<StandInSampling>,
    partition: Partition,
    pub(super) dual_source: DualSource,
    atlas_host: UnlimitedAtlasHost,
    pub(super) atlas: GlyphAtlas,
    pub(super) space: InstanceSpace<StandInSampling, ()>,
    pub(super) path_tiles: PathTileCache,
    packed_frames: u64,
}

impl SurfacePacker {
    pub(super) fn new(side: u32) -> Result<Self, GpuDrawError> {
        Self::with_partition(side, Partition::full())
    }

    pub(super) fn with_partition(side: u32, partition: Partition) -> Result<Self, GpuDrawError> {
        let atlas_host = UnlimitedAtlasHost {
            side,
            frames: FramesInFlight::default(),
        };
        let atlas = GlyphAtlas::new(&atlas_host);
        Ok(Self {
            frame: FrameData::new(mask_staging()?),
            partition,
            dual_source: DualSource::Supported,
            atlas_host,
            atlas,
            space: InstanceSpace::new(()),
            path_tiles: PathTileCache::default(),
            packed_frames: 0,
        })
    }

    pub(super) fn pack_plan(
        &mut self,
        plan: &ExecutionPlan,
        external: &dyn BoundExternalImages<Sampling = StandInSampling>,
        output_headroom: OutputHeadroom,
        commit: bool,
    ) -> Result<(), GpuDrawError> {
        self.pack_plan_in_space(
            plan,
            external,
            output_headroom,
            crate::WorkingSpace::LinearRec2020,
            commit,
        )
    }

    pub(super) fn pack_plan_in_space(
        &mut self,
        plan: &ExecutionPlan,
        external: &dyn BoundExternalImages<Sampling = StandInSampling>,
        output_headroom: OutputHeadroom,
        working_space: crate::WorkingSpace,
        commit: bool,
    ) -> Result<(), GpuDrawError> {
        let progress = FramesInFlight::new(self.packed_frames, self.packed_frames)?;
        self.atlas_host.frames = progress;
        self.atlas.start_frame(&self.atlas_host);
        self.space.start_frame();
        if working_space == crate::WorkingSpace::LinearSrgb {
            let prepared = self.frame.prepare_working_space(
                plan,
                OutputColorSpace::SrgbRgba8EncodedOnWrite,
                RootStart::Planned,
                &self.atlas,
            )?;
            assert_eq!(prepared, crate::WorkingSpace::LinearSrgb);
            assert!(self.frame.try_place_prepared_ramps(&mut self.atlas));
        }
        self.frame.pack_in_space(
            plan,
            FrameShading {
                dual_source: self.dual_source,
                programs: &NoPrograms,
                routing: PieceRouting {
                    partition: &self.partition,
                    workload: None,
                },
            },
            RootInputs {
                external,
                start: RootStart::Planned,
                output_headroom,
            },
            SurfacePacking {
                atlas: &mut self.atlas,
                space: &mut self.space,
                path_tiles: &mut self.path_tiles,
            },
            progress,
            working_space,
        )?;
        if commit {
            self.atlas.commit_frame();
            self.space.commit_frame();
            self.packed_frames += 1;
        }
        Ok(())
    }

    pub(super) fn run_atlas_frame<Value, Error: From<DrawError>>(
        &mut self,
        work: impl FnOnce(&mut GlyphAtlas) -> Result<Value, Error>,
    ) -> Result<Value, Error> {
        let progress = FramesInFlight::new(self.packed_frames, self.packed_frames)?;
        self.atlas_host.frames = progress;
        self.atlas.start_frame(&self.atlas_host);
        let value = work(&mut self.atlas)?;
        self.atlas.commit_frame();
        self.packed_frames += 1;
        Ok(value)
    }
}

pub(super) struct PackedSpecialized {
    pub(super) runs: Vec<(ShaderGroup, Vec<InstanceRecord>)>,
    pub(super) backdrop_groups: Vec<ShaderGroup>,
    pub(super) composite_groups: Vec<ShaderGroup>,
    pub(super) clips: Vec<[u32; 4]>,
    pub(super) bounds: Vec<[f32; 4]>,
    words: Vec<Words>,
    words_at: usize,
    pub(super) instance_order_len: usize,
    pub(super) mask_upload_formats: Vec<AtlasFormat>,
}

impl PackedSpecialized {
    pub(super) fn groups(&self) -> Vec<ShaderGroup> {
        self.runs.iter().map(|(group, _)| *group).collect()
    }

    pub(super) fn word_at(&self, index: u32) -> Option<Words> {
        let index = usize::try_from(index).ok()?;
        self.words.get(index.checked_sub(self.words_at)?).copied()
    }
}

fn collect_geometry_runs(
    step_runs: &[GeometryRun<StandInSampling>],
    frame: &FrameData<StandInSampling>,
    space_bytes: &[u8],
    runs: &mut Vec<(ShaderGroup, Vec<InstanceRecord>)>,
) {
    for run in step_runs {
        let GeometryRun::Draw(draw) = run else {
            continue;
        };
        let Shading::Built(.., group) = draw.shading else {
            continue;
        };
        let instances = (draw.instances.clone())
            .filter_map(|order_at| {
                let order_index = usize::try_from(order_at).ok()?;
                let instance_id = usize::try_from(*frame.instance_order.get(order_index)?).ok()?;
                let start = instance_id.checked_mul(size_of::<InstanceRecord>())?;
                let end = start.checked_add(size_of::<InstanceRecord>())?;
                let bytes = space_bytes.get(start..end)?;
                Some(bytemuck::pod_read_unaligned(bytes))
            })
            .collect();
        runs.push((group, instances));
    }
}

pub(super) fn pack_specialized(
    side: u32,
    record: impl FnOnce(&mut LeafDraft) -> Result<(), DrawError>,
) -> Result<PackedSpecialized, GpuDrawError> {
    pack_specialized_in_space(side, crate::WorkingSpace::LinearRec2020, record)
}

pub(super) fn pack_specialized_in_space(
    side: u32,
    working_space: crate::WorkingSpace,
    record: impl FnOnce(&mut LeafDraft) -> Result<(), DrawError>,
) -> Result<PackedSpecialized, GpuDrawError> {
    pack_specialized_frames(side, working_space, 1, record)
}

pub(super) fn pack_settled_specialized(
    side: u32,
    record: impl FnOnce(&mut LeafDraft) -> Result<(), DrawError>,
) -> Result<PackedSpecialized, GpuDrawError> {
    pack_specialized_frames(side, crate::WorkingSpace::LinearRec2020, 2, record)
}

pub(super) fn pack_settled_specialized_in_space(
    side: u32,
    working_space: crate::WorkingSpace,
    record: impl FnOnce(&mut LeafDraft) -> Result<(), DrawError>,
) -> Result<PackedSpecialized, GpuDrawError> {
    pack_specialized_frames(side, working_space, 2, record)
}

fn pack_specialized_frames(
    side: u32,
    working_space: crate::WorkingSpace,
    frames: usize,
    record: impl FnOnce(&mut LeafDraft) -> Result<(), DrawError>,
) -> Result<PackedSpecialized, GpuDrawError> {
    let extent = PixelExtent::new(side, side)?;
    let mut session = FrameSession::default();
    let mut draft = session.begin(extent);
    let mut drawn = Ok(());
    draft.draw(|leaf| drawn = record(leaf));
    drawn?;
    let plan = FramePlanner::default().plan(draft.finish_borrowed())?;
    let mut packer = SurfacePacker::with_partition(side, Partition::specialized())?;
    let mut space_bytes = Vec::new();
    let mut remaining = frames;
    while remaining > 0 {
        remaining -= 1;
        packer.pack_plan_in_space(
            &plan,
            &NoExternalImages,
            OutputColorSpace::SrgbRgba8.headroom(),
            working_space,
            true,
        )?;
        let needed = packer.frame.space_bytes();
        if space_bytes.len() < needed {
            space_bytes.resize(needed, 0);
        }
        let staged = packer.frame.staged_bytes.as_bytes();
        for write in &packer.frame.space_writes {
            let source = staged_byte_range(write.source_offset, write.size.get())?;
            let destination = staged_byte_range(write.destination_offset, write.size.get())?;
            space_bytes[destination].copy_from_slice(&staged[source]);
        }
    }
    let mut runs = Vec::new();
    let mut backdrop_groups = Vec::new();
    let mut composite_groups = Vec::new();
    for step in &packer.frame.steps {
        match step {
            Step::Geometry {
                runs: step_runs, ..
            } => {
                collect_geometry_runs(step_runs, &packer.frame, &space_bytes, &mut runs);
            }
            Step::Backdrop {
                blurs, following, ..
            } => {
                for backdrop in blurs.iter() {
                    for run in &backdrop.runs {
                        if let Shading::Built(.., group) = run.shading {
                            backdrop_groups.push(group);
                        }
                    }
                }
                collect_geometry_runs(following, &packer.frame, &space_bytes, &mut runs);
            }
            Step::Composite { run, .. } => {
                if let Shading::Built(.., group) = run.shading {
                    composite_groups.push(group);
                }
            }
        }
    }
    let clips = (packer.frame.range.instances.iter())
        .map(|record| record.clips)
        .collect();
    let bounds = (packer.frame.range.instances.iter())
        .map(|record| record.clip_bounds)
        .collect();
    Ok(PackedSpecialized {
        runs,
        backdrop_groups,
        composite_groups,
        clips,
        bounds,
        words: packer.frame.range.words.as_slice().to_vec(),
        words_at: packer.frame.range.words.at(),
        instance_order_len: packer.frame.instance_order.len(),
        mask_upload_formats: (packer.frame.mask_uploads.iter())
            .map(|upload| upload.slot.format)
            .collect(),
    })
}

pub(super) fn quad_rect(quad: [f32; 4]) -> Result<PixelRect, DrawError> {
    let [min_x, min_y, max_x, max_y] = quad.map(f64::from);
    PixelRect::from_edges(min_x, min_y, max_x, max_y)
}

pub(super) fn assert_pairwise_disjoint(rects: &[PixelRect]) {
    for (index, first) in rects.iter().enumerate() {
        for second in &rects[index + 1..] {
            assert!(!first.overlaps(*second), "{first:?} overlaps {second:?}");
        }
    }
}
