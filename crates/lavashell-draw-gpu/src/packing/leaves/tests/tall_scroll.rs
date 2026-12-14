// SPDX-License-Identifier: GPL-3.0-only
use super::*;

#[test]
fn packing_a_tall_retained_leaf_scrolled_past_16384_px_preserves_exact_placement_offsets()
-> Result<(), LeafPackTestFailure> {
    let paint = Paint::solid(WorkingColor::from_srgb_u8(40, 160, 210, 255));
    let top_item = RoundedRect::sharp(PixelRect::from_origin_size(0.0, 0.0, 80.0, 24.0)?);
    let deep_item = RoundedRect::sharp(PixelRect::from_origin_size(0.0, 25_040.0, 80.0, 24.0)?);
    let leaf = RetainedLeaf::record(|draft| {
        draft.fill_rounded_rect(top_item, paint.clone());
        draft.fill_rounded_rect(deep_item, paint.clone());
    })?;
    let mut packer = SurfacePacker::new(SIDE)?;
    let clip = Some(RoundedRect::sharp(PixelRect::from_origin_size(
        0.0, 0.0, 128.0, 128.0,
    )?));
    let key = LeafKey {
        resident_id: leaf.resident_id().clone(),
        occurrence: 0,
    };

    pack_leaf_at(&mut packer, &leaf, [0.0, -25_000.0], clip, true)?;
    let first_packed = resident_packed(&packer, &leaf)?;
    let first_header = packer
        .space
        .leaf(&key)
        .ok_or(LeafPackTestFailure::MissingResidentLeaf)?
        .header;
    assert_eq!(first_header.as_slice()[0].offset, [0, -25_000, 0, 0]);

    pack_leaf_at(&mut packer, &leaf, [0.0, -25_020.0], clip, true)?;
    assert!(Arc::ptr_eq(
        &first_packed,
        &resident_packed(&packer, &leaf)?
    ));
    let next_header = packer
        .space
        .leaf(&key)
        .ok_or(LeafPackTestFailure::MissingResidentLeaf)?
        .header;
    assert_eq!(next_header.as_slice()[0].offset, [0, -25_020, 0, 0]);
    Ok(())
}
