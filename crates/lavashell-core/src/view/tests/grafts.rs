// SPDX-License-Identifier: GPL-3.0-only
use super::*;
use crate::geometry::Axis;
use crate::scene::Affine;
use crate::scene::tree::{
    GroupValues, NamespaceId, NodeKey, PaintVisitor, PlacedGroup, PlacedLeaf, SceneNodeId,
};
use crate::shape::RoundedRect;
use crate::ui::{InputFilter, InputPropagation};
use std::cell::RefCell;
use std::rc::Rc;
use std::time::Duration;

#[path = "grafts/guest.rs"]
mod guest;
#[path = "grafts/input.rs"]
mod input;
#[path = "grafts/pointer.rs"]
mod pointer;

#[derive(Debug, PartialEq)]
enum Walked {
    Group(GroupValues),
    Graft {
        key: SceneNodeId,
        namespace: NamespaceId,
    },
    Leaf,
    Exit,
}

struct WalkRecorder(Vec<Walked>);

impl PaintVisitor<'_> for WalkRecorder {
    type Saved = ();

    fn group(&mut self, group: PlacedGroup) {
        self.0.push(Walked::Group(group.values));
    }

    fn graft(&mut self, key: NodeKey, namespace: NamespaceId) {
        self.0.push(Walked::Graft {
            key: key.node,
            namespace,
        });
    }

    fn leaf(&mut self, _: PlacedLeaf<'_>) {
        self.0.push(Walked::Leaf);
    }

    fn exit(&mut self, (): ()) {
        self.0.push(Walked::Exit);
    }
}

fn walked(scene: &Scene) -> Vec<Walked> {
    let mut recorder = WalkRecorder(Vec::new());
    let snapshot = scene.snapshot();
    snapshot
        .at(Duration::ZERO)
        .paint_order()
        .walk(&mut recorder);
    recorder.0
}

fn grafted_namespaces(scene: &Scene) -> Vec<(SceneNodeId, NamespaceId)> {
    (walked(scene).into_iter())
        .filter_map(|walked| match walked {
            Walked::Graft { key, namespace } => Some((key, namespace)),
            Walked::Group(_) | Walked::Leaf | Walked::Exit => None,
        })
        .collect()
}

