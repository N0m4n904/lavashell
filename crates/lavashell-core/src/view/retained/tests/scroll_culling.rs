// SPDX-License-Identifier: GPL-3.0-only
use super::slot_canvas_fastpath::{linear, sink_fill_rects};
use super::{Measure, WINDOW, at_ms};
use crate::animation::Animation;
use crate::geometry::{Axis, Color, Point, Rect, Size};
use crate::reactive::State;
use crate::scene::DrawCommand;
use crate::scene::test_sink::TestSink;
use crate::scroll::ScrollState;
use crate::shape::Corners;
use crate::test_error::{TestResult, WithoutFailures};
use crate::ui::{Align, Modifier, Ui};
use crate::units::{Dp, DpExt};
use crate::view::{InputEvent, SlotUpdate, View, frame_into_at, update_slots_into_at};
use std::cell::Cell;
use std::rc::Rc;
use std::time::Duration;

pub(super) fn assert_vertical_viewport_covered(sink: &TestSink, ms: u64, viewport_height: Dp) {
    let snapshot = sink.tree.snapshot();
    let mut spans: Vec<(Dp, Dp)> = snapshot
        .at(Duration::from_millis(ms))
        .paint_order()
        .leaves()
        .flat_map(|leaf| {
            let world = leaf.world;
            leaf.content
                .commands()
                .iter()
                .filter_map(move |command| match command {
                    DrawCommand::Fill { shape, .. } => {
                        let rect = world.map_rect(shape.bounds());
                        (rect.width >= 100.dp()).then_some((rect.y, rect.y + rect.height))
                    }
                    _ => None,
                })
        })
        .collect();
    spans.sort_by(|a, b| a.0.get().total_cmp(&b.0.get()));
    let mut covered = Dp::ZERO;
    for (start, end) in spans {
        if end <= covered {
            continue;
        }
        assert!(
            start <= covered + Dp::new(1e-6) || covered >= viewport_height,
            "uncovered gap from {covered:?} to {start:?} at {ms} ms"
        );
        covered = covered.max(end);
    }
    assert!(
        covered + Dp::new(1e-6) >= viewport_height,
        "viewport covered only to {covered:?} of {viewport_height:?} at {ms} ms"
    );
}

