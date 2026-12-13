// SPDX-License-Identifier: GPL-3.0-only
mod edges;
mod empty_compose_fastpath;
mod isolation;
mod scroll_culling;
mod slot_canvas_fallbacks;
mod slot_canvas_fastpath;

use crate::frame::FrameTime;
use crate::geometry::{Axis, Color, Point, Rect, Size, Viewport};
use crate::reactive::State;
use crate::scene::tree::{ContentGeneration, SceneNodeId};
use crate::scene::{Brush, DrawCommand, TextStyle};
use crate::scroll::ScrollState;
use crate::shape::Corners;
use crate::test_error::TestResult;
use crate::ui::{Modifier, NodeId, Ui};
use crate::units::{Density, Dp, DpExt};
use crate::view::test_scene::{Scene, advance_with};
use crate::view::test_text::repeated;
use crate::view::{InputEvent, TextMeasurer, View};
use std::cell::Cell;
use std::rc::Rc;
use std::time::Duration;

pub(super) const WINDOW: Viewport =
    Viewport::new(Size::new(Dp::new(240.0), Dp::new(160.0)), Density::ONE);

pub(super) struct Measure;

impl TextMeasurer for Measure {
    fn measure(&mut self, text: &str, _: &TextStyle<Dp>, _: Dp) -> Size {
        Size::new(repeated(8.dp(), text.len()), 16.dp())
    }
}

pub(super) fn leaf_generations(scene: &Scene) -> Vec<(SceneNodeId, ContentGeneration)> {
    scene
        .snapshot()
        .at(Duration::ZERO)
        .paint_order()
        .leaves()
        .map(|leaf| (leaf.key.node, leaf.content.generation().clone()))
        .collect()
}

pub(super) fn fill_rects(scene: &Scene) -> Vec<(Rect, Color)> {
    scene
        .commands()
        .into_iter()
        .filter_map(|command| match command {
            DrawCommand::Fill {
                shape,
                brush: Brush::Solid(color),
            } => Some((shape.bounds(), color)),
            _ => None,
        })
        .collect()
}

pub(super) fn component_id_tagged(view: &View, tag: &'static str) -> Option<NodeId> {
    view.nodes
        .iter()
        .find(|node| node.has_tag(&tag))
        .map(|node| node.id)
}

pub(super) fn at_ms(ms: u64) -> FrameTime {
    let time = Duration::from_millis(ms);
    FrameTime {
        now: time,
        presentation: time,
        ..FrameTime::default()
    }
}

pub(super) fn activate_at(view: &mut View, at: Point) {
    view.input(InputEvent::Move(at));
    view.input(InputEvent::Press(at));
    view.input(InputEvent::Release(at));
}

#[test]
fn dirty_paint_child_reuses_ancestor_subtree_metadata_and_clean_sibling() -> TestResult {
    let width = State::new(10.dp());
    let read_width = width.clone();
    let grow = State::new(false);
    let read_grow = grow.clone();
    let mut scene = Scene::default();
    let mut view = View::new(crate::platform::fixture::facts(), move |ui: &mut Ui| {
        let read_width = read_width.clone();
        let read_grow = read_grow.clone();
        ui.scoped(
            "outer",
            Modifier::new().size(200.dp(), 120.dp()),
            move |ui| {
                let read_width = read_width.clone();
                let sibling_height = if read_grow.get() { 50.dp() } else { 30.dp() };
                ui.layout(Axis::Horizontal, Modifier::new(), move |ui| {
                    ui.scoped(
                        "clean_sibling",
                        Modifier::new().size(60.dp(), sibling_height),
                        |ui| {
                            ui.spacer(
                                60.dp(),
                                20.dp(),
                                Modifier::new().background(Color::rgb(0x0011_2233)),
                            );
                        },
                    );
                    ui.scoped(
                        "animated_canvas",
                        Modifier::new().size(40.dp(), 40.dp()),
                        move |ui| {
                            let read_width = read_width.clone();
                            ui.canvas(Size::new(40.dp(), 40.dp()), Modifier::new(), move |d| {
                                d.fill(
                                    Rect::new(0.dp(), 0.dp(), read_width.get(), 40.dp()),
                                    Color::WHITE,
                                );
                            });
                        },
                    );
                });
            },
        );
    });

    advance_with(&mut scene, &mut view, WINDOW, &mut Measure)?;
    let initial_stats = view.stats();
    let initial_comp = view.composition_revision();

    width.set(25.dp());
    advance_with(&mut scene, &mut view, WINDOW, &mut Measure)?;
    let after_paint = view.stats();
    assert_eq!(after_paint.layouts, initial_stats.layouts);
    assert_eq!(view.composition_revision(), initial_comp);
    assert_eq!(
        after_paint.painted_components - initial_stats.painted_components,
        0
    );

    view.redraw = true;
    width.set(30.dp());
    advance_with(&mut scene, &mut view, WINDOW, &mut Measure)?;
    let after_redraw = view.stats();
    assert_eq!(
        after_redraw.painted_components - after_paint.painted_components,
        0
    );
    assert_eq!(
        after_redraw.reused_components - after_paint.reused_components,
        3
    );

    grow.set(true);
    advance_with(&mut scene, &mut view, WINDOW, &mut Measure)?;
    let after_relayout = view.stats();
    assert!(after_relayout.layouts > after_paint.layouts);
    assert!(view.composition_revision() > initial_comp);
    Ok(())
}

