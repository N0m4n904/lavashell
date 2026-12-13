// SPDX-License-Identifier: GPL-3.0-only
use crate::error::GpuDrawError;
use crate::frame_inputs::{BoundExternalImages, SampledExternal, TexelExtent};
use crate::instance_space::LeafKey;
use crate::packing::PackedLeaf;
use crate::packing::test_support::{NoExternalImages, SurfacePacker};
use lavashell_draw::{
    AtlasFormat, AtlasMaskKey, AtlasPlacement, ColorPrimaries, DrawError, ExternalAlpha,
    ExternalColor, ExternalImageId, FramePlanner, FrameSession, GlyphAtlasFull, GlyphFaceId,
    GlyphMask, GlyphMaskKey, GlyphMaskKind, GlyphMaskPixels, GlyphMasks, GlyphPositioning,
    GlyphRun, ImageBrush, ImageFilter, ImageSource, OutputColorSpace, OutputHeadroom, Paint,
    PathData, PixelExtent, PixelRect, PositionedGlyph, PositiveScalar, RetainedLeaf, RunGlyph,
    SampledTransfer, ScalarError, SubpixelOrigin, VectorPoint, WorkingColor,
};
use lavashell_draw_shaders::shader_codes::ExternalFiltering;
use lavashell_error_chain::erased_failure::ErasedFailure;
use lavashell_test_draw_gpu::StandInSampling;
use std::sync::Arc;

const SIDE: u32 = 32;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum PackOutcome {
    Repacked,
    Reused,
}

