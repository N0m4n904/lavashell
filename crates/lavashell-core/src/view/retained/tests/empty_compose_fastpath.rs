// SPDX-License-Identifier: GPL-3.0-only
use super::scroll_culling::assert_vertical_viewport_covered;
use super::slot_canvas_fastpath::{linear, sink_fill_rects};
use super::{Measure, WINDOW, at_ms};
use crate::animation::Animation;
use crate::geometry::{Axis, Color};
use crate::keyboard::{Key, Shortcut};
use crate::reactive::State;
use crate::scene::test_sink::TestSink;
use crate::scroll::ScrollState;
use crate::test_error::{TestResult, WithoutFailures};
use crate::ui::{Modifier, Ui};
use crate::units::{Dp, DpExt};
use crate::view::{ComponentError, CompositionError, InputEvent, View, frame_into, frame_into_at};
use std::cell::Cell;
use std::rc::Rc;
use std::time::Duration;

#[test]
fn empty_unchanged_shortcut_component_refreshes_shortcuts_on_fast_path() -> TestResult {
    let enabled = State::new(true);
    let read_enabled = enabled.clone();
    let count = Rc::new(Cell::new(0_u32));
    let bump = Rc::clone(&count);
    let key = Shortcut::control(Key::Character('k'));
    let mut sink = TestSink::default();

    let mut view = View::new(crate::platform::fixture::facts(), move |ui: &mut Ui| {
        let (read_enabled, bump) = (read_enabled.clone(), Rc::clone(&bump));
        ui.scoped("shortcuts", Modifier::new(), move |ui| {
            if read_enabled.get() {
                let bump = Rc::clone(&bump);
                ui.on_shortcut(key, move || bump.set(bump.get() + 1));
            }
        });
    });

    frame_into_at(&mut view, WINDOW, &mut Measure, at_ms(0), &mut sink).without_failures()?;
    view.input(InputEvent::Shortcut(key));
    assert_eq!(count.get(), 1);
    frame_into_at(&mut view, WINDOW, &mut Measure, at_ms(8), &mut sink).without_failures()?;

    let initial_comp = view.composition_revision();
    let before = view.stats();

    enabled.set(false);
    frame_into_at(&mut view, WINDOW, &mut Measure, at_ms(16), &mut sink).without_failures()?;
    assert_eq!(view.stats().paints, before.paints);
    assert_eq!(view.composition_revision(), initial_comp);
    assert_eq!(
        view.stats().component_compositions,
        before.component_compositions + 1
    );
    view.input(InputEvent::Shortcut(key));
    assert_eq!(count.get(), 1);

    enabled.set(true);
    frame_into_at(&mut view, WINDOW, &mut Measure, at_ms(32), &mut sink).without_failures()?;
    assert_eq!(view.stats().paints, before.paints);
    assert_eq!(view.composition_revision(), initial_comp);
    assert_eq!(
        view.stats().component_compositions,
        before.component_compositions + 2
    );
    view.input(InputEvent::Shortcut(key));
    assert_eq!(count.get(), 2);
    Ok(())
}

#[test]
fn untimed_frame_into_with_empty_unchanged_component_takes_slot_fast_path() -> TestResult {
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

    frame_into(&mut view, WINDOW, &mut Measure, &mut sink).without_failures()?;
    clock.animate_to(500.0, linear(1000))?;
    frame_into(&mut view, WINDOW, &mut Measure, &mut sink).without_failures()?;

    let initial_comp = view.composition_revision();
    let before = view.stats();
    for ms in [40_u64, 80, 120] {
        view.motion().advance(Duration::from_millis(ms));
        frame_into(&mut view, WINDOW, &mut Measure, &mut sink).without_failures()?;
        assert_eq!(view.stats().paints, before.paints);
        assert_eq!(view.stats().painted_components, before.painted_components);
        assert_eq!(view.composition_revision(), initial_comp);
        assert_vertical_viewport_covered(&sink, ms, 100.dp());
    }

    view.motion().advance(Duration::from_millis(500));
    frame_into(&mut view, WINDOW, &mut Measure, &mut sink).without_failures()?;
    assert_eq!(view.stats().paints, before.paints + 1);
    assert!(view.stats().painted_components > before.painted_components);
    assert_eq!(view.composition_revision(), initial_comp);
    assert_vertical_viewport_covered(&sink, 500, 100.dp());
    Ok(())
}