#[test]
fn offscreen_animated_canvas_card_reuses_painting_on_return_and_keeps_slots_active() -> TestResult {
    let scroll = ScrollState::new(Axis::Vertical);
    let list = scroll.clone();
    let bar = Animation::new(10.dp())?;
    let read_bar = bar.clone();
    let draws = Rc::new(Cell::new(0_u32));
    let count_draws = Rc::clone(&draws);
    let canvas_ink = Color::rgb(0x0022_77cc);
    let mut sink = TestSink::default();

    let mut view = View::new(crate::platform::fixture::facts(), move |ui: &mut Ui| {
        let (list, read_bar, count_draws) =
            (list.clone(), read_bar.clone(), Rc::clone(&count_draws));
        if let Err(error) = ui.motion().bind(&read_bar) {
            ui.fail(error);
        }
        ui.scroll(list, Modifier::new().size(120.dp(), 100.dp()), move |ui| {
            let (read_bar, count_draws) = (read_bar.clone(), Rc::clone(&count_draws));
            ui.scoped(
                "card",
                Modifier::new()
                    .size(120.dp(), 40.dp())
                    .clip(Corners::default())
                    .background(Color::WHITE),
                move |ui| {
                    let (read_bar, count_draws) = (read_bar.clone(), Rc::clone(&count_draws));
                    ui.canvas(Size::new(100.dp(), 40.dp()), Modifier::new(), move |d| {
                        count_draws.set(count_draws.get() + 1);
                        d.fill(
                            Rect::new(0.dp(), 0.dp(), read_bar.get(), 40.dp()),
                            canvas_ink,
                        );
                    });
                },
            );
            for _ in 0..10_u32 {
                ui.spacer(120.dp(), 80.dp(), Modifier::new());
            }
        });
    });

    frame_into_at(&mut view, WINDOW, &mut Measure, at_ms(0), &mut sink).without_failures()?;
    bar.animate_to(50.dp(), linear(1000))?;
    frame_into_at(&mut view, WINDOW, &mut Measure, at_ms(0), &mut sink).without_failures()?;
    assert_eq!(draws.get(), 1);

    scroll.jump_to(400.dp());
    frame_into_at(&mut view, WINDOW, &mut Measure, at_ms(100), &mut sink).without_failures()?;
    assert!(!view.needs_compose());
    assert!(!view.needs_slot_update());
    assert!(!view.needs_frame());

    let draws_while_offscreen = draws.get();
    view.input(InputEvent::Scroll {
        at: Point::new(50.dp(), 50.dp()),
        delta: Point::new(Dp::ZERO, 20.dp()),
    });
    assert!(!view.needs_compose());
    assert!(view.needs_slot_update());
    assert_eq!(
        update_slots_into_at(&mut view, WINDOW, at_ms(200), &mut sink)?,
        SlotUpdate::Updated
    );
    assert_eq!(draws.get(), draws_while_offscreen);

    let before_return = view.stats();
    scroll.jump_to(Dp::ZERO);
    frame_into_at(&mut view, WINDOW, &mut Measure, at_ms(500), &mut sink).without_failures()?;
    assert_eq!(
        view.stats().painted_components,
        before_return.painted_components
    );
    assert_eq!(
        view.stats().reused_components,
        before_return.reused_components + 1
    );
    assert_eq!(draws.get(), draws_while_offscreen + 1);
    assert!(sink_fill_rects(&sink, 500).iter().any(|(rect, color)| {
        *color == canvas_ink && (rect.width - 30.dp()).abs() <= Dp::new(1e-6)
    }));

    assert!(!view.needs_compose());
    assert!(view.needs_slot_update());
    assert_eq!(
        update_slots_into_at(&mut view, WINDOW, at_ms(750), &mut sink)?,
        SlotUpdate::Updated
    );
    assert_eq!(
        view.stats().painted_components,
        before_return.painted_components
    );
    assert!(sink_fill_rects(&sink, 750).iter().any(|(rect, color)| {
        *color == canvas_ink && (rect.width - 40.dp()).abs() <= Dp::new(1e-6)
    }));
    Ok(())
}

#[test]
fn wrapper_component_inside_scroll_reuses_painting_across_jumps_within_pinned_window() -> TestResult
{
    let scroll = ScrollState::new(Axis::Vertical);
    let list = scroll.clone();
    let badge_tint = Animation::new(Color::rgb(0x0010_1010))?;
    let read_badge = badge_tint.clone();
    let mut sink = TestSink::default();

    let mut view = View::new(crate::platform::fixture::facts(), move |ui: &mut Ui| {
        let (list, read_badge) = (list.clone(), read_badge.clone());
        ui.layout(Axis::Horizontal, Modifier::new(), move |ui| {
            ui.scroll(
                list.clone(),
                Modifier::new().size(120.dp(), 100.dp()),
                |ui| {
                    ui.scoped("rows", Modifier::new(), |ui| {
                        ui.layout(Axis::Vertical, Modifier::new(), |ui| {
                            for row in 0..30_u32 {
                                ui.spacer(
                                    120.dp(),
                                    40.dp(),
                                    Modifier::new().background(Color::rgb(row + 1)),
                                );
                            }
                        });
                    });
                },
            );
            ui.spacer(
                20.dp(),
                20.dp(),
                Modifier::new().animated_background(read_badge.clone()),
            );
        });
    });

    frame_into_at(&mut view, WINDOW, &mut Measure, at_ms(0), &mut sink).without_failures()?;
    assert_eq!(view.stats().painted_components, 1);
    assert_vertical_viewport_covered(&sink, 0, 100.dp());

    for (step, (offset, tint)) in [
        (20.dp(), Color::rgb(0x0020_2020)),
        (50.dp(), Color::rgb(0x0030_3030)),
    ]
    .into_iter()
    .enumerate()
    {
        let before = view.stats();
        scroll.jump_to(offset);
        badge_tint.snap(tint)?;
        let ms = u64::try_from(step + 1).unwrap_or(1) * 16;
        frame_into_at(&mut view, WINDOW, &mut Measure, at_ms(ms), &mut sink).without_failures()?;
        assert_eq!(view.stats().painted_components, before.painted_components);
        assert_eq!(view.stats().reused_components, before.reused_components + 1);
        assert_vertical_viewport_covered(&sink, ms, 100.dp());
    }

    let before_far = view.stats();
    scroll.jump_to(400.dp());
    frame_into_at(&mut view, WINDOW, &mut Measure, at_ms(64), &mut sink).without_failures()?;
    assert_eq!(
        view.stats().painted_components,
        before_far.painted_components + 1
    );
    assert_vertical_viewport_covered(&sink, 64, 100.dp());
    Ok(())
}

