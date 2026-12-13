// SPDX-License-Identifier: GPL-3.0-only
use super::test_changes::{LEAF, show_all, with_leaf};
use super::test_changes::{fill, fill_content, insert, square, white_fill};
use super::*;
use crate::geometry::Point;
use crate::scene::Affine;
use crate::test_error::{Required, TestResult};
use crate::units::DpExt;
use std::time::Duration;

fn packet() -> Result<Packet, UnbalancedRestore> {
    Packet::new(Arc::from([white_fill(square())]))
}

#[derive(Debug, PartialEq)]
enum Seen {
    Group(u64),
    Graft(u64),
    Leaf(u64),
    Exit,
}

use Seen::{Exit, Graft as G, Group as Gr, Leaf as L};

struct Recorder(Vec<Seen>);

impl PaintVisitor<'_> for Recorder {
    type Saved = ();

    fn group(&mut self, group: PlacedGroup) {
        self.0.push(Gr(group.key.node.0));
    }

    fn graft(&mut self, key: NodeKey, _: NamespaceId) {
        self.0.push(G(key.node.0));
    }

    fn leaf(&mut self, leaf: PlacedLeaf<'_>) {
        self.0.push(L(leaf.key.node.0));
    }

    fn exit(&mut self, (): ()) {
        self.0.push(Exit);
    }
}

fn seen(tree: &SceneTree) -> Vec<Seen> {
    seen_in(tree.snapshot().at(Duration::ZERO))
}

fn seen_in(scene: Presented<'_>) -> Vec<Seen> {
    let mut recorder = Recorder(Vec::new());
    scene.paint_order().walk(&mut recorder);
    recorder.0
}

fn nested() -> Result<SceneTree, ApplyError> {
    let mut tree = SceneTree::default();
    let changes = [
        insert(1, None, 0, Node::Group(Group::default())),
        insert(2, Some(1), 0, fill(square())?),
        insert(3, Some(1), 1, Node::Group(Group::default())),
        insert(4, Some(3), 0, fill(square())?),
        insert(5, None, 1, fill(square())?),
    ];
    show_all(&mut tree, changes)?;
    Ok(tree)
}

#[test]
fn inserts_moves_and_removals_preserve_the_paint_order_of_the_tree() -> TestResult {
    let mut tree = nested()?;
    assert_eq!(seen(&tree), [Gr(1), L(2), Gr(3), L(4), Exit, Exit, L(5)]);
    let moved = Change::Move {
        id: SceneNodeId(5),
        parent: Some(SceneNodeId(3)),
        index: 0,
    };
    tree.apply_change(SceneTree::ROOT, moved)?;
    assert_eq!(seen(&tree), [Gr(1), L(2), Gr(3), L(5), L(4), Exit, Exit]);
    let removed = Change::Remove { id: SceneNodeId(3) };
    tree.apply_change(SceneTree::ROOT, removed)?;
    assert_eq!(seen(&tree), [Gr(1), L(2), Exit]);
    let under_removed = insert(6, Some(3), 0, fill(square())?);
    let error = tree.apply_change(SceneTree::ROOT, under_removed);
    assert_eq!(error, Err(ApplyError::UnknownNode(SceneNodeId(3))));
    tree.apply_change(SceneTree::ROOT, insert(4, None, 1, fill(square())?))?;
    assert_eq!(seen(&tree), [Gr(1), L(2), Exit, L(4)]);
    Ok(())
}

