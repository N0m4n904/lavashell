// SPDX-License-Identifier: GPL-3.0-only
use super::*;

fn checked_page_bytes(side: u32, format: AtlasFormat) -> Result<u64, AtlasTestFailure> {
    u64::from(side)
        .checked_mul(u64::from(side))
        .and_then(|pixels| pixels.checked_mul(format.bytes_per_pixel()))
        .ok_or(AtlasTestFailure::Missing("page byte budget"))
}

fn reserved_glyph_budget(side: u32) -> Result<u64, AtlasTestFailure> {
    checked_page_bytes(side, AtlasFormat::R8)?
        .checked_add(checked_page_bytes(side, AtlasFormat::Rgba8)?)
        .ok_or(AtlasTestFailure::Missing("glyph page byte budget"))
}

#[test]
fn optional_r16f_masks_never_starve_r8_or_rgba8_glyph_pages() -> Result<(), AtlasTestFailure> {
    let face = face()?;
    let side: u32 = 32;
    let glyph_budget = reserved_glyph_budget(side)?;
    let mut atlas = GlyphAtlas::new(&Device {
        largest_image_side: side,
        frames: FramesInFlight::default(),
        spare_memory_bytes: Some(glyph_budget),
    });
    let optional_mask = GlyphMask::new(
        0,
        0,
        PixelExtent::new(16, 16)?,
        GlyphMaskPixels::R16F(vec![0; 16 * 16]),
    )?;
    let optional_key = AtlasMaskKey::Glyph(key(face, 99, GlyphMaskKind::Grayscale)?);
    assert_eq!(atlas.try_place_optional(optional_key, &optional_mask), None);
    assert_eq!(atlas.page_count(AtlasFormat::R16F), 0);
    let r8 = atlas.place(key(face, 1, GlyphMaskKind::Grayscale)?, &gray(8, 8)?)?;
    assert!(uploaded(r8).is_some());
    let subpixel = GlyphMask::new(
        0,
        0,
        PixelExtent::new(8, 8)?,
        GlyphMaskPixels::Rgba8(vec![[255; 4]; 64]),
    )?;
    let rgba = atlas.place(key(face, 2, GlyphMaskKind::SubpixelRgb)?, &subpixel)?;
    assert!(uploaded(rgba).is_some());
    Ok(())
}

fn srgb_ramp_pair(
    first: [u8; 3],
    second: [u8; 3],
) -> Result<(AtlasMaskKey, GlyphMask), AtlasTestFailure> {
    use crate::color::{InterpolationSpace, WorkingColor};
    use crate::glyph::{RampEncoding, RampMaskSpec};
    use crate::gradient::{GradientStop, GradientStops};
    use crate::scalar::UnitInterval;

    let stops = GradientStops::new(
        GradientStop::new(
            UnitInterval::ZERO,
            WorkingColor::from_srgb_u8(first[0], first[1], first[2], 255),
        ),
        vec![GradientStop::new(
            UnitInterval::ONE,
            WorkingColor::from_srgb_u8(second[0], second[1], second[2], 255),
        )],
    )?;
    let spec = RampMaskSpec::of_encoding(&stops, InterpolationSpace::Srgb, RampEncoding::SrgbRgba8)
        .ok_or(AtlasTestFailure::Missing("srgb ramp spec"))?;
    let mask = spec
        .rasterize()?
        .ok_or(AtlasTestFailure::Missing("srgb ramp mask"))?;
    Ok((spec.key(), mask))
}

