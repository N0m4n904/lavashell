// SPDX-License-Identifier: GPL-3.0-only
mod culling;
mod pixel_alignment;
mod tall_scroll;

use super::*;
use crate::test_error::TestError;
use crate::text::TextConfiguration;
use crate::{Painter, StreamFrames, SurfaceFrame};
use lavashell_core::animation::{Easing, Keyframe, Keyframes, Playback, Playing, Program, Timing};
use lavashell_core::geometry::{Axis, Color, Rect};
use lavashell_core::scene::DrawCommand;
use lavashell_core::scene::tree::{
    Change, Clamp, Content, Group, Node, Packet, SceneNodeId, SceneTree, Slot, SlotChange,
    TransformMotion, TranslationAlignment,
};
use lavashell_core::units::RadiansExt;
use lavashell_draw::{ExecutionPlan, PixelExtent, PlannedLeaf, PrimitiveOp};
use lavashell_store::Store;
use std::sync::Arc;
use std::time::Duration;

fn card_packet() -> Result<Packet, TestError> {
    Ok(Packet::new(Arc::from([DrawCommand::Fill {
        shape: Rect::new(Dp::ZERO, Dp::new(60.0), Dp::new(20.0), Dp::new(12.0)).into(),
        brush: Color::WHITE.into(),
    }]))?)
}

fn clamp_slot() -> Result<Slot<Affine>, TestError> {
    let frames = Keyframes::new([
        Keyframe::new(Duration::ZERO, Dp::ZERO).easing(Easing::Linear),
        Keyframe::new(Duration::from_millis(1000), Dp::new(100.0)),
    ])?;
    let playing = Playing::new(
        Dp::new(100.0),
        Program::Frames {
            frames,
            playback: Playback::default(),
        },
        Timing::from_start(Duration::ZERO),
    )?;
    Ok(Slot::Motion(Box::new(TransformMotion::Clamp {
        offset: playing,
        clamp: Clamp {
            min: Dp::ZERO,
            max: Dp::new(100.0),
            axis: Axis::Vertical,
            scale: -1.0,
        },
    })))
}

fn scrolled_card_tree(group: Group) -> Result<SceneTree, TestError> {
    let mut tree = SceneTree::default();
    tree.apply_change(
        SceneTree::ROOT,
        Change::Insert {
            id: SceneNodeId(1),
            parent: None,
            index: 0,
            node: Node::Group(group),
        },
    )?;
    tree.apply_change(
        SceneTree::ROOT,
        Change::Insert {
            id: SceneNodeId(2),
            parent: Some(SceneNodeId(1)),
            index: 0,
            node: Node::Leaf(Content::Packet(card_packet()?)),
        },
    )?;
    Ok(tree)
}

fn paint_plan_at(
    painter: &mut Painter,
    surface: SurfaceId,
    tree: Presented<'_>,
    extent: PixelExtent,
    dp_to_output: Affine,
    sequence: u64,
) -> Result<ExecutionPlan, TestError> {
    let streams = StreamFrames::default();
    let damage = Some(Rect::new(
        Dp::ZERO,
        Dp::ZERO,
        Dp::new(100.0),
        Dp::new(200.0),
    ));
    let mut plan = ExecutionPlan::empty(extent);
    painter.paint_surface(
        SurfaceFrame {
            surface,
            tree,
            extent,
            dp_to_output,
            damage,
            clear: Color::TRANSPARENT,
            outline: None,
            scene: None,
            streams: &streams,
            sequence,
        },
        &mut plan,
    )?;
    Ok(plan)
}

fn test_painter() -> Result<Painter, TestError> {
    let mut store = Store::default();
    crate::register::register(&mut store);
    let fonts = crate::test_font::no_system_fonts();
    Ok(Painter::new(
        &store,
        &fonts,
        TextConfiguration::QUARTER_PIXEL,
    )?)
}

