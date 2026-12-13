// SPDX-License-Identifier: GPL-3.0-only
use super::{Measure, WINDOW, at_ms};
use crate::animation::{Animation, Easing, Keyframe, Keyframes, Playback, Repeat, Tween};
use crate::geometry::{Axis, Color, Rect, Size};
use crate::reactive::State;
use crate::scene::test_sink::{Received, TestSink};
use crate::scene::tree::{
    ContentGeneration, NamespaceId, NodeKey, PaintVisitor, PlacedGroup, PlacedLeaf, SceneNodeId,
};
use crate::scene::{Affine, Brush, DrawCommand};
use crate::test_error::{Required, TestError, TestResult, WithoutFailures};
use crate::ui::{Modifier, Ui};
use crate::units::{Dp, DpExt, Radians};
use crate::view::tests::rotation::assert_rect_near;
use crate::view::{SlotUpdate, View, frame_into_at, update_slots_into_at};
use std::time::Duration;

pub(super) fn spinning_frames() -> Result<Keyframes<Radians>, TestError> {
    Ok(Keyframes::new([
        Keyframe::new(Duration::ZERO, Radians::ZERO).easing(Easing::Linear),
        Keyframe::new(Duration::from_millis(1000), Radians::TAU),
    ])?)
}

pub(super) fn forever_playback() -> Playback {
    Playback {
        repeat: Repeat::Forever,
        ..Playback::default()
    }
}

pub(super) fn linear(ms: u64) -> Tween {
    Tween::new(Duration::from_millis(ms))
        .easing(Easing::Linear)
        .preserve_velocity(false)
}

pub(super) fn sink_fill_rects(sink: &TestSink, ms: u64) -> Vec<(Rect, Color)> {
    sink.tree
        .snapshot()
        .at(Duration::from_millis(ms))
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

fn sink_leaf_generations(sink: &TestSink) -> Vec<(SceneNodeId, ContentGeneration)> {
    sink.tree
        .snapshot()
        .at(Duration::ZERO)
        .paint_order()
        .leaves()
        .map(|leaf| (leaf.key.node, leaf.content.generation().clone()))
        .collect()
}

fn rotated_group_transform(sink: &TestSink, ms: u64) -> Option<Affine> {
    let mut transforms = Vec::new();
    let snapshot = sink.tree.snapshot();
    snapshot
        .at(Duration::from_millis(ms))
        .paint_order()
        .walk(&mut GroupTransforms(&mut transforms));
    transforms
        .into_iter()
        .find(|transform| *transform != Affine::IDENTITY)
}

struct GroupTransforms<'a>(&'a mut Vec<Affine>);

impl PaintVisitor<'_> for GroupTransforms<'_> {
    type Saved = ();

    fn group(&mut self, group: PlacedGroup) {
        self.0.push(group.values.transform);
    }

    fn graft(&mut self, _: NodeKey, _: NamespaceId) {}