#[test]
fn empty_unchanged_component_mutating_sibling_state_falls_back_to_full_paint() -> TestResult {
    let trigger = State::new(false);
    let read_trigger = trigger.clone();
    let initial_ink = Color::rgb(0x0011_4488);
    let updated_ink = Color::rgb(0x00cc_3355);
    let badge_ink = State::new(initial_ink);
    let write_ink = badge_ink.clone();
    let read_ink = badge_ink.clone();
    let mut sink = TestSink::default();

    let mut view = View::new(crate::platform::fixture::facts(), move |ui: &mut Ui| {
        let (read_trigger, write_ink, read_ink) =
            (read_trigger.clone(), write_ink.clone(), read_ink.clone());
        ui.layout(Axis::Vertical, Modifier::new(), move |ui| {
            let (read_trigger, write_ink, read_ink) =
                (read_trigger.clone(), write_ink.clone(), read_ink.clone());
            ui.scoped("badge", Modifier::new().size(80.dp(), 30.dp()), move |ui| {
                ui.spacer(80.dp(), 30.dp(), Modifier::new().background(read_ink.get()));
            });
            ui.scoped("driver", Modifier::new(), move |_| {
                if read_trigger.get() {
                    write_ink.set(updated_ink);
                }
            });
        });
    });

    frame_into_at(&mut view, WINDOW, &mut Measure, at_ms(0), &mut sink).without_failures()?;
    assert!(
        sink_fill_rects(&sink, 0)
            .iter()
            .any(|(_, color)| *color == initial_ink)
    );

    let before = view.stats();
    trigger.set(true);
    frame_into_at(&mut view, WINDOW, &mut Measure, at_ms(16), &mut sink).without_failures()?;
    assert_eq!(view.stats().paints, before.paints + 1);
    assert_eq!(
        view.stats().painted_components,
        before.painted_components + 1
    );
    assert!(
        sink_fill_rects(&sink, 16)
            .iter()
            .any(|(_, color)| *color == updated_ink)
    );
    Ok(())
}

#[test]
fn failing_component_during_early_recompose_records_once_and_builds_once() -> TestResult {
    let broken = State::new(false);
    let read_broken = broken.clone();
    let builds = Rc::new(Cell::new(0_u32));
    let count_builds = Rc::clone(&builds);
    let mut sink = TestSink::default();

    let mut view = View::new(crate::platform::fixture::facts(), move |ui: &mut Ui| {
        let (read_broken, count_builds) = (read_broken.clone(), Rc::clone(&count_builds));
        ui.scoped("panel", Modifier::new().size(80.dp(), 30.dp()), move |ui| {
            count_builds.set(count_builds.get() + 1);
            if read_broken.get() {
                ui.fail(CompositionError::DuplicateItemKey);
            } else {
                ui.spacer(80.dp(), 30.dp(), Modifier::new().background(Color::WHITE));
            }
        });
    });

    frame_into_at(&mut view, WINDOW, &mut Measure, at_ms(0), &mut sink).without_failures()?;
    assert_eq!(builds.get(), 1);

    let before = view.stats();
    broken.set(true);
    let failures: Vec<_> = frame_into_at(&mut view, WINDOW, &mut Measure, at_ms(16), &mut sink)?
        .into_iter()
        .collect();
    assert_eq!(failures.len(), 1);
    assert!(matches!(
        failures[0].cause,
        ComponentError::Composition(CompositionError::DuplicateItemKey)
    ));
    assert_eq!(builds.get(), 2);
    assert_eq!(
        view.stats().component_compositions,
        before.component_compositions + 1
    );
    assert_eq!(view.stats().paints, before.paints + 1);
    Ok(())
}
