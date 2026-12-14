// SPDX-License-Identifier: GPL-3.0-only
use crate::WorkingSpace;
use crate::error::GpuDrawError;
use crate::frame_inputs::RootInputs;
use crate::instance_space::{InstanceSpace, LeafKey};
use crate::packing::test_support::{
    NoExternalImages, NoPrograms, SurfacePacker, UnlimitedAtlasHost, mask_staging,
};
use crate::packing::{FrameData, FrameShading, PathTileCache, PieceRouting, SurfacePacking};
use crate::steps::{GeometryRun, RootStart, Shading, Step};
use lavashell_draw::{
    AffineTransform, AtlasFormat, CornerRadii, DrawError, ExecutionPlan, FramePlanner,
    FrameSession, FramesInFlight, GlyphAtlas, GlyphFaceId, GlyphMask, GlyphMaskKey, GlyphMaskKind,
    GlyphMaskPixels, GlyphMasks, GlyphPositioning, GlyphRun, OutputColorSpace, Paint, PathData,
    PixelExtent, PixelRect, PositionedGlyph, PositiveScalar, RetainedLeaf, RoundedRect,
    RoundedShadow, RunGlyph, ShadowInterior, VectorPoint, WorkingColor,
};
use lavashell_draw_shaders::{DualSource, MenuGroup, Partition, ShaderGroup};
use lavashell_error_chain::erased_failure::ErasedFailure;
use lavashell_test_draw_gpu::StandInSampling;
use std::sync::{Arc, Mutex};

struct CountingGlyphMasks {
    face: GlyphFaceId,
    rasterized: Arc<Mutex<Vec<GlyphMaskKey>>>,
}

impl GlyphMasks for CountingGlyphMasks {
    fn outline(&self, key: &GlyphMaskKey) -> Result<Option<PathData>, ErasedFailure> {
        if key.face != self.face {
            return Err(ErasedFailure::of(DrawError::GeometryOverflow));
        }
        Ok(None)
    }

    fn rasterize(&self, key: &GlyphMaskKey) -> Result<Option<GlyphMask>, ErasedFailure> {
        if key.face != self.face {
            return Err(ErasedFailure::of(DrawError::GeometryOverflow));
        }
        let Ok(mut recorded) = self.rasterized.lock() else {
            return Err(ErasedFailure::of(DrawError::GeometryOverflow));
        };
        recorded.push(*key);
        let extent = PixelExtent::new(16, 16).map_err(ErasedFailure::of)?;
        GlyphMask::new(
            0,
            0,
            extent,
            GlyphMaskPixels::R8(vec![255; extent.pixel_count()]),
        )
        .map(Some)
        .map_err(ErasedFailure::of)
    }
}

fn rasterized_count(rasterized: &Arc<Mutex<Vec<GlyphMaskKey>>>) -> Result<usize, DrawError> {
    rasterized
        .lock()
        .map(|keys| keys.len())
        .map_err(|poisoned| {
            assert!(poisoned.into_inner().is_empty());
            DrawError::GeometryOverflow
        })
}

fn groups_in(frame: &FrameData<StandInSampling>) -> Vec<ShaderGroup> {
    frame
        .steps
        .iter()
        .flat_map(|step| match step {
            Step::Geometry { runs, .. } => runs.as_slice(),
            Step::Backdrop { .. } | Step::Composite { .. } => &[],
        })
        .filter_map(|run| {
            let GeometryRun::Draw(draw) = run else {
                return None;
            };
            match draw.shading {
                Shading::Built(.., group) => Some(group),
                Shading::Program(..) | Shading::External(..) => None,
            }
        })
        .collect()
}

fn text_run(rasterized: Arc<Mutex<Vec<GlyphMaskKey>>>) -> Result<Arc<GlyphRun>, DrawError> {
    let face = GlyphFaceId::next().ok_or(DrawError::GeometryOverflow)?;
    let size = PositiveScalar::new(16.0)?;
    let glyphs = (0..8_u32)
        .map(|index| {
            let x = 20.0 + f64::from(index) * 18.0;
            Ok(PositionedGlyph {
                glyph: RunGlyph {
                    face,
                    glyph: index + 1,
                    size,
                },
                origin: VectorPoint::new(x, 20.0)?,
                ink: PixelRect::from_origin_size(x, 20.0, 16.0, 16.0)?,
            })
        })
        .collect::<Result<Vec<_>, DrawError>>()?;
    GlyphRun::new(
        glyphs,
        GlyphPositioning::QuarterPixel,
        GlyphMaskKind::Grayscale,
        Arc::new(CountingGlyphMasks { face, rasterized }),
    )?
    .map(Arc::new)
    .ok_or(DrawError::GeometryOverflow)
}