#[test]
fn changes_that_would_break_the_structure_fail_and_leave_the_tree_as_it_was() -> TestResult {
    let mut tree = nested()?;
    let invalid = [
        (
            Change::Move {
                id: SceneNodeId(1),
                parent: Some(SceneNodeId(3)),
                index: 0,
            },
            ApplyError::Cycle(SceneNodeId(1)),
        ),
        (
            insert(6, Some(2), 0, fill(square())?),
            ApplyError::NotAGroup(SceneNodeId(2)),
        ),
        (
            insert(2, None, 0, fill(square())?),
            ApplyError::DuplicateNode(SceneNodeId(2)),
        ),
        (
            insert(6, None, 3, fill(square())?),
            ApplyError::IndexPastEnd {
                index: 3,
                children: 2,
            },
        ),
        (
            Change::Move {
                id: SceneNodeId(5),
                parent: None,
                index: 2,
            },
            ApplyError::IndexPastEnd {
                index: 2,
                children: 1,
            },
        ),
        (
            Change::SetSlot {
                id: SceneNodeId(2),
                slot: SlotChange::Opacity(Slot::Value(0.5)),
            },
            ApplyError::NotAGroup(SceneNodeId(2)),
        ),
        (
            Change::SetContent {
                id: SceneNodeId(1),
                content: Content::Graft(SceneTree::ROOT),
            },
            ApplyError::NotALeaf(SceneNodeId(1)),
        ),
    ];
    for (change, error) in invalid {
        assert_eq!(tree.apply_change(SceneTree::ROOT, change), Err(error));
    }
    assert_eq!(seen(&tree), [Gr(1), L(2), Gr(3), L(4), Exit, Exit, L(5)]);
    Ok(())
}

#[test]
fn a_parent_in_another_namespace_fails() -> TestResult {
    let mut tree = SceneTree::default();
    let other = NamespaceIds::default().next_id()?;
    tree.create_namespace(other)?;
    let group = insert(7, None, 0, Node::Group(Group::default()));
    tree.apply_change(other, group)?;
    let error = tree.apply_change(SceneTree::ROOT, insert(8, Some(7), 0, fill(square())?));
    assert_eq!(error, Err(ApplyError::UnknownNode(SceneNodeId(7))));
    Ok(())
}

#[test]
fn a_change_to_an_unknown_namespace_fails_and_leaves_the_tree_as_it_was() -> TestResult {
    let mut tree = nested()?;
    let unknown = NamespaceIds::default().next_id()?;
    let changes = [
        insert(9, None, 0, fill(square())?),
        Change::Remove { id: SceneNodeId(1) },
        Change::Move {
            id: SceneNodeId(1),
            parent: None,
            index: 0,
        },
        Change::SetContent {
            id: SceneNodeId(2),
            content: fill_content(square())?,
        },
        Change::SetSlot {
            id: SceneNodeId(1),
            slot: SlotChange::Opacity(Slot::Value(0.5)),
        },
    ];
    for change in changes {
        let error = tree.apply_change(unknown, change);
        assert_eq!(error, Err(ApplyError::UnknownNamespace(unknown)));
    }
    assert_eq!(seen(&tree), [Gr(1), L(2), Gr(3), L(4), Exit, Exit, L(5)]);
    Ok(())
}

#[test]
fn a_graft_paints_its_namespace_in_place_once_and_never_inside_itself() -> TestResult {
    let mut tree = SceneTree::default();
    let mut ids = NamespaceIds::default();
    let grafted = ids.next_id()?;
    tree.create_namespace(grafted)?;
    tree.apply_change(grafted, insert(1, None, 0, fill(square())?))?;
    let graft = |id| insert(id, None, 0, Node::Leaf(Content::Graft(grafted)));
    tree.apply_change(SceneTree::ROOT, graft(9))?;
    assert_eq!(seen(&tree), [G(9), L(1), Exit]);
    let error = tree.apply_change(SceneTree::ROOT, graft(10));
    assert_eq!(error, Err(ApplyError::AlreadyGrafted(grafted)));
    let back = insert(2, None, 0, Node::Leaf(Content::Graft(SceneTree::ROOT)));
    let error = tree.apply_change(grafted, back);
    assert_eq!(error, Err(ApplyError::GraftCycle(SceneTree::ROOT)));
    let inner = ids.next_id()?;
    tree.create_namespace(inner)?;
    let graft_inner = insert(3, None, 0, Node::Leaf(Content::Graft(inner)));
    tree.apply_change(grafted, graft_inner)?;
    let graft_outer = || insert(1, None, 0, Node::Leaf(Content::Graft(grafted)));
    let error = tree.apply_change(inner, graft_outer());
    assert_eq!(error, Err(ApplyError::AlreadyGrafted(grafted)));
    let ungraft = Change::Remove { id: SceneNodeId(9) };
    tree.apply_change(SceneTree::ROOT, ungraft)?;
    let error = tree.apply_change(inner, graft_outer());
    assert_eq!(error, Err(ApplyError::GraftCycle(grafted)));
    Ok(())
}