fn first_planned_leaf(plan: &ExecutionPlan) -> Result<&PlannedLeaf, TestError> {
    plan.leaves()
        .first()
        .ok_or(TestError::Missing("planned leaf"))
}

fn first_leaf_op(plan: &ExecutionPlan) -> Result<(&PlannedLeaf, &PrimitiveOp), TestError> {
    let leaf = first_planned_leaf(plan)?;
    let op = plan
        .ops()
        .get(leaf.ops().start)
        .ok_or(TestError::Missing("planned op"))?;
    Ok((leaf, op))
}

#[test]
fn clamp_scroll_group_snaps_to_integer_device_pixels_at_fractional_density() -> Result<(), TestError>
{
    let tree = scrolled_card_tree(Group {
        transform: clamp_slot()?,
        ..Group::default()
    })?;
    let snapshot = tree.snapshot();
    let mut painter = test_painter()?;
    let surface = lavashell_test_fixtures::issued_surface_id(1)?;
    let extent = PixelExtent::new(256, 512)?;
    let dp_to_output = Affine::scale(3.5, 3.5);

    let first_plan = paint_plan_at(
        &mut painter,
        surface,
        snapshot.at(Duration::ZERO),
        extent,
        dp_to_output,
        0,
    )?;
    let (first_leaf, first_op) = first_leaf_op(&first_plan)?;
    assert_eq!(first_leaf.placement().offset(), [0, 0]);

    for (sequence, millis) in [(1_u64, 37_u64), (2, 123), (3, 271), (4, 419)] {
        let next_plan = paint_plan_at(
            &mut painter,
            surface,
            snapshot.at(Duration::from_millis(millis)),
            extent,
            dp_to_output,
            sequence,
        )?;
        let (next_leaf, next_op) = first_leaf_op(&next_plan)?;
        assert!(first_op.same_without_placement_in(
            first_plan.shapes(),
            next_op,
            next_plan.shapes(),
        ));
        assert_ne!(next_leaf.placement().offset(), [0, 0]);
    }
    Ok(())
}

#[test]
fn plain_value_pixel_aligned_scroll_snaps_and_matches_animated_clamp_without_jump()
-> Result<(), TestError> {
    let mut tree = scrolled_card_tree(Group {
        transform: Slot::Value(Affine::IDENTITY),
        translation_alignment: TranslationAlignment::Pixel,
        ..Group::default()
    })?;
    let mut painter = test_painter()?;
    let surface = lavashell_test_fixtures::issued_surface_id(2)?;
    let extent = PixelExtent::new(256, 512)?;
    let dp_to_output = Affine::scale(3.5, 3.5);

    let initial_snapshot = tree.snapshot();
    let initial_plan = paint_plan_at(
        &mut painter,
        surface,
        initial_snapshot.at(Duration::ZERO),
        extent,
        dp_to_output,
        0,
    )?;
    let (initial_leaf, initial_op) = first_leaf_op(&initial_plan)?;
    assert_eq!(initial_leaf.placement().offset(), [0, 0]);

    for (sequence, offset_dp) in [(1_u64, 12.34), (2, 27.81), (3, 37.0)] {
        tree.apply_change(
            SceneTree::ROOT,
            Change::SetSlot {
                id: SceneNodeId(1),
                slot: SlotChange::Transform(Slot::Value(Affine::translate(Point::new(
                    Dp::ZERO,
                    Dp::new(-offset_dp),
                )))),
            },
        )?;
        let snapshot = tree.snapshot();
        let plan = paint_plan_at(
            &mut painter,
            surface,
            snapshot.at(Duration::ZERO),
            extent,
            dp_to_output,
            sequence,
        )?;
        let (leaf, op) = first_leaf_op(&plan)?;
        assert_ne!(leaf.placement().offset(), [0, 0]);
        assert!(initial_op.same_without_placement_in(initial_plan.shapes(), op, plan.shapes()));
    }

    let resting_snapshot = tree.snapshot();
    let resting_plan = paint_plan_at(
        &mut painter,
        surface,
        resting_snapshot.at(Duration::ZERO),
        extent,
        dp_to_output,
        4,
    )?;
    let (resting_leaf, resting_op) = first_leaf_op(&resting_plan)?;

    tree.apply_change(
        SceneTree::ROOT,
        Change::SetSlot {
            id: SceneNodeId(1),
            slot: SlotChange::Transform(clamp_slot()?),
        },
    )?;
    let animated_snapshot = tree.snapshot();
    let animated_plan = paint_plan_at(
        &mut painter,
        surface,
        animated_snapshot.at(Duration::from_millis(370)),
        extent,
        dp_to_output,
        5,
    )?;
    let (animated_leaf, animated_op) = first_leaf_op(&animated_plan)?;

    assert_eq!(
        resting_leaf.placement().offset(),
        animated_leaf.placement().offset()
    );
    assert!(resting_op.same_without_placement_in(
        resting_plan.shapes(),
        animated_op,
        animated_plan.shapes(),
    ));
    Ok(())
}

