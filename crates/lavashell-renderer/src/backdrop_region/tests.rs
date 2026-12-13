// SPDX-License-Identifier: GPL-3.0-only
use super::*;
use crate::input_region::{input_cells, outline_path};
use crate::test_error::TestError;
use lavashell_core::effects::Backdrop;
use lavashell_core::geometry::Point;
use lavashell_core::scene::tree::{Content, Group, GroupValues, Node, Packet, SceneTree};
use lavashell_core::surface::SurfaceOutline;
use lavashell_core::units::{DpExt, NonNegativeDp};
use lavashell_test_fixtures::insert;
use lavashell_test_fixtures::show_all;
use std::time::Duration;

const SURFACE: Size = Size::new(Dp::new(120.0), Dp::new(80.0));

type Edges = ((f64, f64), (f64, f64));

fn rect(((left, top), (right, bottom)): Edges) -> Rect {
    Rect::new(
        Dp::new(left),
        Dp::new(top),
        Dp::new(right - left),
        Dp::new(bottom - top),
    )
}

fn backdrop(shape: impl Into<Shape>) -> Result<DrawCommand, TestError> {
    Ok(DrawCommand::Backdrop {
        shape: shape.into(),
        effect: Backdrop::blur(8.dp())?,
    })
}

fn packet(commands: Vec<DrawCommand>) -> Result<Node, TestError> {
    Ok(Node::Leaf(Content::Packet(Packet::new(commands.into())?)))
}

fn scene_of(nodes: Vec<(u64, Option<u64>, Node)>) -> Result<SceneTree, TestError> {
    let mut tree = SceneTree::default();
    let mut placed = std::collections::BTreeMap::<Option<u64>, u32>::new();
    let changes = nodes.into_iter().map(|(id, parent, node)| {
        let index = placed.entry(parent).or_default();
        let change = insert(id, parent, *index, node);
        *index += 1;
        change
    });
    show_all(&mut tree, changes.collect::<Vec<_>>())?;
    Ok(tree)
}

fn leaf_scene(commands: Vec<DrawCommand>) -> Result<SceneTree, TestError> {
    scene_of(vec![(1, None, packet(commands)?)])
}

fn cells_of(tree: &SceneTree) -> Result<Vec<Rect>, BackdropCellsError> {
    backdrop_cells(tree.snapshot().at(Duration::ZERO), SURFACE, None)
}

fn covers(cells: &[Rect], (x, y): (u32, u32)) -> usize {
    let (x, y) = (f64::from(x) + 0.5, f64::from(y) + 0.5);
    (cells.iter())
        .filter(|cell| {
            let (left, top) = (cell.x.get(), cell.y.get());
            let (right, bottom) = ((cell.x + cell.width).get(), (cell.y + cell.height).get());
            left < x && x < right && top < y && y < bottom
        })
        .count()
}

fn centre_within(((left, top), (right, bottom)): Edges, (x, y): (u32, u32)) -> bool {
    let (x, y) = (f64::from(x) + 0.5, f64::from(y) + 0.5);
    left < x && x < right && top < y && y < bottom
}

fn assert_cells(cells: &[Rect], expected: impl Fn((u32, u32)) -> bool) {
    for y in 0..80 {
        for x in 0..120 {
            let cell = (x, y);
            assert_eq!(
                covers(cells, cell),
                usize::from(expected(cell)),
                "cell {cell:?}"
            );
        }
    }
}

const LEFT_CARD: Edges = ((10.3, 8.0), (40.6, 30.2));
const RIGHT_CARD: Edges = ((70.0, 44.4), (104.7, 70.0));

#[test]
fn floating_cards_give_the_cells_centred_inside_them_and_nothing_of_the_space_between()
-> Result<(), TestError> {
    let tree = leaf_scene(vec![
        backdrop(rect(LEFT_CARD))?,
        backdrop(rect(RIGHT_CARD))?,
    ])?;
    let cells = cells_of(&tree)?;
    assert_cells(&cells, |cell| {
        centre_within(LEFT_CARD, cell) || centre_within(RIGHT_CARD, cell)
    });
    assert_eq!(cells.len(), 2);
    Ok(())
}