#[test]
fn the_world_transform_of_a_leaf_applies_the_innermost_group_first() -> TestResult {
    let mut tree = SceneTree::default();
    let group = |transform| {
        Node::Group(Group {
            transform: Slot::Value(transform),
            ..Group::default()
        })
    };
    let changes = [
        insert(
            1,
            None,
            0,
            group(Affine::translate(Point::new(10.dp(), 0.dp()))),
        ),
        insert(2, Some(1), 0, group(Affine::scale(2.0, 2.0))),
        insert(3, Some(2), 0, fill(square())?),
    ];
    show_all(&mut tree, changes)?;
    let world = tree
        .snapshot()
        .at(Duration::ZERO)
        .paint_order()
        .leaves()
        .next()
        .required("leaf")?
        .world;
    assert_eq!(
        world.map_point(Point::new(1.dp(), 1.dp())),
        Point::new(12.dp(), 2.dp())
    );
    Ok(())
}

#[test]
fn a_tree_with_one_leaf_shows_it_and_applies_changes_of_that_leaf() -> TestResult {
    let mut tree = with_leaf([white_fill(square())])?;
    assert_eq!(seen(&tree), [L(LEAF.node.0)]);
    let replaced = Change::SetContent {
        id: LEAF.node,
        content: fill_content(square())?,
    };
    tree.apply_change(SceneTree::ROOT, replaced)?;
    assert_eq!(seen(&tree), [L(LEAF.node.0)]);
    Ok(())
}

#[test]
fn every_live_packet_has_a_generation_of_its_own() -> TestResult {
    let first = packet()?;
    let second = packet()?;
    assert_ne!(second.generation(), first.generation());
    Ok(())
}

#[test]
fn a_snapshot_keeps_showing_its_moment_while_the_tree_changes() -> TestResult {
    let mut tree = nested()?;
    let snapshot = tree.snapshot();
    let changes = [
        Change::Move {
            id: SceneNodeId(5),
            parent: Some(SceneNodeId(3)),
            index: 0,
        },
        Change::Remove { id: SceneNodeId(2) },
        insert(6, Some(1), 0, fill(square())?),
        Change::SetSlot {
            id: SceneNodeId(1),
            slot: SlotChange::Opacity(Slot::Value(0.5)),
        },
    ];
    show_all(&mut tree, changes)?;
    assert_eq!(seen(&tree), [Gr(1), L(6), Gr(3), L(5), L(4), Exit, Exit]);
    let shown = seen_in(snapshot.at(Duration::ZERO));
    assert_eq!(shown, [Gr(1), L(2), Gr(3), L(4), Exit, Exit, L(5)]);
    let half_opaque = |scene: Presented<'_>| scene.commands().contains(&DrawCommand::Opacity(0.5));
    assert!(half_opaque(tree.snapshot().at(Duration::ZERO)));
    assert!(!half_opaque(snapshot.at(Duration::ZERO)));
    Ok(())
}

#[test]
fn snapshots_share_the_nodes_that_the_tree_did_not_change_between_them() -> TestResult {
    let mut tree = nested()?;
    let before = tree.snapshot();
    let replaced = Change::SetContent {
        id: SceneNodeId(4),
        content: fill_content(square())?,
    };
    tree.apply_change(SceneTree::ROOT, replaced)?;
    let after = tree.snapshot();
    let packets = |snapshot: &SceneSnapshot| -> Vec<Option<*const Packet>> {
        (snapshot.at(Duration::ZERO).paint_order().leaves())
            .map(|leaf| match leaf.content {
                LeafContent::Packet(packet) => Some(std::ptr::from_ref(packet)),
                LeafContent::Image(_) | LeafContent::Stream(_) => None,
            })
            .collect()
    };
    let shared: Vec<bool> = (packets(&before).into_iter())
        .zip(packets(&after))
        .map(|(old, new)| old == new)
        .collect();
    assert_eq!(shared, [true, false, true]);
    Ok(())
}