#[test]
fn culled_canvas_returning_with_changed_size_redraws_with_new_bounds() -> TestResult {
    let scroll = ScrollState::new(Axis::Vertical);
    let list = scroll.clone();
    let canvas_width = State::new(40.dp());
    let read_width = canvas_width.clone();
    let ink = Color::rgb(0x0044_aa88);
    let mut sink = TestSink::default();

    let mut view = View::new(crate::platform::fixture::facts(), move |ui: &mut Ui| {
        let (list, read_width) = (list.clone(), read_width.clone());
        ui.scroll(list, Modifier::new().size(120.dp(), 100.dp()), move |ui| {
            let read_width = read_width.clone();
            ui.scoped(
                "sized_card",
                Modifier::new()
                    .size(120.dp(), 40.dp())
                    .clip(Corners::default()),
                move |ui| {
                    let width = read_width.get();
                    ui.canvas(Size::new(width, 40.dp()), Modifier::new(), move |d| {
                        d.fill(Rect::from_size(d.size()), ink);
                    });
                },
            );
            for _ in 0..10_u32 {
                ui.spacer(120.dp(), 80.dp(), Modifier::new());
            }
        });
    });

    frame_into_at(&mut view, WINDOW, &mut Measure, at_ms(0), &mut sink).without_failures()?;
    assert!(
        sink_fill_rects(&sink, 0)
            .iter()
            .any(|(rect, color)| *color == ink && rect.width == 40.dp())
    );

    scroll.jump_to(400.dp());
    frame_into_at(&mut view, WINDOW, &mut Measure, at_ms(16), &mut sink).without_failures()?;
    canvas_width.set(70.dp());
    frame_into_at(&mut view, WINDOW, &mut Measure, at_ms(32), &mut sink).without_failures()?;

    scroll.jump_to(Dp::ZERO);
    frame_into_at(&mut view, WINDOW, &mut Measure, at_ms(48), &mut sink).without_failures()?;
    assert!(
        sink_fill_rects(&sink, 48)
            .iter()
            .any(|(rect, color)| *color == ink && rect.width == 70.dp())
    );
    Ok(())
}