#[test]
fn retained_hits_preserve_identity_placement_and_refresh_after_composition_change() -> TestResult {
    let generation = State::new(0_u32);
    let read_generation = generation.clone();
    let first_activations = Rc::new(Cell::new(0_u32));
    let second_activations = Rc::new(Cell::new(0_u32));
    let count_first = Rc::clone(&first_activations);
    let count_second = Rc::clone(&second_activations);
    let mut scene = Scene::default();
    let mut view = View::new(crate::platform::fixture::facts(), move |ui: &mut Ui| {
        let current = read_generation.get();
        let count_first = Rc::clone(&count_first);
        let count_second = Rc::clone(&count_second);
        ui.scoped(
            "button_card",
            Modifier::new().size(80.dp(), 40.dp()),
            move |ui| {
                let count_first = Rc::clone(&count_first);
                let count_second = Rc::clone(&count_second);
                let modifier = Modifier::new().on_activate(move |_| {
                    if current == 0 {
                        count_first.set(count_first.get() + 1);
                    } else {
                        count_second.set(count_second.get() + 1);
                    }
                });
                ui.spacer(80.dp(), 40.dp(), modifier);
            },
        );
    });

    advance_with(&mut scene, &mut view, WINDOW, &mut Measure)?;
    let reused_before = view.stats().reused_components;
    view.invalidate();
    advance_with(&mut scene, &mut view, WINDOW, &mut Measure)?;
    assert_eq!(view.stats().reused_components, reused_before + 1);

    let target = Point::new(20.dp(), 20.dp());
    activate_at(&mut view, target);
    advance_with(&mut scene, &mut view, WINDOW, &mut Measure)?;
    assert_eq!(first_activations.get(), 1);
    assert_eq!(second_activations.get(), 0);

    generation.set(1);
    advance_with(&mut scene, &mut view, WINDOW, &mut Measure)?;
    view.input(InputEvent::Press(target));
    view.input(InputEvent::Release(target));
    advance_with(&mut scene, &mut view, WINDOW, &mut Measure)?;
    assert_eq!(first_activations.get(), 1);
    assert_eq!(second_activations.get(), 1);
    Ok(())
}

#[test]
fn offscreen_animated_canvas_skips_draw_until_scrolled_into_view() -> TestResult {
    let scroll = ScrollState::new(Axis::Vertical);
    let list = scroll.clone();
    let tick = State::new(0_u32);
    let read_tick = tick.clone();
    let draws = Rc::new(Cell::new(0_u32));
    let count_draws = Rc::clone(&draws);
    let ink = Color::rgb(0x0033_99cc);

    let mut scene = Scene::default();
    let mut view = View::new(crate::platform::fixture::facts(), move |ui: &mut Ui| {
        let read_tick = read_tick.clone();
        let count_draws = Rc::clone(&count_draws);
        ui.scroll(
            list.clone(),
            Modifier::new().size(100.dp(), 100.dp()),
            move |ui| {
                ui.spacer(100.dp(), 200.dp(), Modifier::new());
                ui.spacer(100.dp(), 200.dp(), Modifier::new());
                let read_tick = read_tick.clone();
                let count_draws = Rc::clone(&count_draws);
                ui.scoped(
                    "offscreen_card",
                    Modifier::new()
                        .size(100.dp(), 40.dp())
                        .clip(Corners::default()),
                    move |ui| {
                        let read_tick = read_tick.clone();
                        let count_draws = Rc::clone(&count_draws);
                        ui.canvas(Size::new(100.dp(), 40.dp()), Modifier::new(), move |d| {
                            count_draws.set(count_draws.get() + 1);
                            let width = Dp::new(f64::from(read_tick.get() + 1) * 10.0);
                            d.fill(Rect::new(0.dp(), 0.dp(), width, 40.dp()), ink);
                        });
                    },
                );
                ui.spacer(100.dp(), 400.dp(), Modifier::new());
            },
        );
    });

    advance_with(&mut scene, &mut view, WINDOW, &mut Measure)?;
    assert_eq!(draws.get(), 0);

    scroll.jump_to(400.dp());
    advance_with(&mut scene, &mut view, WINDOW, &mut Measure)?;
    assert_eq!(draws.get(), 1);

    let before_tick = view.stats();
    tick.set(1);
    assert!(view.needs_frame());
    advance_with(&mut scene, &mut view, WINDOW, &mut Measure)?;
    assert_eq!(draws.get(), 2);
    assert_eq!(view.stats().paints, before_tick.paints);
    assert_eq!(
        view.stats().painted_components,
        before_tick.painted_components
    );

    scroll.jump_to(Dp::ZERO);
    advance_with(&mut scene, &mut view, WINDOW, &mut Measure)?;
    tick.set(2);
    assert!(!view.needs_frame());
    assert_eq!(draws.get(), 2);

    scroll.jump_to(400.dp());
    advance_with(&mut scene, &mut view, WINDOW, &mut Measure)?;
    assert_eq!(draws.get(), 3);
    assert!(
        fill_rects(&scene)
            .iter()
            .any(|(rect, color)| *color == ink && rect.width == 30.dp())
    );

    tick.set(3);
    assert!(view.needs_frame());
    advance_with(&mut scene, &mut view, WINDOW, &mut Measure)?;
    assert_eq!(draws.get(), 4);
    Ok(())
}