#[test]
fn packet_splits_only_balanced_outer_rigid_transforms() -> TestResult {
    use crate::geometry::Point;
    use crate::units::RadiansExt;
    let body = white_fill(square());
    let rotate = Affine::rotate_about(Point::new(5.dp(), 5.dp()), 45.deg());
    let wrapped = Packet::new(Arc::from([
        DrawCommand::Save,
        DrawCommand::Transform(rotate),
        body.clone(),
        DrawCommand::Restore,
    ]))?;
    let outer = wrapped
        .outer_rigid_transform()
        .required("rigid outer rotation")?;
    assert_eq!(outer.transform(), rotate);
    assert_eq!(outer.commands(), std::slice::from_ref(&body));

    let shift = Affine::translate(Point::new(3.dp(), 4.dp()));
    let nested = Packet::new(Arc::from([
        DrawCommand::Save,
        DrawCommand::Transform(shift),
        DrawCommand::Save,
        DrawCommand::Transform(rotate),
        body.clone(),
        DrawCommand::Restore,
        DrawCommand::Restore,
    ]))?;
    let outer = nested
        .outer_rigid_transform()
        .required("nested rigid transforms")?;
    assert_eq!(outer.transform(), shift.then(rotate));
    assert_eq!(outer.commands(), std::slice::from_ref(&body));

    for non_rigid in [
        Affine::scale(2.0, 2.0),
        Affine::scale(-1.0, 1.0),
        Affine::scale(0.0, 0.0),
        Affine {
            xy: 0.25,
            ..Affine::IDENTITY
        },
        Affine {
            xx: f64::NAN,
            ..Affine::IDENTITY
        },
    ] {
        let packet = Packet::new(Arc::from([
            DrawCommand::Save,
            DrawCommand::Transform(non_rigid),
            body.clone(),
            DrawCommand::Restore,
        ]))?;
        assert_eq!(packet.outer_rigid_transform(), None);
    }

    let siblings = Packet::new(Arc::from([
        DrawCommand::Save,
        DrawCommand::Transform(rotate),
        body.clone(),
        DrawCommand::Restore,
        DrawCommand::Save,
        DrawCommand::Transform(shift),
        body,
        DrawCommand::Restore,
    ]))?;
    assert_eq!(siblings.outer_rigid_transform(), None);
    Ok(())
}

#[test]
fn deeply_nested_and_partial_outer_rigid_transforms_split_to_exact_depth() -> TestResult {
    use crate::units::RadiansExt;
    let body = white_fill(square());
    let shift = Affine::translate(Point::new(3.dp(), 4.dp()));
    let rotate = Affine::rotate_about(Point::new(5.dp(), 5.dp()), 45.deg());
    let wrapped_siblings = Packet::new(Arc::from([
        DrawCommand::Save,
        DrawCommand::Transform(shift),
        DrawCommand::Save,
        DrawCommand::Transform(rotate),
        body.clone(),
        DrawCommand::Restore,
        DrawCommand::Save,
        DrawCommand::Transform(shift),
        body.clone(),
        DrawCommand::Restore,
        DrawCommand::Restore,
    ]))?;
    let outer = wrapped_siblings
        .outer_rigid_transform()
        .required("outer transform wrapping sibling scopes")?;
    assert_eq!(outer.transform(), shift);
    assert_eq!(outer.commands().len(), 8);

    let unclosed = Packet::new(Arc::from([
        DrawCommand::Save,
        DrawCommand::Transform(shift),
        DrawCommand::Save,
        body.clone(),
        DrawCommand::Restore,
    ]))?;
    assert_eq!(unclosed.outer_rigid_transform(), None);

    let depth = 500_usize;
    let step = Affine::translate(Point::new(1.dp(), 2.dp()));
    let mut deep = Vec::with_capacity(depth * 3 + 1);
    for _ in 0..depth {
        deep.push(DrawCommand::Save);
        deep.push(DrawCommand::Transform(step));
    }
    deep.push(body.clone());
    deep.resize(depth * 3 + 1, DrawCommand::Restore);
    let deep_packet = Packet::new(Arc::from(deep))?;
    let outer = deep_packet
        .outer_rigid_transform()
        .required("deeply nested rigid transforms")?;
    assert_eq!(
        outer.transform(),
        Affine::translate(Point::new(500.dp(), 1000.dp()))
    );
    assert_eq!(outer.commands(), std::slice::from_ref(&body));
    Ok(())
}