fn hover_shadow_at(step: u32, origin: [f64; 2]) -> Result<RoundedShadow, DrawError> {
    let progress = f64::from(step) / 30.0;
    let spread = progress * 12.0;
    let offset_y = progress * 8.0;
    let sigma = 8.0 + progress * 20.0;
    let [left, top] = origin;
    Ok(RoundedShadow {
        caster: RoundedRect::new(
            PixelRect::from_edges(
                left - spread,
                top - spread + offset_y,
                left + 200.0 + spread,
                top + 120.0 + spread + offset_y,
            )?,
            CornerRadii::uniform(16.0)?,
        ),
        sigma: PositiveScalar::new(sigma)?,
        color: WorkingColor::from_srgb_u8(0, 0, 0, 140),
        interior: ShadowInterior::Cut,
    })
}

fn pack_srgb_frame(packer: &mut SurfacePacker, plan: &ExecutionPlan) -> Result<(), GpuDrawError> {
    packer.pack_plan_in_space(
        plan,
        &NoExternalImages,
        OutputColorSpace::SrgbRgba8EncodedOnWrite.headroom(),
        WorkingSpace::LinearSrgb,
        true,
    )
}

struct SurfaceState {
    host: UnlimitedAtlasHost,
    atlas: GlyphAtlas,
    space: InstanceSpace<StandInSampling, ()>,
    path_tiles: PathTileCache,
    packed_frames: u64,
}

impl SurfaceState {
    fn new(side: u32) -> Self {
        let host = UnlimitedAtlasHost {
            side,
            frames: FramesInFlight::default(),
        };
        let atlas = GlyphAtlas::new(&host);
        Self {
            host,
            atlas,
            space: InstanceSpace::new(()),
            path_tiles: PathTileCache::default(),
            packed_frames: 0,
        }
    }

    fn pack_srgb(
        &mut self,
        frame: &mut FrameData<StandInSampling>,
        partition: &Partition,
        plan: &ExecutionPlan,
    ) -> Result<(), GpuDrawError> {
        let progress = FramesInFlight::new(self.packed_frames, self.packed_frames)?;
        self.host.frames = progress;
        self.atlas.start_frame(&self.host);
        self.space.start_frame();
        let prepared = frame.prepare_working_space(
            plan,
            OutputColorSpace::SrgbRgba8EncodedOnWrite,
            RootStart::Planned,
            &self.atlas,
        )?;
        assert_eq!(prepared, WorkingSpace::LinearSrgb);
        assert!(frame.try_place_prepared_ramps(&mut self.atlas));
        frame.pack_in_space(
            plan,
            FrameShading {
                dual_source: DualSource::Supported,
                programs: &NoPrograms,
                routing: PieceRouting {
                    partition,
                    workload: None,
                },
            },
            RootInputs {
                external: &NoExternalImages,
                start: RootStart::Planned,
                output_headroom: OutputColorSpace::SrgbRgba8EncodedOnWrite.headroom(),
            },
            SurfacePacking {
                atlas: &mut self.atlas,
                space: &mut self.space,
                path_tiles: &mut self.path_tiles,
            },
            progress,
            WorkingSpace::LinearSrgb,
        )?;
        self.atlas.commit_frame();
        self.space.commit_frame();
        self.packed_frames += 1;
        Ok(())
    }
}

