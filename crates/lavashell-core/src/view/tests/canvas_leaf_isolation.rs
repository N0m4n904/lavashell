// SPDX-License-Identifier: GPL-3.0-only
use super::*;
use crate::animation::{Animation, Easing, Tween};
use crate::geometry::{Axis, Color};
use std::time::Duration;

#[test]
fn reactive_canvas_animation_keeps_static_sibling_packet_generations_unchanged() -> TestResult {
    let level = Animation::new(10.dp())?;
    let read = level.clone();
    let mut scene = Scene::default();
    let mut view = View::new(crate::platform::fixture::facts(), move |ui| {
        let read = read.clone();
        ui.scoped("card", Modifier::new(), move |ui| {
            let read = read.clone();
            if let Err(error) = ui.motion().bind(&read) {
                ui.fail(error);
            }
            ui.layout(
                Axis::Vertical,
                Modifier::new().background(Color::WHITE),
                move |ui| {
                    let read = read.clone();
                    ui.text("Before", Modifier::new());
                    ui.canvas(Size::new(40.dp(), 20.dp()), Modifier::new(), move |d| {
                        let width = read.get();
                        d.fill(
                            Rect::new(0.dp(), 0.dp(), width, 10.dp()),
                            Color::rgb(0x0011_1111),
                        );
                    });
                    ui.text("After", Modifier::new());
                },
            );
        });
    });
    let leaf_identities = |scene: &Scene| {
        (scene.snapshot().at(Duration::ZERO).paint_order().leaves())
            .map(|leaf| (leaf.key.node, leaf.content.generation().clone()))
            .collect::<Vec<_>>()
    };

    let size = Size::new(200.dp(), 200.dp());
    advance(&mut scene, &mut view, size, 0)?;
    let initial = leaf_identities(&scene);
    assert_eq!(initial.len(), 3);

    let linear = Tween::new(Duration::from_millis(200)).easing(Easing::Linear);
    level.animate_to(30.dp(), linear)?;
    advance(&mut scene, &mut view, size, 50)?;
    let mid = leaf_identities(&scene);
    assert_eq!(mid.len(), 3);
    assert_eq!(mid[0], initial[0]);
    assert_eq!(mid[1].0, initial[1].0);
    assert_ne!(mid[1].1, initial[1].1);
    assert_eq!(mid[2], initial[2]);

    advance(&mut scene, &mut view, size, 100)?;
    let later = leaf_identities(&scene);
    assert_eq!(later.len(), 3);
    assert_eq!(later[0], initial[0]);
    assert_eq!(later[1].0, initial[1].0);
    assert_ne!(later[1].1, mid[1].1);
    assert_eq!(later[2], initial[2]);
    Ok(())
}

#[test]
fn empty_canvas_does_not_split_static_sibling_leaves() -> TestResult {
    let mut scene = Scene::default();
    let mut view = View::new(crate::platform::fixture::facts(), |ui| {
        ui.layout(
            Axis::Vertical,
            Modifier::new().background(Color::WHITE),
            |ui| {
                ui.text("Before", Modifier::new());
                ui.canvas(Size::new(40.dp(), 20.dp()), Modifier::new(), |_| {});
                ui.text("After", Modifier::new());
            },
        );
    });
    advance(&mut scene, &mut view, Size::new(200.dp(), 200.dp()), 0)?;
    let leaf_count = scene
        .snapshot()
        .at(Duration::ZERO)
        .paint_order()
        .leaves()
        .count();
    assert_eq!(leaf_count, 1);
    Ok(())
}
