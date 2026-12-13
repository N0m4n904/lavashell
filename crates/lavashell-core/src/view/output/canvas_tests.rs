// SPDX-License-Identifier: GPL-3.0-only
use super::*;
use crate::effects::BlendMode;
use crate::geometry::{Color, Rect};
use crate::image::{Image, ImageFit};
use crate::scene::tree::{GroupScope, NamespaceId};
use crate::shape::{Corners, Radius, RoundedRect};
use crate::test_error::{TestError, TestResult};
use crate::units::{Dp, DpExt, NonNegativeDp};

#[derive(Debug, PartialEq)]
enum Item {
    Leaf(Vec<DrawCommand>),
    Picture(Rect),
    Graft(NamespaceId),
    Scope(GroupValues, Vec<Item>),
    Group(GroupId),
}

fn items(painted: &[Painted]) -> Vec<Item> {
    (painted.iter())
        .map(|painted| match painted {
            Painted::Leaf(
                PaintedLeaf::Commands { commands, .. } | PaintedLeaf::Canvas { commands, .. },
            ) => Item::Leaf(commands.to_vec()),
            Painted::Leaf(PaintedLeaf::Image { leaf: image, .. }) => {
                Item::Picture(image.destination())
            }
            Painted::Leaf(PaintedLeaf::Stream { leaf: stream, .. }) => {
                Item::Picture(stream.destination())
            }
            Painted::Leaf(PaintedLeaf::Graft(namespace)) => Item::Graft(*namespace),
            Painted::Scope {
                values,
                items: inner,
                ..
            } => Item::Scope(values.clone(), items(inner)),
            Painted::Group { id, .. } => Item::Group(*id),
            Painted::ComponentSlot(id) => Item::Group(GroupId::Component(*id)),
        })
        .collect()
}

const BOUNDS: Rect = Rect::new(Dp::ZERO, Dp::ZERO, Dp::new(100.0), Dp::new(80.0));

const BLUR: NonNegativeDp = crate::constant!(NonNegativeDp::try_new(Dp::new(2.0)));

fn fill(x: f64) -> DrawCommand {
    DrawCommand::Fill {
        shape: Rect::new(Dp::new(x), Dp::ZERO, 4.dp(), 4.dp()).into(),
        brush: Color::WHITE.into(),
    }
}

fn clip(corners: Corners<Radius>) -> Scope {
    Scope::clip(BOUNDS, corners)
}

fn picture() -> Painted {
    let image = Image::encoded(Vec::new(), 8, 8);
    let leaf = ImageLeaf::fitted(image, BOUNDS, ImageFit::Stretch, BOUNDS.size());
    Painted::Leaf(PaintedLeaf::Image { owner: None, leaf })
}

fn component(commands: Vec<DrawCommand>) -> Painted {
    Painted::Group {
        id: GroupId::Component(NodeId(7)),
        group: placed_at(Point::new(10.dp(), 20.dp())),
        items: [Painted::Leaf(PaintedLeaf::Commands {
            owner: None,
            commands: commands.into(),
        })]
        .into(),
    }
}

const COMPONENT: Item = Item::Group(GroupId::Component(NodeId(7)));

#[test]
fn a_scope_without_nested_items_paints_as_commands_of_the_leaf() {
    let mut canvas = Canvas::default();
    canvas.push(fill(0.0));
    canvas.open_scope(clip(Corners::default()));
    canvas.push(fill(1.0));
    canvas.close();
    let clipped = DrawCommand::Clip {
        rect: BOUNDS,
        corners: Corners::default(),
    };
    assert_eq!(
        items(&canvas.finish()),
        [Item::Leaf(vec![
            fill(0.0),
            DrawCommand::Save,
            clipped,
            fill(1.0),
            DrawCommand::Restore,
        ])]
    );
}

