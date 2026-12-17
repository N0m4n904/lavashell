// SPDX-License-Identifier: GPL-3.0-only
use super::*;
use crate::animation::{Animation, Easing, MotionSpec, Tween};
use crate::geometry::{Axis, Color, Insets};
use crate::scroll::ScrollState;
use crate::style::{BorderStyle, INTERACTION_STYLE, InteractionStyle, TooltipStyle};
use crate::ui::{DragInput, DragPhase, PointerButton};
use crate::units::NonNegativeDp;
use crate::view::fixture::input_time_at_millis;
use crate::view::press_window_region;
use crate::window::{
    WindowCapabilities, WindowControl, WindowRegion, WindowRegionPress, WindowRequestQueue,
    WindowState,
};
use lavashell_enum_values::FlagSet;
use std::cell::RefCell;
use std::rc::Rc;

const GAP: Dp = Dp::new(6.0);
const PADDING: Dp = Dp::new(4.0);

fn tooltip_style() -> InteractionStyle {
    let tooltip = TooltipStyle {
        text: TextStyle::new("sans-serif", 10.sp(), Color::WHITE),
        background: Color::TRANSPARENT,
        border: BorderStyle {
            brush: Color::WHITE.into(),
            width: NonNegativeDp::ZERO,
            radius: 4.dp(),
        },
        padding: Insets::all(PADDING),
        gap: GAP,
    };
    InteractionStyle {
        tooltip: Some(tooltip),
        ..InteractionStyle::default()
    }
}

fn styled_view(mut compose: impl FnMut(&mut Ui) + 'static) -> Result<View, TestError> {
    let mut view = View::new(crate::platform::fixture::facts(), move |ui| {
        ui.provide(&INTERACTION_STYLE, tooltip_style(), &mut compose);
    });
    advance(&mut Scene::default(), &mut view, WINDOW_SIZE, 0)?;
    Ok(view)
}

#[derive(Debug, PartialEq)]
struct ShownTooltip {
    label: String,
    center_x: Dp,
    top: Dp,
}

fn shown_tooltips(view: &mut View) -> Result<Vec<ShownTooltip>, TestError> {
    let viewport = Viewport::new(WINDOW_SIZE, Density::ONE);
    let shown = (painted(view, viewport, &mut Metrics)?.into_iter())
        .filter_map(|command| match command {
            DrawCommand::Text { text, rect, .. } => Some(ShownTooltip {
                label: text,
                center_x: rect.center().x,
                top: rect.y,
            }),
            _ => None,
        })
        .collect();
    Ok(shown)
}

fn shown_labels(view: &mut View) -> Result<Vec<String>, TestError> {
    let shown = shown_tooltips(view)?.into_iter();
    Ok(shown.map(|tooltip| tooltip.label).collect())
}

fn under(view: &View, tag: &'static str, label: &str) -> Result<ShownTooltip, TestError> {
    let bounds = view.tagged_bounds(&tag)?;
    Ok(ShownTooltip {
        label: label.to_owned(),
        center_x: bounds.center().x,
        top: bounds.y + bounds.height + GAP + PADDING,
    })
}

fn hover<T: ViewTag + Clone>(view: &mut View, tag: &T) -> Result<(), TestError> {
    view.input(InputEvent::Move(view.tagged_center(tag)?));
    Ok(())
}

fn chip(tag: &'static str, label: &'static str) -> Modifier {
    Modifier::new().tag(tag).tooltip(label)
}

#[derive(Clone)]
struct CardInput {
    activations: State<u32>,
    contexts: State<u32>,
    drags: Rc<RefCell<Vec<DragPhase>>>,
}

impl CardInput {
    fn new() -> Self {
        Self {
            activations: State::new(0),
            contexts: State::new(0),
            drags: Rc::default(),
        }
    }

    fn modifier(&self) -> Modifier {
        let Self {
            activations,
            contexts,
            drags,
        } = self.clone();
        Modifier::new()
            .tag("card")
            .on_activate(move |_| activations.update(|count| *count += 1))
            .on_context(move |_| contexts.update(|count| *count += 1))
            .on_drag(Axis::Horizontal, move |input: DragInput| {
                drags.borrow_mut().push(input.phase);
            })
    }
}

