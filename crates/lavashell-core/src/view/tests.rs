// SPDX-License-Identifier: GPL-3.0-only
use super::*;
use crate::effects::{Material, Shadow, Stroke};
use crate::frame::FrameTime;
use crate::geometry::Viewport;
use crate::input_method::{TextAction, TextHints};
use crate::reactive::State;
use crate::scene::tree::Change;
use crate::scene::{DrawCommand, LineHeight, TEXT_STYLE, TextStyle};
use crate::shape::{Corners, Shape};
use crate::test_error::{Exactly, Required, TestError, TestResult, WithoutFailures};
use crate::ui::{Arrangement, Modifier, TextFieldOptions};
use crate::units::{Density, Dp, DpExt, NumberError, Positive, SpExt};
use fixture::{finger_at_millis, press_and_release_at};
use test_scene::{Scene, advance_with, advance_with_timing};
use test_tags::Tagged;
use test_text::repeated;

struct Metrics;

impl TextMeasurer for Metrics {
    fn measure(&mut self, t: &str, s: &TextStyle<Dp>, w: Dp) -> Size {
        let line = s.line_height.map_or(s.size * 1.3, LineHeight::get);
        Size::new(repeated(s.size * 0.5, t.len()).min(w), line)
    }
}

fn default_line_height(view: &View) -> Dp {
    let style = view.root_values.value(&TEXT_STYLE).get();
    Metrics.line_height(&style.resolve_unscaled())
}

fn default_text_width(view: &View, text: &str) -> Dp {
    let style = view.root_values.value(&TEXT_STYLE).get();
    Metrics
        .measure(text, &style.resolve_unscaled(), Dp::INFINITY)
        .width
}

struct CountedView {
    view: View,
    scene: Scene,
    compositions: std::rc::Rc<std::cell::Cell<u32>>,
}

const WINDOW_SIZE: Size = Size::new(Dp::new(500.0), Dp::new(300.0));

const SMALLEST: Proposal = Proposal {
    width: Some(Dp::ZERO),
    height: Some(Dp::ZERO),
};

const SHIFT_HELD: InputModifiers = InputModifiers {
    control: false,
    shift: true,
    alt: false,
};

fn frame(
    scene: &mut Scene,
    view: &mut View,
    size: Size,
    time_ms: u64,
) -> Result<Vec<Change>, TestError> {
    advance(scene, view, size, time_ms)?;
    Ok(scene.changes().to_vec())
}

fn failure_causes<T>(result: Result<T, TestError>) -> Result<Vec<ComponentError>, TestError> {
    match result {
        Ok(_) => Ok(Vec::new()),
        Err(TestError::Failed(failures)) => {
            Ok(failures.into_iter().map(|failure| failure.cause).collect())
        }
        Err(error) => Err(error),
    }
}

fn advance(scene: &mut Scene, view: &mut View, size: Size, time_ms: u64) -> Result<(), TestError> {
    let time = std::time::Duration::from_millis(time_ms);
    let timing = FrameTime {
        now: time,
        presentation: time,
        ..Default::default()
    };
    let viewport = Viewport::new(size, Density::ONE);
    advance_with_timing(scene, view, viewport, &mut Metrics, timing)
}

fn fill_bounds(scene: &mut Scene, view: &mut View, size: Size) -> Result<Vec<Rect>, TestError> {
    advance(scene, view, size, 0)?;
    let bounds = (scene.commands().into_iter())
        .filter_map(|command| match command {
            DrawCommand::Fill { shape, .. } => Some(shape.bounds()),
            _ => None,
        })
        .collect();
    Ok(bounds)
}

fn show_frame(
    scene: &mut Scene,
    view: &mut View,
    size: Size,
    time_ms: u64,
) -> Result<(), TestError> {
    advance(scene.at(time_ms), view, size, time_ms)
}

const TAB: InputEvent = InputEvent::Key {
    key: Key::Tab,
    shift: false,
};

const fn slide_offset(x: f64, y: f64) -> Result<crate::geometry::FinitePoint, NumberError> {
    crate::geometry::FinitePoint::try_new(Point::new(Dp::new(x), Dp::new(y)))
}

