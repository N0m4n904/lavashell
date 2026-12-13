// SPDX-License-Identifier: GPL-3.0-only
use super::*;
use crate::geometry::Axis;
use crate::scroll::ScrollState;
use crate::ui::InputPropagation;
use std::rc::Rc;
use std::time::Duration;

fn point(x: f64, y: f64) -> Point {
    Point::new(Dp::new(x), Dp::new(y))
}

fn key_down(key: Key) -> InputEvent {
    InputEvent::Key { key, shift: false }
}

fn scroll_slots(
    scene: &mut Scene,
    view: &mut View,
    at: Point,
    dy: Dp,
    time_ms: u64,
) -> Result<(), TestError> {
    view.input(InputEvent::Scroll {
        at,
        delta: Point::new(Dp::ZERO, dy),
    });
    let time = Duration::from_millis(time_ms);
    let timing = FrameTime {
        now: time,
        presentation: time,
        ..FrameTime::default()
    };
    let viewport = Viewport::new(WINDOW_SIZE, Density::ONE);
    assert_eq!(
        update_slots_into_at(view, viewport, timing, scene)?,
        SlotUpdate::Updated
    );
    Ok(())
}

fn delivered(inbox: &GraftInbox) -> Vec<InputEvent> {
    (inbox.take().into_iter())
        .map(|delivery| match delivery {
            GraftDelivery::Forwarded(event) | GraftDelivery::Offered(event, _) => event,
        })
        .collect()
}

fn press_tagged(view: &mut View, tag: &'static str) -> Result<(), TestError> {
    let center = view.tagged_center(&tag)?;
    press_and_release_at(view, center);
    Ok(())
}