#[test]
fn repainted_packet_on_same_node_preserves_resident_id_while_updating_lowering()
-> Result<(), TestError> {
    let mut tree = SceneTree::default();
    let first_packet = Packet::new(Arc::from([DrawCommand::Fill {
        shape: Rect::new(Dp::ZERO, Dp::ZERO, Dp::new(40.0), Dp::new(20.0)).into(),
        brush: Color::WHITE.into(),
    }]))?;
    let second_packet = Packet::new(Arc::from([DrawCommand::Fill {
        shape: Rect::new(Dp::ZERO, Dp::ZERO, Dp::new(40.0), Dp::new(20.0)).into(),
        brush: Color::rgb(0x0020_80C0).into(),
    }]))?;
    tree.apply_change(
        SceneTree::ROOT,
        Change::Insert {
            id: SceneNodeId(1),
            parent: None,
            index: 0,
            node: Node::Leaf(Content::Packet(first_packet)),
        },
    )?;

    let mut painter = test_painter()?;
    let surface = lavashell_test_fixtures::issued_surface_id(3)?;
    let extent = PixelExtent::new(128, 128)?;

    let first_snapshot = tree.snapshot();
    let first_plan = paint_plan_at(
        &mut painter,
        surface,
        first_snapshot.at(Duration::ZERO),
        extent,
        Affine::IDENTITY,
        0,
    )?;
    let first_leaf = first_planned_leaf(&first_plan)?;

    let repeated_plan = paint_plan_at(
        &mut painter,
        surface,
        first_snapshot.at(Duration::ZERO),
        extent,
        Affine::IDENTITY,
        1,
    )?;
    let repeated_leaf = first_planned_leaf(&repeated_plan)?;
    assert_eq!(repeated_leaf.resident_id(), first_leaf.resident_id());
    assert_eq!(repeated_leaf.id(), first_leaf.id());
    assert_eq!(repeated_leaf.lowering(), first_leaf.lowering());
    assert!(first_leaf.lowering().is_some());

    tree.apply_change(
        SceneTree::ROOT,
        Change::SetContent {
            id: SceneNodeId(1),
            content: Content::Packet(second_packet),
        },
    )?;
    let updated_snapshot = tree.snapshot();
    let updated_plan = paint_plan_at(
        &mut painter,
        surface,
        updated_snapshot.at(Duration::ZERO),
        extent,
        Affine::IDENTITY,
        2,
    )?;
    let updated_leaf = first_planned_leaf(&updated_plan)?;
    assert_eq!(updated_leaf.resident_id(), first_leaf.resident_id());
    assert_ne!(updated_leaf.id(), first_leaf.id());
    assert_ne!(updated_leaf.lowering(), first_leaf.lowering());
    assert!(updated_leaf.lowering().is_some());
    Ok(())
}