#[test]
fn try_place_all_optional_rolls_back_only_its_own_placements() -> Result<(), AtlasTestFailure> {
    let face = face()?;
    let side = crate::glyph::RAMP_SAMPLES;
    let glyph_budget = reserved_glyph_budget(side)?;
    let one_srgb_page = checked_page_bytes(side, AtlasFormat::Rgba8Srgb)?;
    let spare = glyph_budget
        .checked_add(one_srgb_page)
        .ok_or(AtlasTestFailure::Missing("total atlas budget"))?;
    let host = Device {
        largest_image_side: side,
        frames: FramesInFlight::default(),
        spare_memory_bytes: Some(spare),
    };
    let mut atlas = GlyphAtlas::new(&host);

    let (blocker_key, blocker_sample) = srgb_ramp_pair([10, 10, 10], [240, 240, 240])?;
    assert_eq!(blocker_sample.extent().height(), 1);
    let almost_full_extent = PixelExtent::new(side, side - 1)?;
    let almost_full_page = GlyphMask::new(
        0,
        0,
        almost_full_extent,
        GlyphMaskPixels::Rgba8Srgb(vec![[0; 4]; almost_full_extent.pixel_count()]),
    )?;
    assert!(
        atlas
            .try_place_optional(blocker_key.clone(), &almost_full_page)
            .is_some()
    );
    atlas.commit_frame();

    let next_host = Device {
        largest_image_side: side,
        frames: FramesInFlight::new(1, 0)?,
        spare_memory_bytes: Some(glyph_budget),
    };
    atlas.start_frame(&next_host);

    let earlier_key = key(face, 7, GlyphMaskKind::Grayscale)?;
    assert!(uploaded(atlas.place(earlier_key, &gray(8, 8)?)?).is_some());
    assert_eq!(atlas.page_count(AtlasFormat::R8), 1);

    let (first_ramp_key, first_ramp_mask) = srgb_ramp_pair([20, 40, 80], [200, 160, 100])?;
    let (second_ramp_key, second_ramp_mask) = srgb_ramp_pair([80, 200, 120], [220, 60, 180])?;
    assert_eq!(
        atlas.try_place_all_optional(
            [&blocker_key],
            [
                (first_ramp_key.clone(), &first_ramp_mask),
                (second_ramp_key.clone(), &second_ramp_mask),
            ],
        ),
        None
    );

    assert!(atlas.contains_mask(&blocker_key));
    assert!(atlas.contains_mask(&AtlasMaskKey::Glyph(earlier_key)));
    assert_eq!(atlas.page_count(AtlasFormat::R8), 1);
    assert_eq!(atlas.page_count(AtlasFormat::Rgba8Srgb), 1);
    assert!(!atlas.contains_mask(&first_ramp_key));
    assert!(!atlas.contains_mask(&second_ramp_key));
    assert_eq!(atlas.spare_memory_bytes, Some(one_srgb_page));

    atlas.start_frame(&next_host);
    assert!(!atlas.contains_mask(&AtlasMaskKey::Glyph(earlier_key)));
    Ok(())
}

#[test]
fn try_place_optional_with_skips_rasterization_when_atlas_cannot_fit_or_mask_is_resident()
-> Result<(), AtlasTestFailure> {
    let face = face()?;
    let side: u32 = 32;
    let glyph_budget = reserved_glyph_budget(side)?;
    let mut constrained = GlyphAtlas::new(&Device {
        largest_image_side: side,
        frames: FramesInFlight::default(),
        spare_memory_bytes: Some(glyph_budget),
    });
    let extent = PixelExtent::new(16, 16)?;
    let mask_key = AtlasMaskKey::Glyph(key(face, 10, GlyphMaskKind::Grayscale)?);
    let mut rasterized = 0_usize;
    let no_room = constrained.try_place_optional_with(
        mask_key.clone(),
        AtlasFormat::R16F,
        extent,
        OptionalMaskCadence::Immediate,
        || {
            rasterized += 1;
            Ok(Some(GlyphMask::new(
                0,
                0,
                extent,
                GlyphMaskPixels::R16F(vec![0; extent.pixel_count()]),
            )?))
        },
    )?;
    assert_eq!(no_room, OptionalAtlasPlacement::NoRoom);
    assert_eq!(rasterized, 0);
    assert_eq!(constrained.page_count(AtlasFormat::R16F), 0);

    let oversized = PixelExtent::new(side + 1, 8)?;
    let mut unlimited = GlyphAtlas::new(&Device {
        largest_image_side: side,
        frames: FramesInFlight::default(),
        spare_memory_bytes: None,
    });
    let too_large = unlimited.try_place_optional_with(
        mask_key.clone(),
        AtlasFormat::R8,
        oversized,
        OptionalMaskCadence::Immediate,
        || {
            rasterized += 1;
            Ok(None)
        },
    )?;
    assert_eq!(too_large, OptionalAtlasPlacement::NoRoom);
    assert_eq!(rasterized, 0);

    let empty = unlimited.try_place_optional_with(
        mask_key.clone(),
        AtlasFormat::R8,
        extent,
        OptionalMaskCadence::Immediate,
        || {
            rasterized += 1;
            Ok(None)
        },
    )?;
    assert_eq!(empty, OptionalAtlasPlacement::Empty);
    assert_eq!(rasterized, 1);
    assert_eq!(unlimited.page_count(AtlasFormat::R8), 0);

    let placed = unlimited.try_place_optional_with(
        mask_key.clone(),
        AtlasFormat::R8,
        extent,
        OptionalMaskCadence::Immediate,
        || {
            rasterized += 1;
            Ok(Some(gray(16, 16)?))
        },
    )?;
    let OptionalAtlasPlacement::Uploaded(slot, uploaded_mask) = placed else {
        return Err(AtlasTestFailure::Missing("uploaded optional mask"));
    };
    assert_eq!(uploaded_mask.extent(), extent);
    assert_eq!(rasterized, 2);

    let resident = unlimited.try_place_optional_with(
        mask_key,
        AtlasFormat::R8,
        extent,
        OptionalMaskCadence::Immediate,
        || {
            rasterized += 1;
            Ok(Some(gray(16, 16)?))
        },
    )?;
    assert_eq!(resident, OptionalAtlasPlacement::Resident(slot));
    assert_eq!(rasterized, 2);
    Ok(())
}