#[test]
fn culled_dirty_component_repaints_on_return_while_clean_component_with_dirty_canvas_reuses()
-> TestResult {
    let scroll = ScrollState::new(Axis::Vertical);
    let list = scroll.clone();
    let component_tint = Animation::new(Color::rgb(0x0011_2233))?;
    let read_tint = component_tint.clone();
    let canvas_width = State::new(20.dp());
    let read_width = canvas_width.clone();
    let canvas_ink = Color::rgb(0x00cc_6622);
    let updated_tint = Color::rgb(0x00aa_1155);
    let mut sink = TestSink::default();

    let mut view = View::new(crate::platform::fixture::facts(), move |ui: &mut Ui| {
        let (list, read_tint, read_width) = (list.clone(), read_tint.clone(), read_width.clone());
        ui.scroll(list, Modifier::new().size(120.dp(), 100.dp()), move |ui| {
            let (read_tint, read_width) = (read_tint.clone(), read_width.clone());
            ui.scoped(
                "dirty_card",
                Modifier::new()
                    .size(120.dp(), 40.dp())
                    .clip(Corners::default()),
                move |ui| {
                    ui.spacer(
                        120.dp(),
                        40.dp(),
                        Modifier::new().animated_background(read_tint.clone()),
                    );
                },
            );
            ui.scoped(
                "canvas_card",
                Modifier::new()
                    .size(120.dp(), 40.dp())
                    .clip(Corners::default())
                    .background(Color::WHITE),
                move |ui| {
                    let read_width = read_width.clone();
                    ui.canvas(Size::new(100.dp(), 40.dp()), Modifier::new(), move |d| {
                        d.fill(
                            Rect::new(0.dp(), 0.dp(), read_width.get(), 40.dp()),
                            canvas_ink,
                        );
                    });
                },
            );
            for _ in 0..10_u32 {
                ui.spacer(120.dp(), 80.dp(), Modifier::new());
            }
        });
    });

    frame_into_at(&mut view, WINDOW, &mut Measure, at_ms(0), &mut sink).without_failures()?;
    scroll.jump_to(400.dp());
    frame_into_at(&mut view, WINDOW, &mut Measure, at_ms(16), &mut sink).without_failures()?;

    component_tint.snap(updated_tint)?;
    canvas_width.set(60.dp());
    frame_into_at(&mut view, WINDOW, &mut Measure, at_ms(32), &mut sink).without_failures()?;
    assert!(!view.needs_frame());

    let before_return = view.stats();
    scroll.jump_to(Dp::ZERO);
    frame_into_at(&mut view, WINDOW, &mut Measure, at_ms(48), &mut sink).without_failures()?;
    assert_eq!(
        view.stats().painted_components,
        before_return.painted_components + 1
    );
    assert_eq!(
        view.stats().reused_components,
        before_return.reused_components + 1
    );
    let fills = sink_fill_rects(&sink, 48);
    assert!(fills.iter().any(|(_, color)| *color == updated_tint));
    assert!(
        fills
            .iter()
            .any(|(rect, color)| *color == canvas_ink && rect.width == 60.dp())
    );
    Ok(())
}

#[test]
fn scoped_cards_with_zero_width_spacers_reuse_paintings_across_scroll_window_crossings()
-> TestResult {
    let scroll = ScrollState::new(Axis::Vertical);
    let list = scroll.clone();
    let mut sink = TestSink::default();

    let mut view = View::new(crate::platform::fixture::facts(), move |ui: &mut Ui| {
        let viewport = Modifier::new().size(120.dp(), 100.dp());
        ui.scroll(list.clone(), viewport, |ui| {
            for card in 0..20_u32 {
                let card_box = Modifier::new()
                    .size(120.dp(), 40.dp())
                    .background(Color::rgb(card + 1));
                ui.scoped(("card", card), card_box, |ui| {
                    let centered = Modifier::new()
                        .size(120.dp(), 40.dp())
                        .align_items(Align::Center);
                    ui.layout(Axis::Vertical, centered, |ui| {
                        let light = Modifier::new().background(Color::WHITE);
                        let dark = Modifier::new().background(Color::rgb(0x0011_1111));
                        ui.spacer(60.dp(), 12.dp(), light);
                        ui.spacer(Dp::ZERO, Dp::ZERO, Modifier::new().weight(1.0));
                        ui.spacer(60.dp(), 12.dp(), dark);
                    });
                });
            }
        });
    });

    frame_into_at(&mut view, WINDOW, &mut Measure, at_ms(0), &mut sink).without_failures()?;
    assert_eq!(view.stats().painted_components, 5);
    assert_vertical_viewport_covered(&sink, 0, 100.dp());

    let before_forward = view.stats();
    scroll.jump_to(120.dp());
    frame_into_at(&mut view, WINDOW, &mut Measure, at_ms(16), &mut sink).without_failures()?;
    assert_eq!(
        view.stats().painted_components,
        before_forward.painted_components + 3
    );
    assert_eq!(
        view.stats().reused_components,
        before_forward.reused_components + 5
    );
    assert_vertical_viewport_covered(&sink, 16, 100.dp());

    let before_return = view.stats();
    scroll.jump_to(Dp::ZERO);
    frame_into_at(&mut view, WINDOW, &mut Measure, at_ms(32), &mut sink).without_failures()?;
    assert_eq!(
        view.stats().painted_components,
        before_return.painted_components
    );
    assert_eq!(
        view.stats().reused_components,
        before_return.reused_components + 5
    );
    assert_vertical_viewport_covered(&sink, 32, 100.dp());
    Ok(())
}

