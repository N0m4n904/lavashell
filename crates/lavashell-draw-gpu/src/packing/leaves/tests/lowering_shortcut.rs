// SPDX-License-Identifier: GPL-3.0-only
use super::{LeafPackTestFailure, SIDE, resident_packed};
use crate::packing::leaves::PackedLeaf;
use crate::packing::test_support::{NoExternalImages, SurfacePacker};
use lavashell_draw::{
    AffineTransform, CornerRadii, DrawError, FillRule, FramePlanner, FrameSession, OutputHeadroom,
    Paint, PathCommand, PathContour, PathData, PixelExtent, PixelRect, RetainedLeaf, RoundedRect,
    VectorPoint, WorkingColor,
};
use lavashell_test_draw_gpu::StandInSampling;
use std::sync::Arc;

#[test]
fn lowering_shortcut_repacks_when_placement_clip_changes_or_blocks_a_path_leaf()
-> Result<(), LeafPackTestFailure> {
    let extent = PixelExtent::new(SIDE, SIDE)?;
    let card = RoundedRect::new(
        PixelRect::from_origin_size(0.0, 0.0, 32.0, 24.0)?,
        CornerRadii::uniform(6.0)?,
    );
    let paint = Paint::solid(WorkingColor::from_srgb_u8(90, 150, 220, 255));
    let card_leaf = RetainedLeaf::record(|leaf| leaf.fill_rounded_rect(card, paint.clone()))?;
    let curved_clip = RoundedRect::new(
        PixelRect::from_origin_size(0.0, 0.0, 48.0, 48.0)?,
        CornerRadii::uniform(12.0)?,
    );

    let mut packer = SurfacePacker::new(SIDE)?;
    let mut planner = FramePlanner::default();
    let mut session = FrameSession::default();
    let mut pack_with_clip = |packer: &mut SurfacePacker,
                              leaf: &RetainedLeaf,
                              offset: [f64; 2],
                              clip: Option<RoundedRect>|
     -> Result<Arc<PackedLeaf<StandInSampling>>, LeafPackTestFailure> {
        let shift = AffineTransform::translation(offset[0], offset[1])?;
        let mut draft = session.begin(extent);
        draft.draw(|frame| {
            let place = |inner: &mut lavashell_draw::LeafDraft| {
                inner.transformed(shift, |moved| moved.place_retained(leaf));
            };
            match clip {
                Some(clip) => frame.clipped(clip, place),
                None => place(frame),
            }
        });
        let plan = planner.plan(draft.finish_borrowed())?;
        packer.pack_plan(&plan, &NoExternalImages, OutputHeadroom::Unbounded, true)?;
        resident_packed(packer, leaf)
    };

    let unclipped = pack_with_clip(&mut packer, &card_leaf, [8.0, 8.0], None)?;
    let moved_unclipped = pack_with_clip(&mut packer, &card_leaf, [20.0, 20.0], None)?;
    assert!(Arc::ptr_eq(&unclipped, &moved_unclipped));

    let enclosed_by_curved =
        pack_with_clip(&mut packer, &card_leaf, [8.0, 8.0], Some(curved_clip))?;
    assert!(Arc::ptr_eq(&unclipped, &enclosed_by_curved));

    let crossing_curved = pack_with_clip(&mut packer, &card_leaf, [0.0, 0.0], Some(curved_clip))?;
    assert!(!Arc::ptr_eq(&unclipped, &crossing_curved));

    let back_unclipped = pack_with_clip(&mut packer, &card_leaf, [8.0, 8.0], None)?;
    assert!(!Arc::ptr_eq(&crossing_curved, &back_unclipped));

    let vertex = |x: f64, y: f64| -> Result<VectorPoint, DrawError> { Ok(VectorPoint::new(x, y)?) };
    let path = Arc::new(PathData::from_contours(vec![PathContour::new(vec![
        PathCommand::MoveTo(vertex(2.0, 12.0)?),
        PathCommand::CubicTo(vertex(2.0, 2.0)?, vertex(22.0, 2.0)?, vertex(22.0, 12.0)?),
        PathCommand::QuadTo(vertex(22.0, 22.0)?, vertex(12.0, 22.0)?),
        PathCommand::LineTo(vertex(2.0, 12.0)?),
    ])]));
    let path_leaf =
        RetainedLeaf::record(|leaf| leaf.fill_path(path, FillRule::NonZero, paint.clone()))?;
    let path_first = pack_with_clip(&mut packer, &path_leaf, [8.0, 8.0], None)?;
    let path_unclipped = pack_with_clip(&mut packer, &path_leaf, [8.0, 8.0], None)?;
    assert!(!Arc::ptr_eq(&path_first, &path_unclipped));
    let path_shifted = pack_with_clip(&mut packer, &path_leaf, [24.0, 24.0], None)?;
    assert!(Arc::ptr_eq(&path_unclipped, &path_shifted));

    let path_curved_clip = pack_with_clip(&mut packer, &path_leaf, [0.0, 0.0], Some(curved_clip))?;
    assert!(!Arc::ptr_eq(&path_unclipped, &path_curved_clip));

    let path_restored = pack_with_clip(&mut packer, &path_leaf, [8.0, 8.0], None)?;
    assert!(!Arc::ptr_eq(&path_curved_clip, &path_restored));
    Ok(())
}