#[test]
fn after_repeat_cadence_promotes_only_after_committed_previous_frame()
-> Result<(), AtlasTestFailure> {
    let face = face()?;
    let side: u32 = 32;
    let host = Device {
        largest_image_side: side,
        frames: FramesInFlight::default(),
        spare_memory_bytes: None,
    };
    let mut atlas = GlyphAtlas::new(&host);
    let extent = PixelExtent::new(16, 16)?;
    let mask_key = AtlasMaskKey::Glyph(key(face, 11, GlyphMaskKind::Grayscale)?);
    let mut rasterized = 0_usize;

    for pass in 0..2_u8 {
        let placement = atlas.try_place_optional_with(
            mask_key.clone(),
            AtlasFormat::R8,
            extent,
            OptionalMaskCadence::AfterRepeat,
            || {
                rasterized += 1;
                Ok(Some(gray(16, 16)?))
            },
        )?;
        assert_eq!(placement, OptionalAtlasPlacement::Deferred, "pass {pass}");
    }
    assert_eq!(rasterized, 0);

    atlas.start_frame(&host);
    let retried_first = atlas.try_place_optional_with(
        mask_key.clone(),
        AtlasFormat::R8,
        extent,
        OptionalMaskCadence::AfterRepeat,
        || {
            rasterized += 1;
            Ok(Some(gray(16, 16)?))
        },
    )?;
    assert_eq!(retried_first, OptionalAtlasPlacement::Deferred);
    assert_eq!(rasterized, 0);
    atlas.commit_frame();

    let next_host = Device {
        largest_image_side: side,
        frames: FramesInFlight::new(1, 1)?,
        spare_memory_bytes: None,
    };
    atlas.start_frame(&next_host);
    let uncommitted_upload = atlas.try_place_optional_with(
        mask_key.clone(),
        AtlasFormat::R8,
        extent,
        OptionalMaskCadence::AfterRepeat,
        || {
            rasterized += 1;
            Ok(Some(gray(16, 16)?))
        },
    )?;
    assert!(matches!(
        uncommitted_upload,
        OptionalAtlasPlacement::Uploaded(..)
    ));
    assert_eq!(rasterized, 1);

    atlas.start_frame(&next_host);
    let committed_upload = atlas.try_place_optional_with(
        mask_key.clone(),
        AtlasFormat::R8,
        extent,
        OptionalMaskCadence::AfterRepeat,
        || {
            rasterized += 1;
            Ok(Some(gray(16, 16)?))
        },
    )?;
    let OptionalAtlasPlacement::Uploaded(slot, ..) = committed_upload else {
        return Err(AtlasTestFailure::Missing("promoted optional mask"));
    };
    assert_eq!(rasterized, 2);
    let second_in_same_frame = atlas.try_place_optional_with(
        mask_key,
        AtlasFormat::R8,
        extent,
        OptionalMaskCadence::AfterRepeat,
        || {
            rasterized += 1;
            Ok(Some(gray(16, 16)?))
        },
    )?;
    assert_eq!(second_in_same_frame, OptionalAtlasPlacement::Resident(slot));
    assert_eq!(rasterized, 2);
    Ok(())
}

