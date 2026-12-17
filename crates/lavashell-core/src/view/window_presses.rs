// SPDX-License-Identifier: GPL-3.0-only
use super::gestures::euclidean_distance;
use super::{InputEvent, InputTime, View};
use crate::geometry::Point;
use crate::platform::{DOUBLE_PRESS, SLOP};
use crate::ui::{InputKind, PointerButton};
use crate::units::Dp;
use crate::window::{
    DragRegionAction, DragRegionPress, WINDOW, WindowGrab, WindowRegion, WindowRegionPress,
    WindowRequest,
};
use std::time::Duration;

const CONVENTIONAL_DOUBLE_PRESS_DISTANCE: Dp = Dp::new(5.0);

#[derive(Clone, Copy)]
struct PressedAt {
    at: Point,
    time: InputTime,
}

struct DoublePressReach {
    time: Duration,
    distance: Dp,
}

impl DoublePressReach {
    fn pairs(&self, first: PressedAt, second: PressedAt) -> bool {
        let gap = second.time.0.checked_sub(first.time.0);
        gap.is_some_and(|gap| gap < self.time) && self.reaches(first.at, second.at)
    }

    fn reaches(&self, from: Point, to: Point) -> bool {
        euclidean_distance(from, to) <= self.distance
    }
}

#[derive(Default)]
pub(super) struct DragRegionPresses {
    unpaired: Option<PressedAt>,
    held_for_move: Option<Point>,
}

impl DragRegionPresses {
    fn count(
        &mut self,
        button: PointerButton,
        press: PressedAt,
        reach: &DoublePressReach,
    ) -> Option<DragRegionPress> {
        let unpaired = self.unpaired.take();
        match button {
            PointerButton::Primary if unpaired.is_some_and(|first| reach.pairs(first, press)) => {
                Some(DragRegionPress::DoublePress)
            }
            PointerButton::Primary => {
                self.unpaired = Some(press);
                None
            }
            PointerButton::Secondary => Some(DragRegionPress::Secondary),
            PointerButton::Tertiary => Some(DragRegionPress::Tertiary),
            PointerButton::Other => None,
        }
    }

    fn forget(&mut self) {
        self.unpaired = None;
    }

    fn grab(&mut self, grab: WindowGrab, at: Point) -> WindowRegionPress {
        match grab {
            WindowGrab::Move => {
                self.held_for_move = Some(at);
                WindowRegionPress::HeldForMove
            }
            WindowGrab::Resize(_) => WindowRegionPress::Grab(grab),
        }
    }

    fn moved_out_of_reach(&mut self, at: Point, reach: &DoublePressReach) -> bool {
        let moved_out = (self.held_for_move).is_some_and(|held| !reach.reaches(held, at));
        if moved_out {
            self.held_for_move = None;
        }
        moved_out
    }

    pub(super) fn release(&mut self) {
        self.held_for_move = None;
    }
}

pub fn press_window_region(
    view: &mut View,
    at: Point,
    button: PointerButton,
    time: InputTime,
) -> Option<WindowRegionPress> {
    view.routing.drag_region_presses.release();
    let handle = view.root_values.value(&WINDOW).get()?;
    let window = handle.state();
    let counted = if view.drag_region_is_topmost_at(at) {
        let reach = view.double_press_reach();
        let press = PressedAt { at, time };
        (view.routing.drag_region_presses).count(button, press, &reach)
    } else {
        view.routing.drag_region_presses.forget();
        None
    };
    let action = counted
        .and_then(|press| view.root_values.value(press.control()).get())
        .and_then(|control| control.pressed_on_drag_region(window, at));
    let grab = (button == PointerButton::Primary)
        .then(|| view.routing.window_grab_at(at, window))
        .flatten();
    if (action.is_some() || grab.is_some()) && view.intercepts_window_region_press(at, button) {
        view.routing.drag_region_presses.forget();
        return Some(WindowRegionPress::Intercepted);
    }
    let pressed = match action {
        Some(DragRegionAction::Grab(grab)) => Some(WindowRegionPress::Grab(grab)),
        Some(DragRegionAction::Request(request)) => {
            (handle.request(request).ok()).map(|()| WindowRegionPress::Requested)
        }
        None => None,
    };
    pressed.or_else(|| grab.map(|grab| view.routing.drag_region_presses.grab(grab, at)))
}

impl View {
    #[must_use]
    pub fn holds_window_for_move(&self) -> bool {
        self.routing.drag_region_presses.held_for_move.is_some()
    }

    pub(super) fn moved_window_from_drag_region_press(&mut self, at: Point) -> bool {
        let reach = self.double_press_reach();
        let presses = &mut self.routing.drag_region_presses;
        if presses
            .unpaired
            .is_some_and(|first| !reach.reaches(first.at, at))
        {
            presses.forget();
        }
        presses.moved_out_of_reach(at, &reach) && self.begin_window_move()
    }

    fn begin_window_move(&self) -> bool {
        (self.root_values.value(&WINDOW).get())
            .is_some_and(|handle| handle.request(WindowRequest::BeginMove).is_ok())
    }

    fn intercepts_window_region_press(&mut self, at: Point, button: PointerButton) -> bool {
        let region = (self.routing.window_regions_at(at).next()).map(|(region, _)| region.id);
        let Some(index) = region.and_then(|id| self.tree_index.index_of(id)) else {
            return false;
        };
        InputEvent::pressed_by(button, at)
            .is_some_and(|input| self.intercepts_on_the_way_to(index, &input, InputKind::Pointer))
    }

    fn drag_region_is_topmost_at(&self, at: Point) -> bool {
        (self.routing.window_regions_at(at).next())
            .is_some_and(|(region, _)| region.region == WindowRegion::Drag)
    }

    fn double_press_reach(&self) -> DoublePressReach {
        DoublePressReach {
            time: self.root_values.value(&DOUBLE_PRESS).get(),
            distance: (self.root_values.value(&SLOP).get())
                .unwrap_or(CONVENTIONAL_DOUBLE_PRESS_DISTANCE),
        }
    }
}