fn insert_packet(
    tree: &mut SceneTree,
    id: u64,
    index: u32,
    commands: &Arc<[DrawCommand]>,
) -> Result<Packet, TestError> {
    let packet = Packet::new(Arc::clone(commands))?;
    tree.apply_change(
        SceneTree::ROOT,
        Change::Insert {
            id: SceneNodeId(id),
            parent: None,
            index,
            node: Node::Leaf(Content::Packet(packet.clone())),
        },
    )?;
    Ok(packet)
}

#[test]
fn scrolled_off_plain_and_transformed_packets_reuse_cached_leaves_under_new_node_keys()
-> Result<(), TestError> {
    let card_commands: Arc<[DrawCommand]> = Arc::from([DrawCommand::Fill {
        shape: Rect::new(Dp::ZERO, Dp::ZERO, Dp::new(36.0), Dp::new(18.0)).into(),
        brush: Color::WHITE.into(),
    }]);
    let rotated_commands: Arc<[DrawCommand]> = Arc::from([
        DrawCommand::Save,
        DrawCommand::Transform(Affine::rotate_about(
            Point::new(Dp::new(16.0), Dp::new(16.0)),
            25.deg(),
        )),
        DrawCommand::Fill {
            shape: Rect::new(Dp::new(8.0), Dp::new(8.0), Dp::new(16.0), Dp::new(16.0)).into(),
            brush: Color::rgb(0x0022_88cc).into(),
        },
        DrawCommand::Restore,
    ]);

    let mut tree = SceneTree::default();
    drop(insert_packet(&mut tree, 1, 0, &card_commands)?);
    let initial_rotated = insert_packet(&mut tree, 2, 1, &rotated_commands)?;
    assert!(initial_rotated.outer_rigid_transform().is_some());

    let mut painter = test_painter()?;
    let surface = lavashell_test_fixtures::issued_surface_id(4)?;
    let extent = PixelExtent::new(128, 128)?;

    let first_plan = paint_plan_at(
        &mut painter,
        surface,
        tree.snapshot().at(Duration::ZERO),
        extent,
        Affine::IDENTITY,
        0,
    )?;
    let [initial_card, initial_spinner] = first_plan.leaves() else {
        return Err(TestError::Missing("two initial planned leaves"));
    };
    assert_eq!(
        (
            painter.render_stats().cache_misses,
            painter.render_stats().cache_hits
        ),
        (2, 0)
    );

    tree.apply_change(SceneTree::ROOT, Change::Remove { id: SceneNodeId(1) })?;
    tree.apply_change(SceneTree::ROOT, Change::Remove { id: SceneNodeId(2) })?;
    let offscreen_plan = paint_plan_at(
        &mut painter,
        surface,
        tree.snapshot().at(Duration::ZERO),
        extent,
        Affine::IDENTITY,
        1,
    )?;
    assert_eq!(offscreen_plan.leaves().len(), 0);

    drop(insert_packet(&mut tree, 10, 0, &card_commands)?);
    drop(insert_packet(&mut tree, 20, 1, &rotated_commands)?);
    let returned_plan = paint_plan_at(
        &mut painter,
        surface,
        tree.snapshot().at(Duration::ZERO),
        extent,
        Affine::IDENTITY,
        2,
    )?;
    let [returned_card, returned_spinner] = returned_plan.leaves() else {
        return Err(TestError::Missing("two returned planned leaves"));
    };
    assert_eq!(
        (
            painter.render_stats().cache_misses,
            painter.render_stats().cache_hits
        ),
        (2, 2)
    );
    assert_eq!(returned_card.resident_id(), initial_card.resident_id());
    assert_eq!(returned_card.id(), initial_card.id());
    assert!(returned_card.lowering().is_some());
    assert_eq!(
        returned_spinner.resident_id(),
        initial_spinner.resident_id()
    );
    assert_eq!(returned_spinner.id(), initial_spinner.id());
    assert!(returned_spinner.lowering().is_some());
    Ok(())
}
