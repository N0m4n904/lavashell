// SPDX-License-Identifier: GPL-3.0-only
use super::shielded::Shield;
use super::*;
use crate::local::LocalReport;
use crate::platform::DOUBLE_PRESS;
use crate::ui::PointerButton;
use crate::view::press_window_region;
use crate::window::{
    DragRegionPress, ResizeEdge, WindowCapabilities, WindowControl, WindowGrab, WindowRegion,
    WindowRegionPress, WindowRequest, WindowRequestQueue, WindowState,
};
use lavashell_enum_values::FlagSet;
use std::time::Duration;

const PAIRED_WITHIN: Duration = Duration::from_millis(400);
const HELD: Option<WindowRegionPress> = Some(WindowRegionPress::HeldForMove);
const RESIZES_LEFT: Option<WindowRegionPress> = Some(WindowRegionPress::Grab(WindowGrab::Resize(
    ResizeEdge::Left,
)));
const INTERCEPTED: Option<WindowRegionPress> = Some(WindowRegionPress::Intercepted);

struct Framed {
    view: View,
    heard: State<Vec<Heard>>,
    shield: State<Shield>,
    requests: WindowRequestQueue,
    time: Duration,
}

impl Framed {
    fn composed(
        root: impl Fn(&State<Vec<Heard>>) -> InputPropagation + 'static,
    ) -> Result<Self, TestError> {
        let (heard, shield) = (State::new(Vec::new()), State::new(Shield::Open));
        let (hearing, shielding) = (heard.clone(), shield.clone());
        let mut view = View::new(crate::platform::fixture::facts(), move |ui| {
            let filled = || Modifier::new().fill_max_width().fill_max_height();
            let root = filled().input_propagation(root(&hearing));
            let container = filled().input_propagation(shielding.get().propagation());
            let frame = (filled().padding(8.dp())).window_region(WindowRegion::Frame);
            let bar = Modifier::new().tag("bar").window_region(WindowRegion::Drag);
            ui.layout(Axis::Vertical, root, |ui| {
                ui.layout(Axis::Vertical, container, |ui| {
                    ui.layout(Axis::Vertical, frame, |ui| {
                        ui.spacer(200.dp(), 40.dp(), bar);
                    });
                });
            });
        });
        LocalReport::value(&DOUBLE_PRESS, PAIRED_WITHIN).provide_to(&view);
        let maximizes = Some(WindowControl::Maximize);
        LocalReport::value(DragRegionPress::DoublePress.control(), maximizes).provide_to(&view);
        let requests = WindowRequestQueue::default();
        let window = WindowState {
            capabilities: WindowCapabilities::all(),
            ..WindowState::default()
        };
        view.provide_window(requests.handle(window, None));
        advance(&mut Scene::default(), &mut view, WINDOW_SIZE, 0)?;
        Ok(Self {
            view,
            heard,
            shield,
            requests,
            time: Duration::from_secs(1),
        })
    }

    fn press_after(&mut self, wait: Duration, at: Point) -> Option<WindowRegionPress> {
        self.time += wait;
        press_window_region(
            &mut self.view,
            at,
            PointerButton::Primary,
            InputTime(self.time),
        )
    }

    fn press_bar_and_margin(&mut self) -> Result<[Option<WindowRegionPress>; 2], TestError> {
        let bar = self.view.tagged_center(&"bar")?;
        let margin = Point::new(2.dp(), 150.dp());
        Ok([
            self.press_after(PAIRED_WITHIN * 2, bar),
            self.press_after(PAIRED_WITHIN * 2, margin),
        ])
    }

    fn shield(&mut self, shield: Shield) -> TestResult {
        self.shield.set(shield);
        advance(&mut Scene::default(), &mut self.view, WINDOW_SIZE, 0)
    }
}

#[test]
fn window_regions_beneath_a_node_stopping_or_blocking_the_pointer_neither_move_nor_resize()
-> TestResult {
    let mut framed = Framed::composed(passing)?;
    assert_eq!(framed.press_bar_and_margin()?, [HELD, RESIZES_LEFT]);
    for shield in [Shield::Stopped, Shield::Blocking(InputKind::Pointer)] {
        framed.shield(shield)?;
        assert_eq!(framed.press_bar_and_margin()?, [None, None], "{shield:?}");
    }
    framed.shield(Shield::Blocking(InputKind::Touch))?;
    assert_eq!(framed.press_bar_and_margin()?, [HELD, RESIZES_LEFT]);
    assert_eq!(framed.requests.take(), []);
    Ok(())
}

#[test]
fn a_root_intercept_sees_a_press_on_a_window_region_and_may_claim_it() -> TestResult {
    let claiming = State::new(true);
    let claims = claiming.clone();
    let mut framed = Framed::composed(move |heard| {
        let (heard, claims) = (heard.clone(), claims.clone());
        InputPropagation::Pass(InputFilter::default().intercept(move |input| {
            heard.update(|heard| heard.push(Heard::Intercepted("root", seen(input))));
            claims.get()
        }))
    })?;
    let bar = framed.view.tagged_center(&"bar")?;
    let intercepted = [Heard::Intercepted("root", Seen::Press)];
    assert_eq!(framed.press_after(PAIRED_WITHIN * 2, bar), INTERCEPTED);
    assert_eq!(framed.heard.get(), intercepted);
    claiming.set(false);
    framed.heard.set(Vec::new());
    assert_eq!(framed.press_after(PAIRED_WITHIN / 4, bar), HELD);
    assert_eq!(framed.heard.get(), intercepted);
    assert_eq!(framed.requests.take(), []);
    let paired = framed.press_after(PAIRED_WITHIN / 4, bar);
    assert_eq!(paired, Some(WindowRegionPress::Requested));
    assert_eq!(framed.requests.take(), [WindowRequest::SetMaximized(true)]);
    Ok(())
}