#[derive(Debug, thiserror::Error)]
enum LeafInputTestFailure {
    #[error(transparent)]
    Draw(#[from] DrawError),
    #[error(transparent)]
    Gpu(#[from] GpuDrawError),
    #[error(transparent)]
    AtlasFull(#[from] GlyphAtlasFull),
    #[error(transparent)]
    Scalar(#[from] ScalarError),
    #[error("missing test {0}")]
    Missing(&'static str),
}

struct RetainedPack {
    outcome: PackOutcome,
    packed: Arc<PackedLeaf<StandInSampling>>,
}

struct SingleExternal {
    image: ExternalImageId,
    sampled: SampledExternal<StandInSampling>,
}

impl BoundExternalImages for SingleExternal {
    type Sampling = StandInSampling;

    fn sampled(&self, image: &ExternalImageId) -> Option<SampledExternal<StandInSampling>> {
        (*image == self.image).then_some(self.sampled)
    }
}

fn pack_retained(
    packer: &mut SurfacePacker,
    leaf: &RetainedLeaf,
    external: &dyn BoundExternalImages<Sampling = StandInSampling>,
    output_headroom: OutputHeadroom,
) -> Result<RetainedPack, LeafInputTestFailure> {
    let mut session = FrameSession::default();
    let mut draft = session.begin(PixelExtent::new(SIDE, SIDE)?);
    draft.draw(|frame| frame.place_retained(leaf));
    let plan = FramePlanner::default().plan(draft.finish_borrowed())?;
    let leaf_key = LeafKey {
        resident_id: plan
            .leaves()
            .first()
            .ok_or(LeafInputTestFailure::Missing("planned leaf"))?
            .resident_id()
            .clone(),
        occurrence: 0,
    };
    packer.pack_plan(&plan, external, output_headroom, true)?;
    let outcome = if packer.frame.space_writes.is_empty() {
        PackOutcome::Reused
    } else {
        PackOutcome::Repacked
    };
    let resident_leaf = Arc::clone(
        &packer
            .space
            .leaf(&leaf_key)
            .ok_or(LeafInputTestFailure::Missing("resident leaf"))?
            .packed,
    );
    Ok(RetainedPack {
        outcome,
        packed: resident_leaf,
    })
}

fn external_leaf(
    image: &ExternalImageId,
    transfer: SampledTransfer,
) -> Result<RetainedLeaf, LeafInputTestFailure> {
    let extent = PixelExtent::new(SIDE, SIDE)?;
    let brush = ImageBrush {
        image: ImageSource::External {
            image: image.clone(),
            crop: extent.pixel_range(),
            color: ExternalColor {
                primaries: ColorPrimaries::Rec2020,
                transfer,
                alpha: ExternalAlpha::Undefined,
            },
            filter: ImageFilter::Nearest,
        },
        source: PixelRect::from_extent(extent),
        destination: PixelRect::from_extent(extent),
    };
    Ok(RetainedLeaf::record(|leaf| leaf.draw_image(brush))?)
}

#[test]
fn headroom_changes_repack_hdr_retained_leaves_without_invalidating_srgb_leaves()
-> Result<(), LeafInputTestFailure> {
    let image = ExternalImageId::unique();
    let external = SingleExternal {
        image: image.clone(),
        sampled: SampledExternal {
            extent: TexelExtent {
                width: SIDE,
                height: SIDE,
            },
            sampling: StandInSampling::Decoded,
            filtering: ExternalFiltering::BetweenDecodedTexels,
            crop_inset: 0.0,
        },
    };
    let sdr_headroom = OutputColorSpace::SrgbRgba8.headroom();
    let hdr_headroom = OutputColorSpace::WorkingRgba16F.headroom();

    for (transfer, expected_on_headroom_change) in [
        (SampledTransfer::Srgb, PackOutcome::Reused),
        (SampledTransfer::Pq, PackOutcome::Repacked),
        (SampledTransfer::Hlg, PackOutcome::Repacked),
        (SampledTransfer::Linear, PackOutcome::Repacked),
    ] {
        let leaf = external_leaf(&image, transfer)?;
        let mut packer = SurfacePacker::new(SIDE)?;
        assert_eq!(
            pack_retained(&mut packer, &leaf, &external, hdr_headroom)?.outcome,
            PackOutcome::Repacked,
            "{transfer:?}: initial pack must write the leaf"
        );
        assert_eq!(
            pack_retained(&mut packer, &leaf, &external, hdr_headroom)?.outcome,
            PackOutcome::Reused,
            "{transfer:?}: repeated headroom must reuse the retained leaf"
        );
        assert_eq!(
            pack_retained(&mut packer, &leaf, &external, sdr_headroom)?.outcome,
            expected_on_headroom_change,
            "{transfer:?}: unexpected cache decision on headroom change"
        );
        assert_eq!(
            pack_retained(&mut packer, &leaf, &external, sdr_headroom)?.outcome,
            PackOutcome::Reused,
            "{transfer:?}: repeated SDR headroom must reuse the retained leaf"
        );
    }
    Ok(())
}

fn solid_glyph_mask(side: u32) -> Result<GlyphMask, DrawError> {
    let extent = PixelExtent::new(side, side)?;
    GlyphMask::new(
        0,
        0,
        extent,
        GlyphMaskPixels::R8(vec![255; extent.pixel_count()]),
    )
}

struct SolidGlyphMasks {
    side: u32,
}

impl GlyphMasks for SolidGlyphMasks {
    fn outline(&self, _: &GlyphMaskKey) -> Result<Option<PathData>, ErasedFailure> {
        Ok(None)
    }

    fn rasterize(&self, _: &GlyphMaskKey) -> Result<Option<GlyphMask>, ErasedFailure> {
        solid_glyph_mask(self.side)
            .map(Some)
            .map_err(ErasedFailure::of)
    }
}

fn glyph_leaf(face: GlyphFaceId) -> Result<(RetainedLeaf, GlyphMaskKey), LeafInputTestFailure> {
    let size = PositiveScalar::new(12.0)?;
    let glyph = 1;
    let kind = GlyphMaskKind::Grayscale;
    let run = GlyphRun::new(
        vec![PositionedGlyph {
            glyph: RunGlyph { face, glyph, size },
            origin: VectorPoint::new(4.0, 4.0)?,
            ink: PixelRect::from_origin_size(4.0, 4.0, 6.0, 6.0)?,
        }],
        GlyphPositioning::QuarterPixel,
        kind,
        Arc::new(SolidGlyphMasks { side: 6 }),
    )?
    .ok_or(LeafInputTestFailure::Missing("glyph run"))?;
    let paint = Paint::solid(WorkingColor::from_srgb_u8(220, 220, 220, 255));
    let leaf = RetainedLeaf::record(|leaf| {
        leaf.draw_glyphs(Arc::new(run), paint);
    })?;
    let mask_key = GlyphMaskKey {
        face,
        glyph,
        size,
        subpixel: SubpixelOrigin::Zero,
        kind,
    };
    Ok((leaf, mask_key))
}

#[test]
fn retained_glyph_leaf_reuses_resident_mask_handle_and_refreshes_after_eviction()
-> Result<(), LeafInputTestFailure> {
    let face = GlyphFaceId::next().ok_or(LeafInputTestFailure::Missing("glyph face id"))?;
    let (leaf, mask_key) = glyph_leaf(face)?;
    let atlas_key = AtlasMaskKey::Glyph(mask_key);
    let mut packer = SurfacePacker::new(SIDE)?;

    let initial = pack_retained(
        &mut packer,
        &leaf,
        &NoExternalImages,
        OutputHeadroom::Unbounded,
    )?;
    assert_eq!(initial.outcome, PackOutcome::Repacked);
    assert_eq!(packer.frame.mask_uploads.len(), 1);
    assert_eq!(packer.atlas.page_count(AtlasFormat::R8), 1);
    let (initial_handle, initial_slot) = packer
        .atlas
        .resident_mask_handle(&atlas_key)
        .ok_or(LeafInputTestFailure::Missing("initial resident handle"))?;

    for _ in 0..3 {
        let reused = pack_retained(
            &mut packer,
            &leaf,
            &NoExternalImages,
            OutputHeadroom::Unbounded,
        )?;
        assert_eq!(reused.outcome, PackOutcome::Reused);
        assert!(Arc::ptr_eq(&reused.packed, &initial.packed));
        assert_eq!(packer.frame.mask_uploads.len(), 0);
        assert_eq!(packer.atlas.page_count(AtlasFormat::R8), 1);
    }

    packer.run_atlas_frame(|_| Ok::<_, LeafInputTestFailure>(()))?;
    packer.run_atlas_frame(|_| Ok::<_, LeafInputTestFailure>(()))?;
    assert_eq!(packer.atlas.page_count(AtlasFormat::R8), 0);

    let (replaced_handle, replaced_slot) = packer.run_atlas_frame(|atlas| {
        let mask = solid_glyph_mask(6)?;
        let AtlasPlacement::Uploaded(slot) = atlas.place(mask_key, &mask)? else {
            return Err(LeafInputTestFailure::Missing("re-uploaded glyph slot"));
        };
        let (handle, handled_slot) = atlas
            .resident_mask_handle(&atlas_key)
            .ok_or(LeafInputTestFailure::Missing("replaced resident handle"))?;
        assert_eq!(handled_slot, slot);
        Ok::<_, LeafInputTestFailure>((handle, slot))
    })?;
    assert_eq!(replaced_slot, initial_slot);
    assert_ne!(replaced_handle, initial_handle);

    let refreshed = pack_retained(
        &mut packer,
        &leaf,
        &NoExternalImages,
        OutputHeadroom::Unbounded,
    )?;
    assert!(!Arc::ptr_eq(&refreshed.packed, &initial.packed));
    assert_eq!(refreshed.outcome, PackOutcome::Reused);
    assert_eq!(packer.frame.mask_uploads.len(), 0);

    for _ in 0..3 {
        let reused = pack_retained(
            &mut packer,
            &leaf,
            &NoExternalImages,
            OutputHeadroom::Unbounded,
        )?;
        assert_eq!(reused.outcome, PackOutcome::Reused);
        assert!(Arc::ptr_eq(&reused.packed, &refreshed.packed));
        assert_eq!(packer.frame.mask_uploads.len(), 0);
        assert_eq!(packer.atlas.page_count(AtlasFormat::R8), 1);
    }

    packer.run_atlas_frame(|_| Ok::<_, LeafInputTestFailure>(()))?;
    packer.run_atlas_frame(|_| Ok::<_, LeafInputTestFailure>(()))?;
    assert_eq!(packer.atlas.page_count(AtlasFormat::R8), 0);

    let reuploaded = pack_retained(
        &mut packer,
        &leaf,
        &NoExternalImages,
        OutputHeadroom::Unbounded,
    )?;
    assert!(!Arc::ptr_eq(&reuploaded.packed, &refreshed.packed));
    assert_eq!(packer.frame.mask_uploads.len(), 1);
    assert_eq!(packer.atlas.page_count(AtlasFormat::R8), 1);

    let reused_again = pack_retained(
        &mut packer,
        &leaf,
        &NoExternalImages,
        OutputHeadroom::Unbounded,
    )?;
    assert_eq!(reused_again.outcome, PackOutcome::Reused);
    assert!(Arc::ptr_eq(&reused_again.packed, &reuploaded.packed));
    assert_eq!(packer.frame.mask_uploads.len(), 0);
    Ok(())
}