fn text_tag(name: &NodeName) -> Option<crate::ui::NodeTag> {
    name.tag.clone()
}

fn tagged(tag: &'static str) -> crate::ui::NodeTag {
    crate::ui::NodeTag::new(tag)
}

fn sized() -> Modifier {
    Modifier::new().size(200.dp(), 40.dp())
}

fn acting(action: TextAction) -> TextFieldOptions {
    TextFieldOptions {
        hints: TextHints {
            action: Some(action),
            ..TextHints::default()
        },
        ..TextFieldOptions::default()
    }
}

fn press_and_release<T: ViewTag + Clone>(view: &mut View, tag: &T) -> Result<(), TestError> {
    press_and_release_at(view, view.tagged_center(tag)?);
    Ok(())
}

fn touch(point: i32) -> TouchId {
    TouchId { seat: 0, point }
}

fn finger(point: i32, at: Point) -> TouchSample {
    finger_at_millis(touch(point), at, 0)
}

fn counting_enter(count: State<u32>) -> impl FnMut(Shortcut) -> bool + 'static {
    move |shortcut| {
        let enter = shortcut == Shortcut::key(Key::Enter);
        if enter {
            count.update(|entered| *entered += 1);
        }
        enter
    }
}

fn painted(
    view: &mut View,
    viewport: Viewport,
    text: &mut impl TextMeasurer,
) -> Result<Vec<DrawCommand>, TestError> {
    let mut scene = Scene::default();
    advance_with(&mut scene, view, viewport, text)?;
    Ok(scene.commands())
}

fn stroke_widths(commands: &[DrawCommand]) -> Vec<Dp> {
    (commands.iter())
        .filter_map(|command| match command {
            DrawCommand::Stroke { stroke, .. } => Some(stroke.width.get()),
            _ => None,
        })
        .collect()
}

#[path = "tests/failures.rs"]
mod failures;
#[path = "tests/grafts.rs"]
mod grafts;

#[path = "tests/shader_fills.rs"]
mod shader_fills;

#[path = "tests/arrivals.rs"]
mod arrivals;

#[path = "tests/bound_scroll.rs"]
mod bound_scroll;
#[path = "tests/clipped_culling.rs"]
mod clipped_culling;
#[path = "tests/clipped_culling_edges.rs"]
mod clipped_culling_edges;
#[path = "tests/content_sizes.rs"]
mod content_sizes;
#[path = "tests/crossings.rs"]
mod crossings;
#[path = "tests/culling.rs"]
mod culling;
#[path = "tests/deferred.rs"]
mod deferred;
#[path = "tests/editing.rs"]
mod editing;
#[path = "tests/layout_cycles.rs"]
mod layout_cycles;

#[path = "tests/layout_input.rs"]
mod layout_input;
#[path = "tests/paint_only_recompose.rs"]
mod paint_only_recompose;
#[path = "tests/visual_scale.rs"]
mod visual_scale;

#[path = "tests/locals.rs"]
mod locals;

#[path = "tests/font_roles.rs"]
mod font_roles;

#[path = "tests/layout_direction.rs"]
mod layout_direction;

#[path = "tests/state_scroll.rs"]
mod state_scroll;

#[path = "tests/motion.rs"]
mod motion;

#[path = "tests/color_motion.rs"]
mod color_motion;

#[path = "tests/exits.rs"]
mod exits;

#[path = "tests/groups.rs"]
mod groups;
#[path = "tests/sink.rs"]
mod sink;

#[path = "tests/field_lines.rs"]
mod field_lines;
#[path = "tests/first_composition.rs"]
mod first_composition;
#[path = "tests/icons.rs"]
mod icons;
#[path = "tests/images.rs"]
mod images;
#[path = "tests/invalid_values.rs"]
mod invalid_values;
#[path = "tests/material_group.rs"]
mod material_group;
#[path = "tests/material_group_motion.rs"]
mod material_group_motion;
#[path = "tests/material_motion.rs"]
mod material_motion;
#[path = "tests/moving_hits.rs"]
mod moving_hits;
#[path = "tests/overflow.rs"]
mod overflow;
#[path = "tests/presence.rs"]
mod presence;
#[path = "tests/probe.rs"]
mod probe;
#[path = "tests/probe_effects.rs"]
mod probe_effects;
#[path = "tests/reflow.rs"]
mod reflow;
#[path = "tests/shared_targets.rs"]
mod shared_targets;
#[path = "tests/shown_when.rs"]
mod shown_when;
#[path = "tests/size_range.rs"]
mod size_range;
#[path = "tests/slots.rs"]
pub(in crate::view) mod slots;
#[path = "tests/smallest.rs"]
mod smallest;
#[path = "tests/weights.rs"]
mod weights;