#[test]
fn a_nested_component_paints_between_the_leaves_before_and_after_it() {
    let mut canvas = Canvas::default();
    canvas.push(fill(0.0));
    canvas.nest(component(vec![fill(5.0)]));
    canvas.push(fill(1.0));
    assert_eq!(
        items(&canvas.finish()),
        [
            Item::Leaf(vec![fill(0.0)]),
            COMPONENT,
            Item::Leaf(vec![fill(1.0)]),
        ]
    );
}

#[test]
fn a_clip_open_around_a_nested_component_becomes_a_group() {
    let rounded = Corners::all(6.dp());
    let mut canvas = Canvas::default();
    canvas.push(fill(0.0));
    canvas.open_scope(clip(rounded.into()));
    canvas.push(fill(1.0));
    canvas.nest(component(vec![fill(5.0)]));
    canvas.push(fill(2.0));
    canvas.close();
    canvas.push(fill(3.0));
    let clipped = GroupValues {
        clip: Some(RoundedRect::new(BOUNDS, rounded)),
        ..GroupValues::default()
    };
    assert_eq!(
        items(&canvas.finish()),
        [
            Item::Leaf(vec![fill(0.0)]),
            Item::Scope(
                clipped,
                vec![
                    Item::Leaf(vec![fill(1.0)]),
                    COMPONENT,
                    Item::Leaf(vec![fill(2.0)]),
                ]
            ),
            Item::Leaf(vec![fill(3.0)]),
        ]
    );
}

#[test]
fn scopes_open_around_a_nested_component_nest_in_the_order_they_opened() {
    let moved = Affine::translate(Point::new(3.dp(), 4.dp()));
    let mut canvas = Canvas::default();
    canvas.open_scope(Scope::transform(moved));
    canvas.open_scope(Scope::opacity(0.5));
    canvas.nest(component(vec![fill(5.0)]));
    canvas.close();
    canvas.close();
    let faded = GroupValues {
        opacity: 0.5,
        ..GroupValues::default()
    };
    let transformed = GroupValues {
        transform: moved,
        ..GroupValues::default()
    };
    assert_eq!(
        items(&canvas.finish()),
        [Item::Scope(
            transformed,
            vec![Item::Scope(faded, vec![COMPONENT])]
        )]
    );
}

#[test]
fn an_effect_layer_without_nested_items_paints_as_commands_of_the_leaf() {
    let mut canvas = Canvas::default();
    canvas.open_scope(Scope::effect(BOUNDS, BLUR, None));
    canvas.push(fill(0.0));
    canvas.close();
    let effect = DrawCommand::EffectLayer {
        bounds: BOUNDS,
        blend: BlendMode::SourceOver,
        blur: BLUR,
        filter: None,
    };
    assert_eq!(
        items(&canvas.finish()),
        [Item::Leaf(vec![
            DrawCommand::Save,
            effect,
            fill(0.0),
            DrawCommand::Restore,
            DrawCommand::Restore,
        ])]
    );
}

#[test]
fn an_effect_layer_around_a_nested_component_becomes_a_scoped_group() {
    let mut canvas = Canvas::default();
    canvas.open_scope(Scope::effect(BOUNDS, BLUR, None));
    canvas.push(fill(0.0));
    canvas.nest(component(vec![fill(5.0)]));
    canvas.close();
    let scoped = GroupValues {
        scope: Some(
            GroupScope::Effect {
                bounds: BOUNDS,
                blur: BLUR,
                filter: None,
            }
            .into(),
        ),
        ..GroupValues::default()
    };
    assert_eq!(
        items(&canvas.finish()),
        [Item::Scope(
            scoped,
            vec![Item::Leaf(vec![fill(0.0)]), COMPONENT]
        )]
    );
}