fn card_of_chips(input: &CardInput, card_tooltip: Option<&'static str>) -> Result<View, TestError> {
    let input = input.clone();
    styled_view(move |ui| {
        let card = input.modifier().padding(10.dp()).gap(20.dp());
        let card = match card_tooltip {
            Some(label) => card.tooltip(label),
            None => card,
        };
        ui.layout(Axis::Vertical, Modifier::new().padding(40.dp()), |ui| {
            ui.layout(Axis::Horizontal, card, |ui| {
                ui.spacer(40.dp(), 20.dp(), chip("a", "A"));
                ui.spacer(40.dp(), 20.dp(), chip("b", "B"));
            });
        });
    })
}

fn between_chips(view: &View) -> Result<Point, TestError> {
    let a = view.tagged_bounds(&"a")?;
    Ok(Point::new(a.x + a.width + 10.dp(), a.center().y))
}

#[test]
fn a_display_only_node_shows_its_tooltip_under_itself_while_the_card_behind_it_stays_hovered()
-> TestResult {
    let mut view = card_of_chips(&CardInput::new(), None)?;
    hover(&mut view, &"a")?;
    assert_eq!(shown_tooltips(&mut view)?, [under(&view, "a", "A")?]);
    assert!(view.tagged_state(&"card")?.pointer.is_hovered());
    assert_eq!(view.cursor(), ShownCursor::Own(Cursor::Pointer));
    Ok(())
}

#[test]
fn a_press_on_a_display_only_node_with_a_tooltip_activates_the_card_behind_it() -> TestResult {
    let input = CardInput::new();
    let mut view = card_of_chips(&input, None)?;
    let on_chip = view.tagged_center(&"a")?;
    view.input(InputEvent::Move(on_chip));
    view.input(InputEvent::Press(on_chip));
    assert_eq!(shown_labels(&mut view)?, ["A"]);
    view.input(InputEvent::Release(on_chip));
    view.input(InputEvent::Context(on_chip));
    assert_eq!(input.activations.get(), 1);
    assert_eq!(input.contexts.get(), 1);
    Ok(())
}

#[test]
fn a_mouse_drag_from_a_display_only_node_with_a_tooltip_drags_the_card_behind_it() -> TestResult {
    let input = CardInput::new();
    let mut view = card_of_chips(&input, None)?;
    let start = view.tagged_center(&"a")?;
    let end = start.offset(30.dp(), Dp::ZERO);
    view.input(InputEvent::Press(start));
    view.input(InputEvent::Move(end));
    view.input(InputEvent::Release(end));
    let drags = input.drags.borrow().clone();
    assert_eq!(drags.first(), Some(&DragPhase::Started));
    assert_eq!(drags.last(), Some(&DragPhase::Ended));
    assert_eq!(input.activations.get(), 0);
    Ok(())
}

#[test]
fn moving_between_display_only_nodes_of_one_card_switches_their_tooltips_over_a_hovered_card()
-> TestResult {
    let mut view = card_of_chips(&CardInput::new(), None)?;
    hover(&mut view, &"a")?;
    assert_eq!(shown_labels(&mut view)?, ["A"]);
    let within_a = view.tagged_center(&"a")?.offset(5.dp(), Dp::ZERO);
    view.input(InputEvent::Move(within_a));
    assert!(!view.needs_visual_frame());
    view.input(InputEvent::Move(between_chips(&view)?));
    assert!(view.needs_visual_frame());
    assert_eq!(shown_labels(&mut view)?, Vec::<String>::new());
    assert!(view.tagged_state(&"card")?.pointer.is_hovered());
    hover(&mut view, &"b")?;
    assert!(view.needs_visual_frame());
    assert_eq!(shown_tooltips(&mut view)?, [under(&view, "b", "B")?]);
    assert!(view.tagged_state(&"card")?.pointer.is_hovered());
    Ok(())
}