#[test]
fn animated_hover_shadow_schedules_gpu_mask_without_cpu_uploads_and_reuses_once_settled()
-> Result<(), GpuDrawError> {
    let glyph_rasterizations = Arc::new(Mutex::new(Vec::new()));
    let glyphs = text_run(Arc::clone(&glyph_rasterizations))?;
    let text_paint = Paint::solid(WorkingColor::from_srgb_u8(230, 230, 230, 255));
    let extent = PixelExtent::new(512, 512)?;
    let mut packer = SurfacePacker::with_partition(512, Partition::specialized())?;
    let mut session = FrameSession::default();
    let mut planner = FramePlanner::default();

    let mut draft = session.begin(extent);
    draft.draw(|leaf| {
        leaf.draw_glyphs(Arc::clone(&glyphs), text_paint.clone());
    });
    let text_only = planner.plan(draft.finish_borrowed())?;
    pack_srgb_frame(&mut packer, &text_only)?;
    assert_eq!(rasterized_count(&glyph_rasterizations)?, 8);
    assert_eq!(packer.atlas.page_count(AtlasFormat::R8), 1);

    for step in 0..30_u32 {
        let shadow = hover_shadow_at(step, [120.0, 120.0])?;
        let mut frame = session.begin(extent);
        frame.draw(|leaf| {
            leaf.draw_glyphs(Arc::clone(&glyphs), text_paint.clone());
            leaf.rounded_shadow(shadow);
        });
        let plan = planner.plan(frame.finish_borrowed())?;
        pack_srgb_frame(&mut packer, &plan)?;
        assert_eq!(packer.frame.mask_uploads.len(), 0);
        assert_eq!(packer.frame.shadow_mask_renders.len(), 1);
        assert_eq!(
            packer.frame.shadow_mask_renders[0].slot.format,
            AtlasFormat::R8
        );
        assert!(packer.atlas.page_count(AtlasFormat::R8) <= 2);
        assert_eq!(rasterized_count(&glyph_rasterizations)?, 8);
        let groups = groups_in(&packer.frame);
        assert!(groups.contains(&MenuGroup::Rects.group()));
        assert!(groups.contains(&MenuGroup::AxisRounded.group()));
        assert!(
            groups.iter().all(|group| *group == MenuGroup::Rects.group()
                || *group == MenuGroup::AxisRounded.group())
        );
    }

    let settled = hover_shadow_at(30, [120.0, 120.0])?;
    let mut settled_draft = session.begin(extent);
    settled_draft.draw(|leaf| {
        leaf.draw_glyphs(Arc::clone(&glyphs), text_paint.clone());
        leaf.rounded_shadow(settled);
    });
    let settled_plan = planner.plan(settled_draft.finish_borrowed())?;

    pack_srgb_frame(&mut packer, &settled_plan)?;
    assert_eq!(packer.frame.mask_uploads.len(), 0);
    assert_eq!(packer.frame.shadow_mask_renders.len(), 1);
    assert_eq!(
        packer.frame.shadow_mask_renders[0].slot.format,
        AtlasFormat::R8
    );
    let settled_groups = groups_in(&packer.frame);
    assert!(settled_groups.contains(&MenuGroup::Rects.group()));
    assert!(settled_groups.contains(&MenuGroup::AxisRounded.group()));
    assert!(settled_groups.iter().all(
        |group| *group == MenuGroup::Rects.group() || *group == MenuGroup::AxisRounded.group()
    ));

    pack_srgb_frame(&mut packer, &settled_plan)?;
    assert_eq!(packer.frame.mask_uploads.len(), 0);
    assert_eq!(packer.frame.shadow_mask_renders.len(), 0);
    assert_eq!(rasterized_count(&glyph_rasterizations)?, 8);
    assert_eq!(groups_in(&packer.frame), settled_groups);
    Ok(())
}

