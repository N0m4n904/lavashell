// SPDX-License-Identifier: GPL-3.0-only
use super::*;
use crate::test_error::TestResult;
use lavashell_core::geometry::Size;
use lavashell_core::units::DpExt;
use lavashell_ids::IdsExhausted;
use lavashell_test_fixtures::issued_surface_id;
use std::cell::RefCell;
use std::rc::Rc;

const MONITOR: OutputId = OutputId(3);
const OTHER_MONITOR: OutputId = OutputId(4);

fn shown_while(shown: &State<bool>) -> Layer {
    let shown = shown.clone();
    Layer::new(
        LayerSurface::new("popover").shown_when(move || shown.get()),
        |_| {},
    )
}

fn always_shown() -> Layer {
    Layer::new(LayerSurface::new("bar"), |_| {})
}

fn standalone(layer: Layer) -> Layers {
    let mut layers = Layers::new(None);
    layers.add(layer);
    layers
}

fn info(width: i32) -> MonitorInfo {
    MonitorInfo {
        name: Some("left".to_owned()),
        description: None,
        size: Size::new(width.dp(), 1080.dp()),
        physical_size: None,
    }
}

struct Changed {
    closed: Vec<SurfaceId>,
    opening: Vec<SlotKey>,
}

fn changes(layers: &mut Layers) -> Changed {
    let LayerChanges { closed, opening } = layers.changes();
    Changed {
        closed,
        opening: opening.into_iter().map(|opening| opening.slot).collect(),
    }
}

fn open_all(layers: &mut Layers, first: u64) -> Result<Vec<SurfaceId>, IdsExhausted> {
    let changed = changes(layers);
    assert_eq!(changed.closed, []);
    (changed.opening.into_iter().zip(first..))
        .map(|(slot, number)| {
            let surface = issued_surface_id(number)?;
            layers.opened(slot, surface);
            Ok(surface)
        })
        .collect()
}

#[test]
fn a_layer_hidden_at_start_does_not_open() {
    let mut layers = standalone(shown_while(&State::new(false)));
    let changed = changes(&mut layers);
    assert_eq!(changed.opening, []);
    assert_eq!(changed.closed, []);
}

#[test]
fn a_layer_opens_when_shown_closes_when_hidden_and_opens_again_under_a_new_surface() -> TestResult {
    let shown = State::new(true);
    let mut layers = standalone(shown_while(&shown));
    assert_eq!(open_all(&mut layers, 0)?, [issued_surface_id(0)?]);
    assert_eq!(changes(&mut layers).opening, []);
    shown.set(false);
    assert_eq!(changes(&mut layers).closed, [issued_surface_id(0)?]);
    shown.set(true);
    assert_eq!(open_all(&mut layers, 1)?, [issued_surface_id(1)?]);
    Ok(())
}

#[test]
fn a_late_forget_of_the_closed_surface_leaves_the_reopened_surface_shown() -> TestResult {
    let shown = State::new(true);
    let mut layers = standalone(shown_while(&shown));
    let _opened = open_all(&mut layers, 0)?;
    shown.set(false);
    assert_eq!(changes(&mut layers).closed, [issued_surface_id(0)?]);
    shown.set(true);
    let _reopened = open_all(&mut layers, 1)?;
    layers.forget_surface(issued_surface_id(0)?);
    shown.set(false);
    assert_eq!(changes(&mut layers).closed, [issued_surface_id(1)?]);
    Ok(())
}

#[test]
fn hiding_a_layer_twice_closes_it_once() -> TestResult {
    let shown = State::new(true);
    let mut layers = standalone(shown_while(&shown));
    let _opened = open_all(&mut layers, 0)?;
    shown.set(false);
    assert_eq!(changes(&mut layers).closed, [issued_surface_id(0)?]);
    layers.forget_surface(issued_surface_id(0)?);
    let again = changes(&mut layers);
    assert_eq!(again.closed, []);
    assert_eq!(again.opening, []);
    Ok(())
}

#[test]
fn a_layer_closed_by_the_compositor_opens_again_only_once_it_was_hidden_and_shown() -> TestResult {
    let shown = State::new(true);
    let mut layers = standalone(shown_while(&shown));
    let _opened = open_all(&mut layers, 0)?;
    layers.forget_surface(issued_surface_id(0)?);
    assert_eq!(changes(&mut layers).opening, []);
    assert_eq!(changes(&mut layers).opening, []);
    shown.set(false);
    let hidden = changes(&mut layers);
    assert_eq!(hidden.closed, []);
    assert_eq!(hidden.opening, []);
    shown.set(true);
    assert_eq!(open_all(&mut layers, 1)?, [issued_surface_id(1)?]);
    assert!(layers.keeps_run_going());
    Ok(())
}