#[test]
fn a_clip_with_elliptical_corners_around_an_image_becomes_a_scoped_group() {
    let elliptical = Corners::all(Radius::new(4.dp(), 8.dp()));
    let mut canvas = Canvas::default();
    canvas.open_scope(clip(elliptical));
    canvas.nest(picture());
    canvas.close();
    let scoped = GroupValues {
        scope: Some(
            GroupScope::Clip {
                rect: BOUNDS,
                corners: elliptical,
            }
            .into(),
        ),
        ..GroupValues::default()
    };
    assert_eq!(
        items(&canvas.finish()),
        [Item::Scope(scoped, vec![Item::Picture(BOUNDS)])]
    );
}

#[test]
fn an_image_paints_between_the_leaves_before_and_after_it() {
    let mut canvas = Canvas::default();
    canvas.push(fill(0.0));
    canvas.nest(picture());
    canvas.push(fill(1.0));
    assert_eq!(
        items(&canvas.finish()),
        [
            Item::Leaf(vec![fill(0.0)]),
            Item::Picture(BOUNDS),
            Item::Leaf(vec![fill(1.0)]),
        ]
    );
}

#[test]
fn a_group_contains_what_was_painted_while_it_was_open() -> TestResult {
    let mut canvas = Canvas::default();
    canvas.push(fill(0.0));
    canvas.open_group(GroupId::Content(NodeId(3)), Group::default());
    canvas.push(fill(1.0));
    canvas.close();
    let painted = canvas.finish();
    let Some(Painted::Group { items: inner, .. }) = painted.get(1) else {
        return Err(TestError::Absent("a group after the first leaf"));
    };
    assert_eq!(items(inner), [Item::Leaf(vec![fill(1.0)])]);
    assert_eq!(items(&painted[..1]), [Item::Leaf(vec![fill(0.0)])]);
    Ok(())
}

#[test]
fn a_merged_leaf_keeps_its_first_owner_and_scopes_and_appends_inherit_when_empty() {
    let mut canvas = Canvas::default();
    canvas.set_owner(Some(NodeId(10)));
    canvas.push(fill(0.0));
    canvas.set_owner(Some(NodeId(20)));
    canvas.push(fill(1.0));
    canvas.append(vec![Painted::Leaf(PaintedLeaf::Commands {
        owner: Some(NodeId(30)),
        commands: Arc::from([fill(2.0)]),
    })]);
    canvas.nest(picture());
    canvas.set_owner(Some(NodeId(40)));
    canvas.open_scope(Scope::opacity(0.5));
    canvas.set_owner(Some(NodeId(50)));
    canvas.push(fill(3.0));
    canvas.close();
    canvas.nest(picture());
    canvas.set_owner(None);
    canvas.open_scope(Scope::opacity(0.8));
    canvas.set_owner(Some(NodeId(60)));
    canvas.push(fill(4.0));
    canvas.close();
    canvas.nest(picture());
    canvas.set_owner(Some(NodeId(70)));
    canvas.append(vec![Painted::Leaf(PaintedLeaf::Commands {
        owner: None,
        commands: Arc::from([fill(5.0)]),
    })]);
    canvas.nest(picture());
    canvas.set_owner(Some(NodeId(80)));
    canvas.open_scope(Scope::opacity(0.6));
    canvas.nest(picture());
    canvas.close();

    let painted = canvas.finish();
    let owners: Vec<Option<NodeId>> = painted
        .iter()
        .map(|item| match item {
            Painted::Leaf(
                PaintedLeaf::Commands { owner, .. }
                | PaintedLeaf::Image { owner, .. }
                | PaintedLeaf::Stream { owner, .. },
            )
            | Painted::Scope { owner, .. } => *owner,
            Painted::Leaf(PaintedLeaf::Canvas { node, .. }) => Some(*node),
            Painted::Leaf(PaintedLeaf::Graft(_))
            | Painted::Group { .. }
            | Painted::ComponentSlot(_) => None,
        })
        .collect();
    assert_eq!(
        owners,
        [
            Some(NodeId(10)),
            None,
            Some(NodeId(40)),
            None,
            Some(NodeId(60)),
            None,
            Some(NodeId(70)),
            None,
            Some(NodeId(80)),
        ]
    );
}