#[test]
fn a_rounded_card_gives_the_same_cells_as_a_window_shape_of_its_outline() -> Result<(), TestError> {
    let card = RoundedRect::new(rect(LEFT_CARD), Corners::all(9.dp()));
    let cells = cells_of(&leaf_scene(vec![backdrop(card)?])?)?;
    let shaped = input_cells(&outline_path(&SurfaceOutline::Rounded(card))?, SURFACE)?;
    assert_eq!(cells, shaped);
    assert!(cells.len() > 1);
    assert_eq!(covers(&cells, (10, 8)), 0);
    assert_eq!(covers(&cells, (25, 20)), 1);
    Ok(())
}

#[test]
fn a_card_reaching_beyond_the_surface_ends_at_its_edge() -> Result<(), TestError> {
    let beyond = ((100.0, -20.0), (200.0, 30.0));
    let cells = cells_of(&leaf_scene(vec![backdrop(rect(beyond))?])?)?;
    assert_eq!(cells, [rect(((100.0, 0.0), (120.0, 30.0)))]);
    Ok(())
}

#[test]
fn a_card_under_zero_opacity_gives_no_cells_while_a_faint_one_still_does() -> Result<(), TestError>
{
    let faded = |opacity: f64| {
        Ok::<_, TestError>(Node::Group(Group::from(GroupValues {
            opacity,
            ..GroupValues::default()
        })))
    };
    for (opacity, shown) in [(0.0, false), (0.01, true)] {
        let tree = scene_of(vec![
            (1, None, faded(opacity)?),
            (2, Some(1), packet(vec![backdrop(rect(LEFT_CARD))?])?),
        ])?;
        assert_eq!(!cells_of(&tree)?.is_empty(), shown, "group at {opacity}");
        let commands = vec![
            DrawCommand::Opacity(opacity),
            backdrop(rect(LEFT_CARD))?,
            DrawCommand::Restore,
        ];
        let packed = cells_of(&leaf_scene(commands)?)?;
        assert_eq!(!packed.is_empty(), shown, "command at {opacity}");
    }
    let layered = leaf_scene(vec![
        DrawCommand::OpacityLayer {
            alpha: 0.0,
            bounds: Rect::from_size(SURFACE),
        },
        backdrop(rect(LEFT_CARD))?,
        DrawCommand::Restore,
        backdrop(rect(RIGHT_CARD))?,
    ])?;
    assert_cells(&cells_of(&layered)?, |cell| centre_within(RIGHT_CARD, cell));
    Ok(())
}

#[test]
fn a_card_scrolled_partly_out_of_a_rounded_clip_keeps_only_the_cells_inside_the_clip()
-> Result<(), TestError> {
    let clip = RoundedRect::new(rect(((0.0, 20.0), (120.0, 60.0))), Corners::all(6.dp()));
    let card = ((10.0, 4.0), (60.0, 40.0));
    let tree = scene_of(vec![
        (
            1,
            None,
            Node::Group(Group::from(GroupValues {
                clip: Some(clip),
                ..GroupValues::default()
            })),
        ),
        (2, Some(1), packet(vec![backdrop(rect(card))?])?),
    ])?;
    let cells = cells_of(&tree)?;
    let clip_cells = input_cells(&outline_path(&SurfaceOutline::Rounded(clip))?, SURFACE)?;
    assert_cells(&cells, |cell| {
        centre_within(card, cell) && covers(&clip_cells, cell) == 1
    });
    assert_eq!(covers(&cells, (10, 20)), 1);
    assert_eq!(covers(&cells, (0, 20)), 0);
    Ok(())
}

#[test]
fn a_clip_command_bounds_the_cards_until_it_is_restored() -> Result<(), TestError> {
    let clip = ((0.0, 0.0), (25.0, 80.0));
    let tree = leaf_scene(vec![
        DrawCommand::Save,
        DrawCommand::Clip {
            rect: rect(clip),
            corners: Corners::default(),
        },
        backdrop(rect(LEFT_CARD))?,
        DrawCommand::Restore,
        backdrop(rect(RIGHT_CARD))?,
    ])?;
    assert_cells(&cells_of(&tree)?, |cell| {
        (centre_within(LEFT_CARD, cell) && centre_within(clip, cell))
            || centre_within(RIGHT_CARD, cell)
    });
    Ok(())
}