    fn leaf(&mut self, _: PlacedLeaf<'_>) {}

    fn exit(&mut self, (): ()) {}
}

pub(super) fn rotating_canvas_view(
    spin: Animation<Radians>,
    width: State<Dp>,
    canvas_ink: Color,
) -> View {
    View::new(crate::platform::fixture::facts(), move |ui: &mut Ui| {
        let (spin, width) = (spin.clone(), width.clone());
        ui.scoped(
            "card",
            Modifier::new().size(200.dp(), 120.dp()),
            move |ui| {
                let (spin, width) = (spin.clone(), width.clone());
                ui.layout(Axis::Vertical, Modifier::new(), move |ui| {
                    ui.text("Static label", Modifier::new());
                    ui.spacer(
                        40.dp(),
                        20.dp(),
                        Modifier::new()
                            .tag("spinner")
                            .animated_rotation(spin.clone())
                            .background(Color::WHITE),
                    );
                    let width = width.clone();
                    ui.canvas(Size::new(80.dp(), 20.dp()), Modifier::new(), move |d| {
                        let current = width.get();
                        if current > Dp::ZERO {
                            d.fill(Rect::new(0.dp(), 0.dp(), current, 20.dp()), canvas_ink);
                        }
                    });
                });
            },
        );
    })
}

pub(super) fn start_rotation(
    view: &mut View,
    spin: &Animation<Radians>,
    sink: &mut TestSink,
) -> TestResult {
    frame_into_at(view, WINDOW, &mut Measure, at_ms(0), sink).without_failures()?;
    spin.play(spinning_frames()?, forever_playback());
    frame_into_at(view, WINDOW, &mut Measure, at_ms(0), sink).without_failures()?;
    Ok(())
}

#[test]
fn rotating_in_slot_and_dirty_canvas_update_atomically_in_update_slots() -> TestResult {
    let spin = Animation::new(Radians::ZERO)?;
    let width = State::new(12.dp());
    let canvas_ink = Color::rgb(0x0011_88cc);
    let mut view = rotating_canvas_view(spin.clone(), width.clone(), canvas_ink);
    let mut sink = TestSink::default();

    start_rotation(&mut view, &spin, &mut sink)?;
    let spinner_initial = view.bounds_of(&"spinner").required("spinner bounds")?;
    let pivot = spinner_initial.center();
    let leaves_before = sink_leaf_generations(&sink);
    let stats_before = view.stats();
    sink.received.clear();

    width.set(36.dp());
    assert!(!view.needs_compose());
    assert!(view.needs_slot_update());

    assert_eq!(
        update_slots_into_at(&mut view, WINDOW, at_ms(250), &mut sink)?,
        SlotUpdate::Updated
    );
    assert_eq!(sink.received, [Received::SetContent, Received::End]);
    assert_eq!(view.stats().paints, stats_before.paints);
    assert_eq!(
        view.stats().painted_components,
        stats_before.painted_components
    );
    assert_eq!(view.stats().layouts, stats_before.layouts);

    let quarter = rotated_group_transform(&sink, 250).required("quarter rotation")?;
    assert_eq!(quarter, Affine::rotate_about(pivot, Radians::FRAC_PI_2));
    assert_rect_near(
        view.bounds_of(&"spinner").required("rotated spinner")?,
        quarter.map_rect(spinner_initial),
    );
    assert!(
        sink_fill_rects(&sink, 250)
            .iter()
            .any(|(rect, color)| *color == canvas_ink && rect.width == 36.dp())
    );
    assert_eq!(sink_leaf_generations(&sink)[0], leaves_before[0]);
    assert!(!view.needs_frame());
    Ok(())
}

#[test]
fn rotating_in_slot_and_animated_canvas_take_slot_fast_path() -> TestResult {
    let spin = Animation::new(Radians::ZERO)?;
    let read_spin = spin.clone();
    let bar = Animation::new(10.dp())?;
    let read_bar = bar.clone();
    let canvas_ink = Color::rgb(0x00cc_5511);
    let mut sink = TestSink::default();
    let mut view = View::new(crate::platform::fixture::facts(), move |ui: &mut Ui| {
        let (spin, read_bar) = (read_spin.clone(), read_bar.clone());
        if let Err(error) = ui.motion().bind(&read_bar) {
            ui.fail(error);
        }
        ui.scoped(
            "card",
            Modifier::new().size(200.dp(), 120.dp()),
            move |ui| {
                let (spin, read_bar) = (spin.clone(), read_bar.clone());
                ui.layout(Axis::Vertical, Modifier::new(), move |ui| {
                    ui.text("Static label", Modifier::new());
                    ui.spacer(
                        40.dp(),
                        20.dp(),
                        Modifier::new()
                            .tag("spinner")
                            .animated_rotation(spin.clone())
                            .background(Color::WHITE),
                    );
                    let read_bar = read_bar.clone();
                    ui.canvas(Size::new(80.dp(), 20.dp()), Modifier::new(), move |d| {
                        d.fill(
                            Rect::new(0.dp(), 0.dp(), read_bar.get(), 20.dp()),
                            canvas_ink,
                        );
                    });
                });
            },
        );
    });

    frame_into_at(&mut view, WINDOW, &mut Measure, at_ms(0), &mut sink).without_failures()?;
    spin.play(spinning_frames()?, forever_playback());
    bar.animate_to(50.dp(), linear(1000))?;
    frame_into_at(&mut view, WINDOW, &mut Measure, at_ms(0), &mut sink).without_failures()?;

    let spinner_initial = view.bounds_of(&"spinner").required("spinner bounds")?;
    let pivot = spinner_initial.center();
    let stats_before = view.stats();

    assert!(!view.needs_compose());
    assert!(view.needs_slot_update());

    sink.received.clear();
    assert_eq!(
        update_slots_into_at(&mut view, WINDOW, at_ms(250), &mut sink)?,
        SlotUpdate::Updated
    );
    assert_eq!(sink.received, [Received::SetContent, Received::End]);
    assert_eq!(view.stats().paints, stats_before.paints);
    assert_eq!(
        view.stats().painted_components,
        stats_before.painted_components
    );
    let quarter = rotated_group_transform(&sink, 250).required("quarter rotation")?;
    assert_eq!(quarter, Affine::rotate_about(pivot, Radians::FRAC_PI_2));
    assert_rect_near(
        view.bounds_of(&"spinner").required("rotated spinner")?,
        quarter.map_rect(spinner_initial),
    );
    assert!(sink_fill_rects(&sink, 250).iter().any(|(rect, color)| {
        *color == canvas_ink && (rect.width - 20.dp()).abs() <= Dp::new(1e-6)
    }));

    assert!(!view.needs_compose());
    assert!(view.needs_slot_update());
    sink.received.clear();
    frame_into_at(&mut view, WINDOW, &mut Measure, at_ms(500), &mut sink).without_failures()?;
    assert_eq!(sink.received, [Received::SetContent, Received::End]);
    assert_eq!(view.stats().paints, stats_before.paints);
    let half = rotated_group_transform(&sink, 500).required("half rotation")?;
    assert_eq!(half, Affine::rotate_about(pivot, Radians::PI));
    assert!(sink_fill_rects(&sink, 500).iter().any(|(rect, color)| {
        *color == canvas_ink && (rect.width - 30.dp()).abs() <= Dp::new(1e-6)
    }));
    Ok(())
}