#[test]
fn a_layer_shown_always_is_dropped_once_closed() -> TestResult {
    let mut layers = standalone(always_shown());
    let _opened = open_all(&mut layers, 0)?;
    assert!(!layers.keeps_run_going());
    layers.forget_surface(issued_surface_id(0)?);
    assert_eq!(changes(&mut layers).opening, []);
    assert_eq!(layers.standalone.len(), 0);
    Ok(())
}

#[test]
fn a_forgotten_surface_of_another_layer_leaves_a_shown_layer_open() -> TestResult {
    let mut layers = standalone(always_shown());
    let _opened = open_all(&mut layers, 0)?;
    layers.forget_surface(issued_surface_id(7)?);
    let _nothing_changed = changes(&mut layers);
    assert_eq!(layers.standalone.len(), 1);
    Ok(())
}

type Seen = Rc<RefCell<Vec<State<MonitorInfo>>>>;

fn bar_and_dock(seen: &Seen, dock_shown: &State<bool>) -> Layers {
    let recorded = Rc::clone(seen);
    let dock_shown = dock_shown.clone();
    Layers::new(Some(LayersPerOutput::new(move |info| {
        recorded.borrow_mut().push(info);
        vec![always_shown(), shown_while(&dock_shown)]
    })))
}

#[test]
fn an_output_gets_its_layers_once_its_geometry_is_known_and_keeps_them() -> TestResult {
    let seen = Seen::default();
    let mut layers = bar_and_dock(&seen, &State::new(true));
    layers.output_updated(MONITOR, None);
    assert_eq!(changes(&mut layers).opening, []);
    layers.output_updated(MONITOR, Some(info(1920)));
    assert_eq!(open_all(&mut layers, 0)?.len(), 2);
    layers.output_updated(MONITOR, Some(info(2560)));
    assert_eq!(changes(&mut layers).opening, []);
    assert_eq!(seen.borrow().len(), 1);
    assert_eq!((seen.borrow())[0].get(), info(2560));
    Ok(())
}

#[test]
fn the_layers_of_an_output_open_on_that_output() {
    let mut layers = bar_and_dock(&Seen::default(), &State::new(true));
    layers.output_updated(MONITOR, Some(info(1920)));
    let outputs: Vec<_> = (changes(&mut layers).opening.into_iter())
        .map(SlotKey::output)
        .collect();
    assert_eq!(outputs, [Some(MONITOR), Some(MONITOR)]);
}

#[test]
fn hiding_every_layer_of_an_output_keeps_its_group() -> TestResult {
    let seen = Seen::default();
    let dock_shown = State::new(true);
    let mut layers = bar_and_dock(&seen, &dock_shown);
    layers.output_updated(MONITOR, Some(info(1920)));
    let opened = open_all(&mut layers, 0)?;
    layers.forget_surface(opened[0]);
    dock_shown.set(false);
    assert_eq!(changes(&mut layers).closed, [opened[1]]);
    layers.forget_surface(opened[1]);
    dock_shown.set(true);
    assert_eq!(open_all(&mut layers, 2)?, [issued_surface_id(2)?]);
    assert_eq!(seen.borrow().len(), 1);
    Ok(())
}

#[test]
fn a_lost_layer_of_an_output_opens_again_with_the_next_geometry_of_its_output() -> TestResult {
    let mut layers = bar_and_dock(&Seen::default(), &State::new(true));
    layers.output_updated(MONITOR, Some(info(1920)));
    let opened = open_all(&mut layers, 0)?;
    layers.forget_surface(opened[0]);
    assert_eq!(changes(&mut layers).opening, []);
    layers.output_updated(MONITOR, Some(info(1920)));
    assert_eq!(open_all(&mut layers, 2)?, [issued_surface_id(2)?]);
    Ok(())
}

#[test]
fn a_removed_output_closes_its_shown_layers_and_drops_them() -> TestResult {
    let dock_shown = State::new(false);
    let mut layers = bar_and_dock(&Seen::default(), &dock_shown);
    for output in [MONITOR, OTHER_MONITOR] {
        layers.output_updated(output, Some(info(1920)));
    }
    let opened = open_all(&mut layers, 0)?;
    assert_eq!(layers.output_removed(MONITOR), [opened[0]]);
    assert_eq!(layers.output_removed(MONITOR), []);
    dock_shown.set(true);
    let reopened: Vec<_> = (changes(&mut layers).opening.into_iter())
        .map(SlotKey::output)
        .collect();
    assert_eq!(reopened, [Some(OTHER_MONITOR)]);
    assert!(layers.keeps_run_going());
    Ok(())
}