#[test]
fn a_display_only_node_shows_its_tooltip_in_place_of_the_tooltip_of_its_card() -> TestResult {
    let mut view = card_of_chips(&CardInput::new(), Some("Card"))?;
    view.input(InputEvent::Move(between_chips(&view)?));
    assert_eq!(shown_tooltips(&mut view)?, [under(&view, "card", "Card")?]);
    hover(&mut view, &"a")?;
    assert_eq!(shown_tooltips(&mut view)?, [under(&view, "a", "A")?]);
    view.input(InputEvent::Move(between_chips(&view)?));
    assert_eq!(shown_labels(&mut view)?, ["Card"]);
    Ok(())
}

#[test]
fn an_interactive_node_with_a_tooltip_inside_a_card_takes_the_press_and_shows_its_tooltip()
-> TestResult {
    let (input, pressed) = (CardInput::new(), State::new(0));
    let (card, button) = (input.clone(), pressed.clone());
    let mut view = styled_view(move |ui| {
        let button = button.clone();
        let card = card.modifier().padding(10.dp());
        ui.layout(Axis::Vertical, Modifier::new().padding(40.dp()), |ui| {
            ui.layout(Axis::Horizontal, card.tooltip("Card"), |ui| {
                let press = move |_| button.update(|count| *count += 1);
                let button = chip("button", "Minimize").on_activate(press);
                ui.spacer(40.dp(), 20.dp(), button);
            });
        });
    })?;
    hover(&mut view, &"button")?;
    assert_eq!(
        shown_tooltips(&mut view)?,
        [under(&view, "button", "Minimize")?]
    );
    assert!(view.tagged_state(&"button")?.pointer.is_hovered());
    assert!(!view.tagged_state(&"card")?.pointer.is_hovered());
    press_and_release(&mut view, &"button")?;
    assert_eq!((pressed.get(), input.activations.get()), (1, 0));
    Ok(())
}

#[test]
fn an_interactive_node_without_a_tooltip_hides_the_tooltip_of_the_card_under_it() -> TestResult {
    let mut view = styled_view(|ui| {
        let card = chip("card", "Card").on_activate(|_| {}).padding(10.dp());
        ui.layout(Axis::Horizontal, card, |ui| {
            let button = Modifier::new().tag("button").on_activate(|_| {});
            ui.spacer(40.dp(), 20.dp(), button);
        });
    })?;
    hover(&mut view, &"button")?;
    assert_eq!(shown_labels(&mut view)?, Vec::<String>::new());
    view.input(InputEvent::Move(Point::new(5.dp(), 5.dp())));
    assert_eq!(shown_labels(&mut view)?, ["Card"]);
    Ok(())
}

#[test]
fn a_display_only_node_painted_over_an_interactive_sibling_shows_its_tooltip_and_passes_the_press()
-> TestResult {
    let activations = State::new(0);
    let counted = activations.clone();
    let mut view = styled_view(move |ui| {
        let counted = counted.clone();
        ui.layout(Axis::Horizontal, Modifier::new().padding(40.dp()), |ui| {
            let press = move |_| counted.update(|count| *count += 1);
            ui.spacer(80.dp(), 40.dp(), Modifier::new().on_activate(press));
            let badge = chip("badge", "Badge").offset(-60.dp(), 10.dp());
            ui.spacer(40.dp(), 20.dp(), badge);
        });
    })?;
    hover(&mut view, &"badge")?;
    assert_eq!(
        shown_tooltips(&mut view)?,
        [under(&view, "badge", "Badge")?]
    );
    assert_eq!(view.cursor(), ShownCursor::Own(Cursor::Pointer));
    press_and_release(&mut view, &"badge")?;
    assert_eq!(activations.get(), 1);
    Ok(())
}