#[test]
fn a_moved_and_scaled_card_gives_the_cells_where_it_is_painted() -> Result<(), TestError> {
    let placed = Affine::translate(Point::new(30.dp(), 10.dp())).then(Affine::scale(2.0, 1.0));
    let tree = scene_of(vec![
        (
            1,
            None,
            Node::Group(Group::from(GroupValues {
                transform: placed,
                ..GroupValues::default()
            })),
        ),
        (
            2,
            Some(1),
            packet(vec![
                DrawCommand::Transform(Affine::translate(Point::new(5.dp(), 0.dp()))),
                backdrop(rect(((0.0, 0.0), (10.0, 20.0))))?,
            ])?,
        ),
    ])?;
    assert_eq!(cells_of(&tree)?, [rect(((40.0, 10.0), (60.0, 30.0)))]);
    Ok(())
}

#[test]
fn a_card_collapsed_by_its_transform_gives_no_cells() -> Result<(), TestError> {
    let tree = leaf_scene(vec![
        DrawCommand::Transform(Affine::scale(0.0, 1.0)),
        backdrop(rect(LEFT_CARD))?,
    ])?;
    assert_eq!(cells_of(&tree)?, []);
    Ok(())
}

#[test]
fn cards_are_bounded_by_the_outline_they_lie_within() -> Result<(), TestError> {
    let outline = SurfaceOutline::Rounded(RoundedRect::new(
        rect(((20.0, 0.0), (120.0, 80.0))),
        Corners::all(12.dp()),
    ));
    let within = outline_path(&outline)?;
    let tree = leaf_scene(vec![
        backdrop(rect(LEFT_CARD))?,
        backdrop(rect(RIGHT_CARD))?,
    ])?;
    let cells = backdrop_cells(tree.snapshot().at(Duration::ZERO), SURFACE, Some(&within))?;
    let shape_cells = input_cells(&within, SURFACE)?;
    assert_cells(&cells, |cell| {
        (centre_within(LEFT_CARD, cell) || centre_within(RIGHT_CARD, cell))
            && covers(&shape_cells, cell) == 1
    });
    Ok(())
}

#[test]
fn a_hollow_card_leaves_out_its_hole() -> Result<(), TestError> {
    let (outer, hole) = (((10.0, 10.0), (60.0, 50.0)), ((20.0, 20.0), (70.0, 30.0)));
    let card = RoundedRect::new(rect(outer), Corners::default())
        .minus(RoundedRect::new(rect(hole), Corners::default()));
    let cells = cells_of(&leaf_scene(vec![backdrop(card)?])?)?;
    assert_cells(&cells, |cell| {
        centre_within(outer, cell) && !centre_within(hole, cell)
    });
    Ok(())
}

#[test]
fn a_union_gives_the_cells_of_its_members_without_the_blend_between_them() -> Result<(), TestError>
{
    let (first, second) = (((10.0, 10.0), (30.0, 30.0)), ((36.0, 10.0), (56.0, 30.0)));
    let members = [first, second].map(|edges| RoundedRect::new(rect(edges), Corners::default()));
    let spacing = NonNegativeDp::try_new(12.dp())?;
    let union =
        Shape::union(members.map(UnionMember::from), spacing).ok_or(TestError::NoMembers)?;
    let cells = cells_of(&leaf_scene(vec![backdrop(union)?])?)?;
    assert_cells(&cells, |cell| {
        centre_within(first, cell) || centre_within(second, cell)
    });
    Ok(())
}