#[test]
fn two_identical_animated_cards_share_one_gpu_shadow_mask_render_and_reuse_when_settled()
-> Result<(), GpuDrawError> {
    let extent = PixelExtent::new(512, 512)?;
    let mut packer = SurfacePacker::with_partition(512, Partition::specialized())?;
    let mut session = FrameSession::default();
    let mut planner = FramePlanner::default();

    let first_offset = AffineTransform::translation(40.0, 60.0)?;
    let second_offset = AffineTransform::translation(260.0, 260.0)?;
    for step in 0..10_u32 {
        let shadow = hover_shadow_at(step, [0.0, 0.0])?;
        let mut frame = session.begin(extent);
        frame.draw(|leaf| {
            leaf.transformed(first_offset, |card| card.rounded_shadow(shadow));
            leaf.transformed(second_offset, |card| card.rounded_shadow(shadow));
        });
        let plan = planner.plan(frame.finish_borrowed())?;
        pack_srgb_frame(&mut packer, &plan)?;
        assert_eq!(packer.frame.mask_uploads.len(), 0);
        assert_eq!(packer.frame.shadow_mask_renders.len(), 1);
        assert_eq!(
            packer.frame.shadow_mask_renders[0].slot.format,
            AtlasFormat::R8
        );
        assert!(packer.atlas.page_count(AtlasFormat::R8) <= 2);
        assert!(groups_in(&packer.frame).contains(&MenuGroup::Rects.group()));
    }

    let settled = hover_shadow_at(10, [0.0, 0.0])?;
    let mut settled_draft = session.begin(extent);
    settled_draft.draw(|leaf| {
        leaf.transformed(first_offset, |card| card.rounded_shadow(settled));
        leaf.transformed(second_offset, |card| card.rounded_shadow(settled));
    });
    let settled_plan = planner.plan(settled_draft.finish_borrowed())?;

    pack_srgb_frame(&mut packer, &settled_plan)?;
    assert_eq!(packer.frame.mask_uploads.len(), 0);
    assert_eq!(packer.frame.shadow_mask_renders.len(), 1);
    assert!(groups_in(&packer.frame).contains(&MenuGroup::Rects.group()));

    pack_srgb_frame(&mut packer, &settled_plan)?;
    assert_eq!(packer.frame.mask_uploads.len(), 0);
    assert_eq!(packer.frame.shadow_mask_renders.len(), 0);
    assert!(groups_in(&packer.frame).contains(&MenuGroup::Rects.group()));
    Ok(())
}

#[test]
fn alternating_surfaces_sharing_frame_data_both_cache_shadows_immediately()
-> Result<(), GpuDrawError> {
    let extent = PixelExtent::new(512, 512)?;
    let partition = Partition::specialized();
    let mut shared_frame = FrameData::new(mask_staging()?);
    let mut surface_a = SurfaceState::new(512);
    let mut surface_b = SurfaceState::new(512);
    let mut session = FrameSession::default();
    let mut planner = FramePlanner::default();

    let shadow_a = hover_shadow_at(12, [100.0, 100.0])?;
    let shadow_b = hover_shadow_at(24, [140.0, 140.0])?;
    let mut draft_a = session.begin(extent);
    draft_a.draw(|leaf| leaf.rounded_shadow(shadow_a));
    let plan_a = planner.plan(draft_a.finish_borrowed())?;
    let mut draft_b = session.begin(extent);
    draft_b.draw(|leaf| leaf.rounded_shadow(shadow_b));
    let plan_b = planner.plan(draft_b.finish_borrowed())?;

    surface_a.pack_srgb(&mut shared_frame, &partition, &plan_a)?;
    assert_eq!(shared_frame.mask_uploads.len(), 0);
    assert_eq!(shared_frame.shadow_mask_renders.len(), 1);
    assert_eq!(
        shared_frame.shadow_mask_renders[0].slot.format,
        AtlasFormat::R8
    );
    assert!(groups_in(&shared_frame).contains(&MenuGroup::Rects.group()));

    surface_b.pack_srgb(&mut shared_frame, &partition, &plan_b)?;
    assert_eq!(shared_frame.mask_uploads.len(), 0);
    assert_eq!(shared_frame.shadow_mask_renders.len(), 1);
    assert_eq!(
        shared_frame.shadow_mask_renders[0].slot.format,
        AtlasFormat::R8
    );
    assert!(groups_in(&shared_frame).contains(&MenuGroup::Rects.group()));

    surface_a.pack_srgb(&mut shared_frame, &partition, &plan_a)?;
    assert_eq!(shared_frame.mask_uploads.len(), 0);
    assert_eq!(shared_frame.shadow_mask_renders.len(), 0);
    assert!(groups_in(&shared_frame).contains(&MenuGroup::Rects.group()));

    surface_b.pack_srgb(&mut shared_frame, &partition, &plan_b)?;
    assert_eq!(shared_frame.mask_uploads.len(), 0);
    assert_eq!(shared_frame.shadow_mask_renders.len(), 0);
    assert!(groups_in(&shared_frame).contains(&MenuGroup::Rects.group()));
    Ok(())
}