#[test]
fn empty_unchanged_scroll_driver_uses_slot_fast_path_within_window_and_repaints_past_it()
-> TestResult {
    let scroll = ScrollState::new(Axis::Vertical);
    let (drive_scroll, list_scroll) = (scroll.clone(), scroll.clone());
    let clock = Animation::new(0.0_f64)?;
    let read_clock = clock.clone();
    let mut sink = TestSink::default();

    let mut view = View::new(crate::platform::fixture::facts(), move |ui: &mut Ui| {
        let (drive_scroll, list_scroll, read_clock) = (
            drive_scroll.clone(),
            list_scroll.clone(),
            read_clock.clone(),
        );
        ui.layout(Axis::Vertical, Modifier::new(), move |ui| {
            let (drive_scroll, read_clock) = (drive_scroll.clone(), read_clock.clone());
            ui.scoped("scroll_driver", Modifier::new(), move |ui| {
                if let Err(error) = ui.motion().bind(&read_clock) {
                    ui.fail(error);
                }
                let target = Dp::new(read_clock.get());
                if target > Dp::ZERO {
                    drive_scroll.jump_to(target);
                }
            });
            let viewport = Modifier::new().size(120.dp(), 100.dp());
            ui.scroll(list_scroll.clone(), viewport, |ui| {
                for card in 0..20_u32 {
                    let style = Modifier::new()
                        .size(120.dp(), 40.dp())
                        .background(Color::rgb(card + 1));
                    ui.scoped(("card", card), style, |ui| {
                        ui.spacer(120.dp(), 40.dp(), Modifier::new());
                    });
                }
            });
        });
    });

    frame_into_at(&mut view, WINDOW, &mut Measure, at_ms(0), &mut sink).without_failures()?;
    clock.animate_to(500.0, linear(1000))?;
    frame_into_at(&mut view, WINDOW, &mut Measure, at_ms(0), &mut sink).without_failures()?;

    let initial_comp = view.composition_revision();
    let before_fast = view.stats();
    for ms in [40_u64, 80, 120, 160] {
        frame_into_at(&mut view, WINDOW, &mut Measure, at_ms(ms), &mut sink).without_failures()?;
        assert_eq!(view.stats().paints, before_fast.paints);
        assert_eq!(
            view.stats().painted_components,
            before_fast.painted_components
        );
        assert_eq!(view.composition_revision(), initial_comp);
        assert_vertical_viewport_covered(&sink, ms, 100.dp());
    }
    assert_eq!(
        view.stats().component_compositions,
        before_fast.component_compositions + 4
    );

    frame_into_at(&mut view, WINDOW, &mut Measure, at_ms(500), &mut sink).without_failures()?;
    assert_eq!(view.stats().paints, before_fast.paints + 1);
    assert!(view.stats().painted_components > before_fast.painted_components);
    assert_eq!(view.composition_revision(), initial_comp);
    assert_vertical_viewport_covered(&sink, 500, 100.dp());
    Ok(())
}