#[test]
fn a_scene_without_backdrops_gives_no_cells_even_on_a_surface_without_cells()
-> Result<(), TestError> {
    let tree = leaf_scene(vec![DrawCommand::Fill {
        shape: rect(LEFT_CARD).into(),
        brush: lavashell_core::prelude::Color::rgb(0x0011_2233).into(),
    }])?;
    let empty = Size::new(Dp::ZERO, Dp::ZERO);
    assert_eq!(
        backdrop_cells(tree.snapshot().at(Duration::ZERO), empty, None)?,
        []
    );
    let card = leaf_scene(vec![backdrop(rect(LEFT_CARD))?])?;
    assert!(matches!(
        backdrop_cells(card.snapshot().at(Duration::ZERO), empty, None),
        Err(BackdropCellsError::Extent(_))
    ));
    Ok(())
}

const SCROLL_CLIP: Edges = ((0.0, 20.0), (120.0, 60.0));
const FIRST_SCROLLED_CARD: Edges = ((10.0, 4.0), (50.0, 40.0));
const SECOND_SCROLLED_CARD: Edges = ((60.0, 36.0), (100.0, 76.0));

fn clipped_group(edges: Edges) -> Node {
    Node::Group(Group::from(GroupValues {
        clip: Some(RoundedRect::new(rect(edges), Corners::default())),
        ..GroupValues::default()
    }))
}

fn backdrop_leaf(edges: Edges) -> Result<Node, TestError> {
    packet(vec![backdrop(rect(edges))?])
}

fn assert_both_scrolled_cards_clipped(cells: &[Rect]) {
    assert_cells(cells, |cell| {
        (centre_within(FIRST_SCROLLED_CARD, cell) || centre_within(SECOND_SCROLLED_CARD, cell))
            && centre_within(SCROLL_CLIP, cell)
    });
}

#[test]
fn a_clip_stays_on_the_cards_of_a_later_child_group_after_an_earlier_child_group_ends()
-> Result<(), TestError> {
    let tree = scene_of(vec![
        (1, None, clipped_group(SCROLL_CLIP)),
        (2, Some(1), Node::Group(Group::default())),
        (3, Some(1), Node::Group(Group::default())),
        (4, Some(2), backdrop_leaf(FIRST_SCROLLED_CARD)?),
        (5, Some(3), backdrop_leaf(SECOND_SCROLLED_CARD)?),
    ])?;
    assert_both_scrolled_cards_clipped(&cells_of(&tree)?);
    Ok(())
}

#[test]
fn a_clip_stays_on_the_cards_of_a_later_leaf_after_an_earlier_leaf_ends() -> Result<(), TestError> {
    let tree = scene_of(vec![
        (1, None, clipped_group(SCROLL_CLIP)),
        (2, Some(1), backdrop_leaf(FIRST_SCROLLED_CARD)?),
        (3, Some(1), backdrop_leaf(SECOND_SCROLLED_CARD)?),
    ])?;
    assert_both_scrolled_cards_clipped(&cells_of(&tree)?);
    Ok(())
}

#[test]
fn a_clip_command_before_a_save_still_bounds_the_cards_after_its_restore() -> Result<(), TestError>
{
    let clip = ((0.0, 0.0), (25.0, 80.0));
    let tree = leaf_scene(vec![
        DrawCommand::Clip {
            rect: rect(clip),
            corners: Corners::default(),
        },
        DrawCommand::Save,
        DrawCommand::Transform(Affine::translate(Point::new(50.dp(), 0.dp()))),
        DrawCommand::Restore,
        backdrop(rect(LEFT_CARD))?,
    ])?;
    assert_cells(&cells_of(&tree)?, |cell| {
        centre_within(LEFT_CARD, cell) && centre_within(clip, cell)
    });
    Ok(())
}

#[test]
fn a_backdrop_without_blur_or_glass_gives_no_cells() -> Result<(), TestError> {
    let unblurred = DrawCommand::Backdrop {
        shape: rect(LEFT_CARD).into(),
        effect: Backdrop::blur(Dp::ZERO)?,
    };
    let tree = leaf_scene(vec![unblurred, backdrop(rect(RIGHT_CARD))?])?;
    assert_cells(&cells_of(&tree)?, |cell| centre_within(RIGHT_CARD, cell));
    Ok(())
}