#[test]
fn a_selectable_text_shows_its_own_tooltip() -> TestResult {
    let mut view = styled_view(|ui| {
        let words = Modifier::new().tag("words").user_select(true);
        ui.text("words", words.tooltip("Tip"));
    })?;
    hover(&mut view, &"words")?;
    assert_eq!(view.cursor(), ShownCursor::Own(Cursor::Text));
    assert_eq!(shown_labels(&mut view)?, ["words", "Tip"]);
    Ok(())
}

#[test]
fn a_disabled_node_shows_no_tooltip() -> TestResult {
    let mut view = styled_view(|ui| {
        let button = chip("button", "Off").on_activate(|_| {}).enabled(false);
        ui.spacer(40.dp(), 20.dp(), button);
    })?;
    hover(&mut view, &"button")?;
    assert_eq!(shown_labels(&mut view)?, Vec::<String>::new());
    Ok(())
}

#[test]
fn a_display_only_node_scrolled_out_of_its_viewport_shows_no_tooltip() -> TestResult {
    let scroll = ScrollState::new(Axis::Vertical);
    let scrolled = scroll.clone();
    let mut view = styled_view(move |ui| {
        ui.scroll(scrolled.clone(), Modifier::new().height(40.dp()), |ui| {
            ui.spacer(200.dp(), 40.dp(), Modifier::new());
            ui.spacer(200.dp(), 20.dp(), chip("chip", "Clipped"));
        });
    })?;
    let past_the_viewport = view.tagged_center(&"chip")?;
    assert!(past_the_viewport.y > 40.dp());
    view.input(InputEvent::Move(past_the_viewport));
    assert_eq!(shown_labels(&mut view)?, Vec::<String>::new());
    scroll.jump_to(20.dp());
    advance(&mut Scene::default(), &mut view, WINDOW_SIZE, 16)?;
    hover(&mut view, &"chip")?;
    assert_eq!(shown_labels(&mut view)?, ["Clipped"]);
    Ok(())
}

#[test]
fn a_display_only_node_behind_a_modal_shows_no_tooltip() -> TestResult {
    let mut view = styled_view(|ui| {
        ui.layout(Axis::Vertical, Modifier::new(), |ui| {
            ui.spacer(40.dp(), 20.dp(), chip("behind", "Behind"));
            ui.layout(Axis::Vertical, Modifier::new().modal(), |ui| {
                ui.spacer(40.dp(), 20.dp(), chip("inside", "Inside"));
            });
        });
    })?;
    hover(&mut view, &"behind")?;
    assert_eq!(shown_labels(&mut view)?, Vec::<String>::new());
    hover(&mut view, &"inside")?;
    assert_eq!(shown_labels(&mut view)?, ["Inside"]);
    Ok(())
}

#[test]
fn a_press_on_a_display_only_node_with_a_tooltip_on_a_drag_region_holds_the_window_for_moving()
-> TestResult {
    let mut view = styled_view(|ui| {
        let bar = (Modifier::new().fill_max_width()).window_region(WindowRegion::Drag);
        ui.layout(Axis::Horizontal, bar, |ui| {
            ui.spacer(40.dp(), 40.dp(), chip("title", "Title"));
        });
    })?;
    let window = WindowState {
        capabilities: WindowCapabilities::new([WindowControl::Move]),
        ..WindowState::default()
    };
    view.provide_window(WindowRequestQueue::default().handle(window, None));
    hover(&mut view, &"title")?;
    assert_eq!(shown_labels(&mut view)?, ["Title"]);
    let on_title = view.tagged_center(&"title")?;
    let press = press_window_region(
        &mut view,
        on_title,
        PointerButton::Primary,
        input_time_at_millis(0),
    );
    assert_eq!(press, Some(WindowRegionPress::HeldForMove));
    Ok(())
}

#[test]
fn a_pointer_leaving_the_window_hides_the_tooltip_of_a_display_only_node() -> TestResult {
    let mut view = card_of_chips(&CardInput::new(), None)?;
    hover(&mut view, &"a")?;
    assert_eq!(shown_labels(&mut view)?, ["A"]);
    view.input(InputEvent::Leave);
    assert!(view.needs_visual_frame());
    assert_eq!(shown_labels(&mut view)?, Vec::<String>::new());
    Ok(())
}

