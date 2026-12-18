// SPDX-License-Identifier: GPL-3.0-only
use super::*;

fn translated(x: f64, y: f64) -> Slot<Affine> {
    Slot::Value(Affine::translate(Point::new(Dp::new(x), Dp::new(y))))
}

fn card_inside_pixel_group(parent: (f64, f64), child: (f64, f64)) -> Result<SceneTree, TestError> {
    let mut tree = scrolled_card_tree(Group {
        transform: translated(parent.0, parent.1),
        ..Group::default()
    })?;
    tree.apply_change(
        SceneTree::ROOT,
        Change::Insert {
            id: SceneNodeId(3),
            parent: Some(SceneNodeId(1)),
            index: 1,
            node: Node::Group(Group {
                transform: translated(child.0, child.1),
                translation_alignment: TranslationAlignment::Pixel,
                ..Group::default()
            }),
        },
    )?;
    tree.apply_change(
        SceneTree::ROOT,
        Change::Insert {
            id: SceneNodeId(4),
            parent: Some(SceneNodeId(3)),
            index: 0,
            node: Node::Leaf(Content::Packet(card_packet()?)),
        },
    )?;
    Ok(tree)
}

fn pixel_group_card(
    painter: &mut Painter,
    tree: &SceneTree,
    sequence: u64,
) -> Result<ExecutionPlan, TestError> {
    let surface = lavashell_test_fixtures::issued_surface_id(3)?;
    let snapshot = tree.snapshot();
    paint_plan_at(
        painter,
        surface,
        snapshot.at(Duration::ZERO),
        PixelExtent::new(256, 512)?,
        Affine::IDENTITY,
        sequence,
    )
}

fn second_leaf_op(plan: &ExecutionPlan) -> Result<(&PlannedLeaf, &PrimitiveOp), TestError> {
    let leaf = plan
        .leaves()
        .get(1)
        .ok_or(TestError::Missing("second leaf"))?;
    let op = plan
        .ops()
        .get(leaf.ops().start)
        .ok_or(TestError::Missing("planned op"))?;
    Ok((leaf, op))
}

#[test]
fn a_pixel_group_under_a_fractional_parent_lands_on_whole_device_pixels() -> Result<(), TestError> {
    let mut painter = test_painter()?;
    let aligned = card_inside_pixel_group((0.0, 0.0), (6.0, 12.0))?;
    let fractional = card_inside_pixel_group((0.25, 0.5), (5.5, 11.25))?;
    let aligned_plan = pixel_group_card(&mut painter, &aligned, 0)?;
    let fractional_plan = pixel_group_card(&mut painter, &fractional, 1)?;
    let (aligned_leaf, aligned_op) = second_leaf_op(&aligned_plan)?;
    let (fractional_leaf, fractional_op) = second_leaf_op(&fractional_plan)?;
    assert_eq!(
        fractional_leaf.placement().offset(),
        aligned_leaf.placement().offset()
    );
    assert!(aligned_op.same_without_placement_in(
        aligned_plan.shapes(),
        fractional_op,
        fractional_plan.shapes(),
    ));
    Ok(())
}