#[test]
fn slot_only_scroll_frame_reuses_input_filter_masks_and_updates_scrolled_hits() -> TestResult {
    let scroll = ScrollState::new(Axis::Vertical);
    let list = scroll.clone();
    let presses = State::new(Vec::<&'static str>::new());
    let first_presses = presses.clone();
    let disabled_presses = presses.clone();
    let lower_presses = presses.clone();
    let mut scene = Scene::default();
    let mut view = View::new(crate::platform::fixture::facts(), move |ui| {
        let first_presses = first_presses.clone();
        let disabled_presses = disabled_presses.clone();
        let lower_presses = lower_presses.clone();
        ui.scroll(
            list.clone(),
            Modifier::new().size(200.dp(), 100.dp()),
            |ui| {
                ui.spacer(
                    200.dp(),
                    50.dp(),
                    Modifier::new()
                        .tag("first")
                        .on_activate(move |_| first_presses.update(|log| log.push("first"))),
                );
                ui.spacer(
                    200.dp(),
                    50.dp(),
                    Modifier::new()
                        .tag("disabled")
                        .enabled(false)
                        .on_activate(move |_| disabled_presses.update(|log| log.push("disabled"))),
                );
                ui.spacer(
                    200.dp(),
                    50.dp(),
                    Modifier::new()
                        .tag("lower")
                        .on_activate(move |_| lower_presses.update(|log| log.push("lower"))),
                );
                ui.spacer(200.dp(), 150.dp(), Modifier::new());
            },
        );
    });
    show_frame(&mut scene, &mut view, WINDOW_SIZE, 0)?;
    assert!(view.routing.input_filter_masks.is_some());
    press_tagged(&mut view, "first")?;
    press_and_release_at(&mut view, Point::new(50.dp(), 75.dp()));
    assert_eq!(presses.get(), ["first"]);
    show_frame(&mut scene, &mut view, WINDOW_SIZE, 10)?;

    let before = view.stats();
    let lower = view
        .index_tagged(&"lower")
        .required("a node tagged lower")?;
    let lower_id = view.nodes[lower].id;
    view.nodes[lower].enabled = false;
    scroll_slots(&mut scene, &mut view, point(50.0, 50.0), 100.dp(), 16)?;
    assert_eq!(view.stats().paints, before.paints);
    assert_eq!(view.stats().layouts, before.layouts);
    assert!(view.routing.input_filter_masks.is_some());
    assert!(view.routing.hits.iter().any(|hit| hit.id == lower_id));

    view.nodes[lower].enabled = true;
    press_and_release_at(&mut view, Point::new(50.dp(), 25.dp()));
    assert_eq!(presses.get(), ["first", "lower"]);

    view.nodes[lower].enabled = false;
    view.routing.invalidate_input_filter_masks();
    view.filter_input_hits();
    assert!(!view.routing.hits.iter().any(|hit| hit.id == lower_id));
    Ok(())
}

#[test]
fn enabled_change_invalidates_cached_input_filter_masks() -> TestResult {
    let enabled = State::new(true);
    let read = enabled.clone();
    let presses = State::new(0_u32);
    let count = presses.clone();
    let mut scene = Scene::default();
    let mut view = View::new(crate::platform::fixture::facts(), move |ui| {
        let read = read.clone();
        let count = count.clone();
        ui.scoped("button_scope", Modifier::new(), move |ui| {
            let count = count.clone();
            ui.spacer(
                100.dp(),
                40.dp(),
                Modifier::new()
                    .tag("button")
                    .enabled(read.get())
                    .on_activate(move |_| count.update(|n| *n += 1)),
            );
        });
    });
    show_frame(&mut scene, &mut view, WINDOW_SIZE, 0)?;
    press_tagged(&mut view, "button")?;
    assert_eq!(presses.get(), 1);

    enabled.set(false);
    show_frame(&mut scene, &mut view, WINDOW_SIZE, 16)?;
    press_tagged(&mut view, "button")?;
    assert_eq!(presses.get(), 1);

    enabled.set(true);
    show_frame(&mut scene, &mut view, WINDOW_SIZE, 32)?;
    press_tagged(&mut view, "button")?;
    assert_eq!(presses.get(), 2);
    Ok(())
}

#[test]
fn in_place_static_semantics_disabled_change_invalidates_cached_input_filter_masks() -> TestResult {
    let disabled = State::new(false);
    let read = disabled.clone();
    let presses = State::new(0_u32);
    let count = presses.clone();
    let mut scene = Scene::default();
    let mut view = View::new(crate::platform::fixture::facts(), move |ui| {
        let read = read.clone();
        let count = count.clone();
        ui.scoped("button_scope", Modifier::new(), move |ui| {
            let count = count.clone();
            let mut semantics = crate::accessibility::Semantics::default();
            semantics.state.disabled = read.get();
            ui.spacer(
                100.dp(),
                40.dp(),
                Modifier::new()
                    .tag("button")
                    .semantics(semantics)
                    .on_activate(move |_| count.update(|n| *n += 1)),
            );
        });
    });
    show_frame(&mut scene, &mut view, WINDOW_SIZE, 0)?;
    press_tagged(&mut view, "button")?;
    assert_eq!(presses.get(), 1);

    let layouts_before = view.stats().layouts;
    disabled.set(true);
    show_frame(&mut scene, &mut view, WINDOW_SIZE, 16)?;
    assert_eq!(view.stats().layouts, layouts_before);
    press_tagged(&mut view, "button")?;
    assert_eq!(presses.get(), 1);

    disabled.set(false);
    show_frame(&mut scene, &mut view, WINDOW_SIZE, 32)?;
    assert_eq!(view.stats().layouts, layouts_before);
    press_tagged(&mut view, "button")?;
    assert_eq!(presses.get(), 2);
    Ok(())
}

#[test]
fn visibility_change_invalidates_cached_input_filter_masks() -> TestResult {
    let visible = State::new(true);
    let read = visible.clone();
    let presses = State::new(0_u32);
    let count = presses.clone();
    let mut scene = Scene::default();
    let mut view = View::new(crate::platform::fixture::facts(), move |ui| {
        let count = count.clone();
        ui.spacer(
            100.dp(),
            40.dp(),
            Modifier::new()
                .tag("button")
                .shown_when(read.get())
                .on_activate(move |_| count.update(|n| *n += 1)),
        );
    });
    show_frame(&mut scene, &mut view, WINDOW_SIZE, 0)?;
    press_tagged(&mut view, "button")?;
    assert_eq!(presses.get(), 1);

    visible.set(false);
    show_frame(&mut scene, &mut view, WINDOW_SIZE, 16)?;
    press_and_release_at(&mut view, Point::new(50.dp(), 20.dp()));
    assert_eq!(presses.get(), 1);

    visible.set(true);
    show_frame(&mut scene, &mut view, WINDOW_SIZE, 32)?;
    press_tagged(&mut view, "button")?;
    assert_eq!(presses.get(), 2);
    Ok(())
}

#[test]
fn modal_change_invalidates_cached_input_filter_masks() -> TestResult {
    let modal_open = State::new(false);
    let read = modal_open.clone();
    let presses = State::new(Vec::<&'static str>::new());
    let bg_presses = presses.clone();
    let modal_presses = presses.clone();
    let mut scene = Scene::default();
    let mut view = View::new(crate::platform::fixture::facts(), move |ui| {
        let bg_presses = bg_presses.clone();
        let modal_presses = modal_presses.clone();
        ui.layout(Arrangement::Overlay, Modifier::new(), |ui| {
            ui.spacer(
                100.dp(),
                40.dp(),
                Modifier::new()
                    .tag("bg")
                    .on_activate(move |_| bg_presses.update(|log| log.push("bg"))),
            );
            ui.layout(
                Axis::Vertical,
                Modifier::new().modal().shown_when(read.get()),
                |ui| {
                    ui.spacer(
                        40.dp(),
                        40.dp(),
                        Modifier::new()
                            .tag("modal")
                            .on_activate(move |_| modal_presses.update(|log| log.push("modal"))),
                    );
                },
            );
        });
    });
    show_frame(&mut scene, &mut view, WINDOW_SIZE, 0)?;
    press_and_release_at(&mut view, Point::new(80.dp(), 20.dp()));
    assert_eq!(presses.get(), ["bg"]);

    modal_open.set(true);
    show_frame(&mut scene, &mut view, WINDOW_SIZE, 16)?;
    press_and_release_at(&mut view, Point::new(80.dp(), 20.dp()));
    press_and_release_at(&mut view, Point::new(20.dp(), 20.dp()));
    assert_eq!(presses.get(), ["bg", "modal"]);

    modal_open.set(false);
    show_frame(&mut scene, &mut view, WINDOW_SIZE, 32)?;
    press_and_release_at(&mut view, Point::new(80.dp(), 20.dp()));
    assert_eq!(presses.get(), ["bg", "modal", "bg"]);
    Ok(())
}

#[test]
fn pointer_stop_change_invalidates_cached_input_filter_masks() -> TestResult {
    let stopped = State::new(false);
    let read = stopped.clone();
    let mut scene = Scene::default();
    let mut view = View::new(crate::platform::fixture::facts(), move |ui| {
        let read = read.clone();
        ui.scoped("stop_scope", Modifier::new(), move |ui| {
            let propagation = if read.get() {
                InputPropagation::Stop
            } else {
                InputPropagation::default()
            };
            ui.layout(
                Axis::Vertical,
                Modifier::new().input_propagation(propagation),
                |ui| {
                    ui.spacer(
                        100.dp(),
                        40.dp(),
                        Modifier::new().tag("target").cursor(Cursor::Pointer),
                    );
                },
            );
        });
    });
    show_frame(&mut scene, &mut view, WINDOW_SIZE, 0)?;
    let center = view.tagged_center(&"target")?;
    view.input(InputEvent::Move(center));
    assert_eq!(view.cursor(), ShownCursor::Own(Cursor::Pointer));

    let layouts_before = view.stats().layouts;
    stopped.set(true);
    show_frame(&mut scene, &mut view, WINDOW_SIZE, 16)?;
    assert_eq!(view.stats().layouts, layouts_before);
    view.input(InputEvent::Move(center));
    assert_eq!(view.cursor(), ShownCursor::Own(Cursor::Default));

    stopped.set(false);
    show_frame(&mut scene, &mut view, WINDOW_SIZE, 32)?;
    assert_eq!(view.stats().layouts, layouts_before);
    view.input(InputEvent::Move(center));
    assert_eq!(view.cursor(), ShownCursor::Own(Cursor::Pointer));
    Ok(())
}

#[test]
fn accessibility_disabled_change_invalidates_cached_input_filter_masks() -> TestResult {
    let disabled = State::new(false);
    let read = disabled.clone();
    let presses = State::new(0_u32);
    let count = presses.clone();
    let mut scene = Scene::default();
    let mut view = View::new(crate::platform::fixture::facts(), move |ui| {
        let read = read.clone();
        let count = count.clone();
        ui.spacer(
            100.dp(),
            40.dp(),
            Modifier::new()
                .tag("button")
                .semantics_dynamic(move |semantics| {
                    semantics.state.disabled = read.get();
                })
                .on_activate(move |_| count.update(|n| *n += 1)),
        );
    });
    show_frame(&mut scene, &mut view, WINDOW_SIZE, 0)?;
    press_tagged(&mut view, "button")?;
    assert_eq!(presses.get(), 1);

    let before = view.stats();
    disabled.set(true);
    view.update_accessibility();
    assert_eq!(view.stats().paints, before.paints);
    assert_eq!(view.stats().layouts, before.layouts);
    press_tagged(&mut view, "button")?;
    assert_eq!(presses.get(), 1);

    disabled.set(false);
    press_tagged(&mut view, "button")?;
    assert_eq!(presses.get(), 2);
    Ok(())
}

#[test]
fn graft_followers_and_boxes_handle_zero_added_focused_and_removed_grafts() -> TestResult {
    const NO_EVENTS: [InputEvent; 0] = [];
    let mut scene = Scene::default();
    let namespace = scene.create_namespace()?;
    let inbox = Rc::new(GraftInbox::default());
    let input: Rc<dyn GraftInput> = inbox.clone();
    let show_graft = State::new(false);
    let read_show = show_graft.clone();
    let scroll = ScrollState::new(Axis::Vertical);
    let list = scroll.clone();
    let mut view = View::new(crate::platform::fixture::facts(), move |ui| {
        let input = Rc::clone(&input);
        ui.scroll(
            list.clone(),
            Modifier::new().size(200.dp(), 100.dp()),
            |ui| {
                if read_show.get() {
                    ui.graft(
                        namespace,
                        Size::new(200.dp(), 60.dp()),
                        input,
                        Modifier::new().tag("graft"),
                    );
                } else {
                    ui.spacer(200.dp(), 60.dp(), Modifier::new());
                }
                ui.spacer(200.dp(), 200.dp(), Modifier::new());
            },
        );
    });

    show_frame(&mut scene, &mut view, WINDOW_SIZE, 0)?;
    assert_eq!(view.tree_index.grafts(), []);
    assert!(view.routing.graft_boxes.is_empty());
    assert_eq!(delivered(&inbox), NO_EVENTS);

    scroll_slots(&mut scene, &mut view, point(50.0, 50.0), 10.dp(), 16)?;
    assert!(view.routing.graft_boxes.is_empty());
    assert_eq!(delivered(&inbox), NO_EVENTS);

    scroll.jump_to(Dp::ZERO);
    show_graft.set(true);
    show_frame(&mut scene, &mut view, WINDOW_SIZE, 32)?;
    assert_eq!(view.tree_index.grafts().len(), 1);
    assert_eq!(view.routing.graft_boxes.len(), 1);
    assert_eq!(delivered(&inbox), [InputEvent::WindowFocus(false)]);

    let center = view.tagged_center(&"graft")?;
    view.input(InputEvent::Press(center));
    view.input(InputEvent::Release(center));
    show_frame(&mut scene, &mut view, WINDOW_SIZE, 48)?;
    assert_eq!(
        delivered(&inbox),
        [
            InputEvent::Press(center),
            InputEvent::WindowFocus(true),
            InputEvent::Release(center),
        ]
    );

    view.input(InputEvent::Modifiers(SHIFT_HELD));
    show_frame(&mut scene, &mut view, WINDOW_SIZE, 64)?;
    assert_eq!(delivered(&inbox), [InputEvent::Modifiers(SHIFT_HELD)]);

    let before_slot = view.stats();
    scroll_slots(&mut scene, &mut view, point(50.0, 80.0), 20.dp(), 80)?;
    assert_eq!(view.stats().paints, before_slot.paints);
    assert_eq!(view.routing.graft_boxes.len(), 1);
    assert_eq!(delivered(&inbox), [InputEvent::Move(point(100.0, 50.0))]);

    view.input(InputEvent::Press(point(50.0, 20.0)));
    view.input(key_down(Key::Space));
    view.input(key_down(Key::Enter));
    assert_eq!(
        delivered(&inbox),
        [
            InputEvent::Press(point(50.0, 40.0)),
            key_down(Key::Space),
            key_down(Key::Enter),
        ]
    );
    show_graft.set(false);
    show_frame(&mut scene, &mut view, WINDOW_SIZE, 96)?;
    assert_eq!(view.tree_index.grafts(), []);
    assert!(view.routing.graft_boxes.is_empty());
    assert_eq!(
        delivered(&inbox),
        [InputEvent::Leave, InputEvent::WindowFocus(false)]
    );
    view.input(InputEvent::KeyRelease(Key::Space));
    assert_eq!(delivered(&inbox), NO_EVENTS);
    show_frame(&mut scene, &mut view, WINDOW_SIZE, 100)?;

    scroll_slots(&mut scene, &mut view, point(50.0, 50.0), 10.dp(), 112)?;
    assert!(view.routing.graft_boxes.is_empty());
    assert_eq!(delivered(&inbox), NO_EVENTS);

    scroll.jump_to(Dp::ZERO);
    show_graft.set(true);
    show_frame(&mut scene, &mut view, WINDOW_SIZE, 128)?;
    assert_eq!(
        delivered(&inbox),
        [
            InputEvent::WindowFocus(false),
            InputEvent::Modifiers(SHIFT_HELD),
        ]
    );
    view.input(InputEvent::KeyRelease(Key::Enter));
    assert_eq!(delivered(&inbox), NO_EVENTS);
    Ok(())
}