#[test]
fn a_still_pointer_shows_the_tooltip_of_whatever_display_only_node_is_composed_under_it()
-> TestResult {
    let shown = State::new(Some("A"));
    let composed = shown.clone();
    let mut view = styled_view(move |ui| {
        ui.layout(Axis::Vertical, Modifier::new(), |ui| {
            if let Some(label) = composed.get() {
                ui.spacer(40.dp(), 20.dp(), chip("chip", label));
            }
        });
    })?;
    hover(&mut view, &"chip")?;
    assert_eq!(shown_labels(&mut view)?, ["A"]);
    shown.set(Some("B"));
    assert_eq!(shown_labels(&mut view)?, ["B"]);
    shown.set(None);
    assert_eq!(shown_labels(&mut view)?, Vec::<String>::new());
    Ok(())
}

#[test]
fn a_display_only_node_in_a_reused_component_shows_its_tooltip_where_the_component_moved()
-> TestResult {
    let width = State::new(40.dp());
    let read = width.clone();
    let mut view = styled_view(move |ui| {
        let read = read.clone();
        ui.layout(Axis::Horizontal, Modifier::new().padding(40.dp()), |ui| {
            ui.scoped("leading", Modifier::new(), move |ui| {
                ui.spacer(read.get(), 20.dp(), Modifier::new());
            });
            ui.scoped("chips", Modifier::new(), |ui| {
                ui.spacer(40.dp(), 20.dp(), chip("chip", "A"));
            });
        });
    })?;
    let before = view.stats();
    width.set(100.dp());
    advance(&mut Scene::default(), &mut view, WINDOW_SIZE, 16)?;
    assert!(view.stats().reused_components > before.reused_components);
    hover(&mut view, &"chip")?;
    assert_eq!(shown_tooltips(&mut view)?, [under(&view, "chip", "A")?]);
    Ok(())
}

#[test]
fn bounds_and_tooltip_anchoring_inside_a_moving_group_match_when_accessibility_is_inactive()
-> TestResult {
    let measure_moving =
        |accessibility_active: bool| -> Result<(Rect, Vec<ShownTooltip>), TestError> {
            let offset = Animation::new(Point::default())?;
            let read_offset = offset.clone();
            let mut view = View::new(crate::platform::fixture::facts(), move |ui| {
                let read_offset = read_offset.clone();
                ui.provide(&INTERACTION_STYLE, tooltip_style(), move |ui| {
                    let read_offset = read_offset.clone();
                    ui.layout(Axis::Horizontal, Modifier::new().padding(20.dp()), |ui| {
                        ui.scoped(
                            "moving",
                            Modifier::new().animated_offset(read_offset),
                            |ui| {
                                ui.spacer(40.dp(), 20.dp(), chip("chip", "Tip"));
                            },
                        );
                    });
                });
            });
            view.set_accessibility_active(accessibility_active);
            let mut scene = Scene::default();
            advance(&mut scene, &mut view, WINDOW_SIZE, 0)?;
            offset.animate_to(
                Point::new(60.dp(), 0.dp()),
                MotionSpec::Tween(Tween::new(Duration::from_millis(100)).easing(Easing::Linear)),
            )?;
            advance(&mut scene, &mut view, WINDOW_SIZE, 50)?;
            let bounds = view.tagged_bounds(&"chip")?;
            view.input(InputEvent::Move(bounds.center()));
            advance(&mut scene, &mut view, WINDOW_SIZE, 50)?;
            let tooltips = shown_tooltips(&mut view)?;
            Ok((bounds, tooltips))
        };
    let (active_bounds, active_tooltips) = measure_moving(true)?;
    let (inactive_bounds, inactive_tooltips) = measure_moving(false)?;
    assert!(active_bounds.x > 40.dp());
    assert_eq!(inactive_bounds, active_bounds);
    assert_eq!(inactive_tooltips, active_tooltips);
    assert_eq!(inactive_tooltips.len(), 1);
    Ok(())
}