#[derive(Clone, Debug, PartialEq)]
enum Heard {
    Intercepted(Shortcut),
    Key(&'static str, Shortcut),
    Text(&'static str, String),
    Wheel(&'static str, Dp),
    Context(&'static str, Point),
    Activated(&'static str, Option<Point>),
}

fn local(x: f64, y: f64) -> Point {
    Point::new(Dp::new(x), Dp::new(y))
}

fn handling(
    node: &'static str,
    heard: &State<Vec<Heard>>,
    handles: fn(&Heard) -> bool,
) -> Modifier {
    let (keys, texts) = (heard.clone(), heard.clone());
    Modifier::new()
        .on_key(move |shortcut| {
            let key = Heard::Key(node, shortcut);
            let taken = handles(&key);
            keys.update(|heard| heard.push(key));
            taken
        })
        .on_text(move |text| {
            let text = Heard::Text(node, text.to_owned());
            let taken = handles(&text);
            texts.update(|heard| heard.push(text));
            taken
        })
}

fn listening(node: &'static str, heard: &State<Vec<Heard>>) -> Modifier {
    let (wheels, contexts) = (heard.clone(), heard.clone());
    handling(node, heard, |_| false)
        .on_scroll(move |delta| wheels.update(|heard| heard.push(Heard::Wheel(node, delta))))
        .on_context(move |request| {
            contexts.update(|heard| heard.push(Heard::Context(node, request.position)));
        })
}

#[derive(Debug, PartialEq)]
enum Answer {
    Handled,
    Unhandled,
    BubblesFurther,
    Forwarded,
}

fn answer(outcome: InputOutcome) -> Answer {
    answered(outcome).0
}

fn answered(outcome: InputOutcome) -> (Answer, Option<BubbleTicket>) {
    match outcome {
        InputOutcome::Handled => (Answer::Handled, None),
        InputOutcome::Unhandled(None) => (Answer::Unhandled, None),
        InputOutcome::Unhandled(Some(ticket)) => (Answer::BubblesFurther, Some(ticket)),
        InputOutcome::Forwarded => (Answer::Forwarded, None),
    }
}

fn inbox() -> (Rc<GraftInbox>, Rc<dyn GraftInput>) {
    let inbox = Rc::new(GraftInbox::default());
    let input: Rc<dyn GraftInput> = inbox.clone();
    (inbox, input)
}

fn unobserved_input() -> Rc<dyn GraftInput> {
    inbox().1
}

fn delivered(inbox: &GraftInbox) -> Vec<InputEvent> {
    (inbox.take().into_iter())
        .map(|delivery| match delivery {
            GraftDelivery::Forwarded(event) | GraftDelivery::Offered(event, _) => event,
        })
        .collect()
}

fn answerable(inbox: &GraftInbox) -> Vec<(InputEvent, bool)> {
    (inbox.take().into_iter())
        .map(|delivery| match delivery {
            GraftDelivery::Forwarded(event) => (event, false),
            GraftDelivery::Offered(event, _) => (event, true),
        })
        .collect()
}

#[test]
fn a_graft_paints_its_namespace_inside_a_group_clipped_to_its_laid_out_box() -> TestResult {
    let mut scene = Scene::default();
    let namespace = scene.create_namespace()?;
    let input = unobserved_input();
    let mut view = View::new(crate::platform::fixture::facts(), move |ui| {
        let card = Modifier::new().padding(4.dp());
        ui.layout(Axis::Vertical, card, |ui| {
            ui.spacer(10.dp(), 10.dp(), Modifier::new());
            let size = Size::new(64.dp(), 36.dp());
            ui.graft(namespace, size, Rc::clone(&input), Modifier::new());
        });
    });
    advance(&mut scene, &mut view, WINDOW_SIZE, 0)?;
    let boxed = GroupValues {
        transform: Affine::translate(Point::new(4.dp(), 14.dp())),
        clip: Some(RoundedRect::new(
            Rect::new(0.dp(), 0.dp(), 64.dp(), 36.dp()),
            Corners::default(),
        )),
        ..GroupValues::default()
    };
    let shown = walked(&scene);
    let graft_at = (shown.iter())
        .position(|walked| matches!(walked, Walked::Graft { .. }))
        .required("the graft")?;
    assert_eq!(shown.get(graft_at - 1), Some(&Walked::Group(boxed)));
    assert_eq!(
        shown.get(graft_at + 1..graft_at + 3),
        Some(&[Walked::Exit, Walked::Exit][..])
    );
    Ok(())
}

#[test]
fn grafts_that_swap_places_keep_their_scene_nodes() -> TestResult {
    let mut scene = Scene::default();
    let (first, second) = (scene.create_namespace()?, scene.create_namespace()?);
    let input = unobserved_input();
    let swapped = State::new(false);
    let order = swapped.clone();
    let mut view = View::new(crate::platform::fixture::facts(), move |ui| {
        let shown = if order.get() {
            [second, first]
        } else {
            [first, second]
        };
        ui.layout(Axis::Vertical, Modifier::new(), |ui| {
            for namespace in shown {
                let size = Size::new(40.dp(), 20.dp());
                ui.graft(namespace, size, Rc::clone(&input), Modifier::new());
            }
        });
    });
    advance(&mut scene, &mut view, WINDOW_SIZE, 0)?;
    let before = grafted_namespaces(&scene);
    swapped.set(true);
    advance(&mut scene, &mut view, WINDOW_SIZE, 16)?;
    let after = grafted_namespaces(&scene);
    assert_eq!((before.len(), after.len()), (2, 2));
    assert_eq!(after, [before[1], before[0]]);
    Ok(())
}

#[test]
fn two_grafts_of_one_namespace_fail_the_composition_around_them() -> TestResult {
    let mut scene = Scene::default();
    let namespace = scene.create_namespace()?;
    let input = unobserved_input();
    let mut view = View::new(crate::platform::fixture::facts(), move |ui| {
        ui.layout(Axis::Vertical, Modifier::new(), |ui| {
            for tag in ["first", "second"] {
                let size = Size::new(40.dp(), 20.dp());
                ui.graft(namespace, size, Rc::clone(&input), Modifier::new().tag(tag));
            }
        });
    });
    let causes = failure_causes(advance(&mut scene, &mut view, WINDOW_SIZE, 0))?;
    let [ComponentError::Layout(LayoutError::DuplicateGraft { first, second })] = &causes[..]
    else {
        return Err(TestError::Absent("one duplicate graft"));
    };
    assert_eq!(
        (text_tag(first), text_tag(second)),
        (Some(tagged("first")), Some(tagged("second")))
    );
    Ok(())
}

#[test]
fn a_graft_that_only_moves_reaches_the_scene_as_a_move_of_the_same_leaf() -> TestResult {
    let mut scene = Scene::default();
    let namespace = scene.create_namespace()?;
    let input = unobserved_input();
    let lead = State::new(false);
    let leading = lead.clone();
    let mut view = View::new(crate::platform::fixture::facts(), move |ui| {
        ui.layout(Axis::Vertical, Modifier::new(), |ui| {
            if leading.get() {
                ui.canvas(Size::new(10.dp(), 10.dp()), Modifier::new(), |_| {});
            }
            let size = Size::new(40.dp(), 20.dp());
            ui.graft(namespace, size, Rc::clone(&input), Modifier::new());
        });
    });
    advance(&mut scene, &mut view, WINDOW_SIZE, 0)?;
    let before = grafted_namespaces(&scene);
    lead.set(true);
    let changes = frame(&mut scene, &mut view, WINDOW_SIZE, 16)?;
    let inserted_graft = (changes.iter()).any(|change| {
        matches!(
            change,
            Change::Insert {
                node: crate::scene::tree::Node::Leaf(crate::scene::tree::Content::Graft(_)),
                ..
            } | Change::SetContent {
                content: crate::scene::tree::Content::Graft(_),
                ..
            }
        )
    });
    assert!(!inserted_graft);
    assert_eq!(grafted_namespaces(&scene), before);
    Ok(())
}

#[test]
fn a_closed_inbox_takes_no_more_deliveries_from_its_graft() -> TestResult {
    let mut scene = Scene::default();
    let namespace = scene.create_namespace()?;
    let (inbox, input) = inbox();
    let mut view = View::new(crate::platform::fixture::facts(), move |ui| {
        let size = Size::new(64.dp(), 36.dp());
        ui.graft(namespace, size, Rc::clone(&input), Modifier::new());
    });
    advance(&mut scene, &mut view, WINDOW_SIZE, 0)?;
    assert_eq!(delivered(&inbox), [InputEvent::WindowFocus(false)]);
    inbox.close();
    view.input(InputEvent::Press(local(5.0, 5.0)));
    view.input(InputEvent::Key {
        key: Key::Enter,
        shift: false,
    });
    assert!(inbox.is_empty());
    assert_eq!(delivered(&inbox), []);
    Ok(())
}

#[test]
fn a_view_lists_the_namespaces_it_grafts_until_their_grafts_leave() -> TestResult {
    let mut scene = Scene::default();
    let (kept, dropped) = (scene.create_namespace()?, scene.create_namespace()?);
    let input = unobserved_input();
    let shows_both = State::new(true);
    let showing = shows_both.clone();
    let mut view = View::new(crate::platform::fixture::facts(), move |ui| {
        ui.layout(Axis::Vertical, Modifier::new(), |ui| {
            let size = Size::new(40.dp(), 20.dp());
            ui.graft(kept, size, Rc::clone(&input), Modifier::new());
            if showing.get() {
                ui.graft(dropped, size, Rc::clone(&input), Modifier::new());
            }
        });
    });
    assert_eq!(view.grafts().count(), 0);
    advance(&mut scene, &mut view, WINDOW_SIZE, 0)?;
    assert_eq!(view.grafts().collect::<Vec<_>>(), [kept, dropped]);
    shows_both.set(false);
    advance(&mut scene, &mut view, WINDOW_SIZE, 16)?;
    assert_eq!(view.grafts().collect::<Vec<_>>(), [kept]);
    Ok(())
}

#[test]
fn every_view_composes_its_ui_under_a_key_of_its_own() -> TestResult {
    let composed_keys = Rc::new(RefCell::new(Vec::new()));
    let mut views = [0, 1].map(|_| {
        let keys = Rc::clone(&composed_keys);
        View::new(crate::platform::fixture::facts(), move |ui| {
            keys.borrow_mut().push(ui.view_key().clone());
        })
    });
    for view in &mut views {
        advance(&mut Scene::default(), view, WINDOW_SIZE, 0)?;
    }
    let [first, second] = &views;
    assert_eq!(
        *composed_keys.borrow(),
        [first.key().clone(), second.key().clone()]
    );
    assert_ne!(first.key(), second.key());
    Ok(())
}