#[test]
fn retained_leaf_shadow_caches_immediately_across_space_relocation_and_reuses_resident_mask()
-> Result<(), GpuDrawError> {
    let extent = PixelExtent::new(512, 512)?;
    let mut packer = SurfacePacker::with_partition(512, Partition::specialized())?;
    let mut session = FrameSession::default();
    let mut planner = FramePlanner::default();

    let filler_paint = Paint::solid(WorkingColor::from_srgb_u8(60, 80, 120, 255));
    let temporary_rects: Vec<PixelRect> = (0..10_u16)
        .map(|index| {
            let offset = f64::from(index) * 12.0;
            PixelRect::from_origin_size(offset, offset, 40.0, 20.0)
        })
        .collect::<Result<_, _>>()?;
    let temporary = RetainedLeaf::record(|leaf| {
        for &rect in &temporary_rects {
            leaf.fill_rounded_rect(RoundedRect::sharp(rect), filler_paint.clone());
        }
    })?;
    let tail_rect = PixelRect::from_origin_size(400.0, 400.0, 40.0, 40.0)?;
    let tail = RetainedLeaf::record(|leaf| {
        leaf.fill_rounded_rect(RoundedRect::sharp(tail_rect), filler_paint.clone());
    })?;
    let mut seed = session.begin(extent);
    seed.draw(|leaf| {
        leaf.place_retained(&temporary);
        leaf.place_retained(&tail);
    });
    let seed_plan = planner.plan(seed.finish_borrowed())?;
    pack_srgb_frame(&mut packer, &seed_plan)?;
    let temporary_key = LeafKey {
        resident_id: temporary.resident_id().clone(),
        occurrence: 0,
    };
    let tail_key = LeafKey {
        resident_id: tail.resident_id().clone(),
        occurrence: 0,
    };
    let temporary_blocks = packer
        .space
        .leaf(&temporary_key)
        .ok_or(DrawError::GeometryOverflow)?
        .blocks
        .clone();
    let tail_blocks = packer
        .space
        .leaf(&tail_key)
        .ok_or(DrawError::GeometryOverflow)?
        .blocks
        .clone();
    let space_end_before = packer.space.end();
    assert!(temporary_blocks.end <= tail_blocks.start);
    assert!(tail_blocks.end <= space_end_before);

    let shadow = RoundedShadow {
        caster: RoundedRect::new(
            PixelRect::from_edges(120.0, 120.0, 320.0, 240.0)?,
            CornerRadii::uniform(16.0)?,
        ),
        sigma: PositiveScalar::new(24.0)?,
        color: WorkingColor::from_srgb_u8(0, 0, 0, 140),
        interior: ShadowInterior::Cut,
    };
    let shadow_leaf = RetainedLeaf::record(|leaf| {
        leaf.rounded_shadow(shadow);
    })?;
    let mut cooling = session.begin(extent);
    cooling.draw(|leaf| {
        leaf.place_retained(&tail);
    });
    let cooling_plan = planner.plan(cooling.finish_borrowed())?;
    pack_srgb_frame(&mut packer, &cooling_plan)?;

    let mut hovered = session.begin(extent);
    hovered.draw(|leaf| {
        leaf.place_retained(&tail);
        leaf.place_retained(&shadow_leaf);
    });
    let hovered_plan = planner.plan(hovered.finish_borrowed())?;

    pack_srgb_frame(&mut packer, &hovered_plan)?;
    let shadow_key = LeafKey {
        resident_id: shadow_leaf.resident_id().clone(),
        occurrence: 0,
    };
    let relocated_blocks = packer
        .space
        .leaf(&shadow_key)
        .ok_or(DrawError::GeometryOverflow)?
        .blocks
        .clone();
    assert_eq!(relocated_blocks.start, temporary_blocks.start);
    assert!(relocated_blocks.end <= temporary_blocks.end);
    assert!(relocated_blocks.start < space_end_before);
    assert_eq!(packer.frame.mask_uploads.len(), 0);
    assert_eq!(packer.frame.shadow_mask_renders.len(), 1);
    assert_eq!(
        packer.frame.shadow_mask_renders[0].slot.format,
        AtlasFormat::R8
    );
    assert!(groups_in(&packer.frame).contains(&MenuGroup::AxisRounded.group()));

    pack_srgb_frame(&mut packer, &hovered_plan)?;
    assert_eq!(packer.frame.mask_uploads.len(), 0);
    assert_eq!(packer.frame.shadow_mask_renders.len(), 0);
    assert!(groups_in(&packer.frame).contains(&MenuGroup::AxisRounded.group()));
    Ok(())
}