#[test]
fn try_place_optional_with_reclaims_touched_idle_cell_without_extra_page_budget()
-> Result<(), AtlasTestFailure> {
    let face = face()?;
    let side: u32 = 32;
    let glyph_budget = reserved_glyph_budget(side)?;
    let one_r16f_page = checked_page_bytes(side, AtlasFormat::R16F)?;
    let spare = glyph_budget
        .checked_add(one_r16f_page)
        .ok_or(AtlasTestFailure::Missing("total atlas budget"))?;
    let mut atlas = GlyphAtlas::new(&Device {
        largest_image_side: side,
        frames: FramesInFlight::default(),
        spare_memory_bytes: Some(spare),
    });
    let full_page = PixelExtent::new(side, side)?;
    let first_key = AtlasMaskKey::Glyph(key(face, 1, GlyphMaskKind::Grayscale)?);
    let first_mask = GlyphMask::new(
        0,
        0,
        full_page,
        GlyphMaskPixels::R16F(vec![0; full_page.pixel_count()]),
    )?;
    assert!(
        atlas
            .try_place_optional(first_key.clone(), &first_mask)
            .is_some()
    );
    atlas.commit_frame();

    atlas.start_frame(&Device {
        largest_image_side: side,
        frames: FramesInFlight::new(1, 0)?,
        spare_memory_bytes: Some(glyph_budget),
    });
    assert!(atlas.resident_mask(&first_key).is_some());
    atlas.commit_frame();

    atlas.start_frame(&Device {
        largest_image_side: side,
        frames: FramesInFlight::new(2, 1)?,
        spare_memory_bytes: Some(glyph_budget),
    });
    let second_key = AtlasMaskKey::Glyph(key(face, 2, GlyphMaskKind::Grayscale)?);
    let mut rasterized = 0_usize;
    let blocked = atlas.try_place_optional_with(
        second_key.clone(),
        AtlasFormat::R16F,
        full_page,
        OptionalMaskCadence::Immediate,
        || {
            rasterized += 1;
            Ok(Some(first_mask.clone()))
        },
    )?;
    assert_eq!(blocked, OptionalAtlasPlacement::NoRoom);
    assert_eq!(rasterized, 0);

    atlas.start_frame(&Device {
        largest_image_side: side,
        frames: FramesInFlight::new(2, 2)?,
        spare_memory_bytes: Some(glyph_budget),
    });
    let placed = atlas.try_place_optional_with(
        second_key,
        AtlasFormat::R16F,
        full_page,
        OptionalMaskCadence::Immediate,
        || {
            rasterized += 1;
            Ok(Some(first_mask.clone()))
        },
    )?;
    assert!(matches!(placed, OptionalAtlasPlacement::Uploaded(..)));
    assert_eq!(rasterized, 1);
    assert_eq!(atlas.page_count(AtlasFormat::R16F), 1);
    Ok(())
}

#[test]
fn try_place_optional_with_rejects_mismatched_rasterized_extent_or_format()
-> Result<(), AtlasTestFailure> {
    let face = face()?;
    let mut atlas = GlyphAtlas::new(&Device {
        largest_image_side: 32,
        frames: FramesInFlight::default(),
        spare_memory_bytes: None,
    });
    let declared_extent = PixelExtent::new(16, 16)?;
    let wrong_extent = PixelExtent::new(8, 16)?;
    let first_key = AtlasMaskKey::Glyph(key(face, 20, GlyphMaskKind::Grayscale)?);
    let extent_err = atlas.try_place_optional_with(
        first_key.clone(),
        AtlasFormat::R8,
        declared_extent,
        OptionalMaskCadence::Immediate,
        || Ok(Some(gray(8, 16)?)),
    );
    assert!(matches!(
        extent_err,
        Err(DrawError::OptionalMaskMismatch {
            expected_format: AtlasFormat::R8,
            expected_extent,
            actual_format: AtlasFormat::R8,
            actual_extent,
        }) if expected_extent == declared_extent && actual_extent == wrong_extent
    ));
    assert!(!atlas.contains_mask(&first_key));
    assert_eq!(atlas.page_count(AtlasFormat::R8), 0);

    let second_key = AtlasMaskKey::Glyph(key(face, 21, GlyphMaskKind::Grayscale)?);
    let format_err = atlas.try_place_optional_with(
        second_key.clone(),
        AtlasFormat::R16F,
        declared_extent,
        OptionalMaskCadence::Immediate,
        || Ok(Some(gray(16, 16)?)),
    );
    assert!(matches!(
        format_err,
        Err(DrawError::OptionalMaskMismatch {
            expected_format: AtlasFormat::R16F,
            expected_extent,
            actual_format: AtlasFormat::R8,
            actual_extent,
        }) if expected_extent == declared_extent && actual_extent == declared_extent
    ));
    assert!(!atlas.contains_mask(&second_key));
    assert_eq!(atlas.page_count(AtlasFormat::R16F), 0);
    Ok(())
}