#[path = "tests/flings.rs"]
mod flings;
#[path = "tests/focus_screen.rs"]
mod focus_screen;
#[path = "tests/focus_visible.rs"]
mod focus_visible;
#[path = "tests/gradient_strokes.rs"]
mod gradient_strokes;
#[path = "tests/hover_effects.rs"]
mod hover_effects;
#[path = "tests/hover_followers.rs"]
mod hover_followers;
#[path = "tests/hover_within.rs"]
mod hover_within;
#[path = "tests/input_propagation.rs"]
mod input_propagation;
#[path = "tests/interaction.rs"]
mod interaction;
#[path = "tests/modal_focus.rs"]
mod modal_focus;
#[path = "tests/requested_focus.rs"]
mod requested_focus;
#[path = "tests/selected.rs"]
mod selected;
#[path = "tests/selection.rs"]
mod selection;
#[path = "tests/state_appearance.rs"]
mod state_appearance;
#[path = "tests/state_outline.rs"]
mod state_outline;
#[path = "tests/state_overlay.rs"]
mod state_overlay;

#[path = "tests/selection_source.rs"]
mod selection_source;

#[path = "tests/paste_snapshot.rs"]
mod paste_snapshot;

#[path = "tests/native_text_move.rs"]
mod native_text_move;

#[path = "tests/state_binding.rs"]
mod state_binding;

#[path = "tests/protected.rs"]
mod protected;

#[path = "tests/wheel.rs"]
mod wheel;

#[path = "tests/pointers.rs"]
mod pointers;

#[path = "tests/window_regions.rs"]
mod window_regions;

#[path = "tests/drag_region_presses.rs"]
mod drag_region_presses;

#[path = "tests/window_bounds.rs"]
mod window_bounds;

#[path = "tests/tooltips.rs"]
mod tooltips;

#[path = "tests/cursors.rs"]
mod cursors;

#[path = "tests/gesture_handlers.rs"]
mod gesture_handlers;
#[path = "tests/gestures.rs"]
mod gestures;
#[path = "tests/slop.rs"]
mod slop;
#[path = "tests/touch_times.rs"]
mod touch_times;

#[path = "tests/pinch.rs"]
mod pinch;

#[path = "tests/transform_over_keys.rs"]
mod transform_over_keys;

#[path = "tests/sideways.rs"]
mod sideways;

#[path = "tests/timers.rs"]
mod timers;

#[path = "tests/text_actions.rs"]
mod text_actions;

#[path = "tests/text_session.rs"]
mod text_session;

#[path = "tests/text_commands.rs"]
mod text_commands;

#[path = "tests/preedit.rs"]
mod preedit;

#[path = "tests/named_keys.rs"]
mod named_keys;

#[path = "tests/typed_text.rs"]
mod typed_text;

#[path = "tests/boundary_comparison.rs"]
mod boundary_comparison;
#[path = "tests/canvas_leaf_isolation.rs"]
mod canvas_leaf_isolation;
#[path = "tests/input_filter_masks.rs"]
mod input_filter_masks;
#[path = "tests/moved_leaving_shared.rs"]
mod moved_leaving_shared;
#[path = "tests/pixel_aligned_leaves.rs"]
mod pixel_aligned_leaves;
#[path = "tests/placed_roots.rs"]
mod placed_roots;
#[path = "tests/placed_shared.rs"]
mod placed_shared;
#[path = "tests/rotation.rs"]
pub(in crate::view) mod rotation;
#[path = "tests/shared_frames.rs"]
mod shared_frames;
#[path = "tests/shared_motion.rs"]
mod shared_motion;
#[path = "tests/window_menu_key.rs"]
mod window_menu_key;
