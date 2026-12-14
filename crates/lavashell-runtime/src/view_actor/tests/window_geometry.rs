// SPDX-License-Identifier: GPL-3.0-only
use super::*;
use lavashell_core::FlagSet;
use lavashell_core::geometry::{Axis, Insets, Rect};
use lavashell_core::prelude::Modifier;
use lavashell_core::surface::{SurfaceChange, SurfaceField};
use lavashell_core::ui::Ui;
use lavashell_core::units::Dp;
use lavashell_core::window::{
    Edge, Edges, WINDOW as WINDOW_STATE, WindowCapabilities, WindowRegion, WindowState,
};
use lavashell_platform::SurfaceEvent;

const MARGIN: Dp = Dp::new(8.0);

type ComposedSize = Rc<Cell<Option<Size>>>;

fn start_framed_by(
    frame: impl Fn(&mut Ui) -> Modifier + 'static,
) -> Result<(Views, ComposedSize), TestError> {
    let composed = ComposedSize::default();
    let recorded = Rc::clone(&composed);
    let view = View::new(lavashell_test_fixtures::facts(), move |ui| {
        recorded.set(Some(ui.viewport().size));
        let frame = frame(ui).window_region(WindowRegion::Frame);
        ui.layout(Axis::Vertical, frame, |_| {});
    });
    let window = Window::new("framed", "test.app").size(100.dp(), 100.dp());
    let setup = runtime_setup(vec![SurfaceSetup::Window(window, Box::new(view))]);
    let views = Views::start(setup, Capability::ALL, host([]))?;
    Ok((views, composed))
}

fn margin_on_free_edges(ui: &mut Ui) -> Modifier {
    let free =
        (ui.local(&WINDOW_STATE)).map_or(Edges::default(), |window| window.state().free_edges());
    let band = |edge| {
        if free.contains(edge) {
            MARGIN
        } else {
            Dp::ZERO
        }
    };
    Modifier::new()
        .fill_max_width()
        .fill_max_height()
        .insets(Insets {
            top: band(Edge::Top),
            right: band(Edge::Right),
            bottom: band(Edge::Bottom),
            left: band(Edge::Left),
        })
}

fn floating() -> WindowState {
    WindowState {
        capabilities: WindowCapabilities::all(),
        ..WindowState::default()
    }
}

fn configured(size: Size, window: Option<WindowState>) -> Result<PlatformEvent, IdsExhausted> {
    Ok(PlatformEvent::Surface(
        window_surface()?,
        SurfaceEvent::Configured {
            width: Some(size.width),
            height: Some(size.height),
            token: None,
            window,
        },
    ))
}

fn compose_frame(
    views: &mut Views,
    composed: &ComposedSize,
    sequence: u64,
) -> Result<(Option<SurfaceChange>, Option<Size>), TestError> {
    compose_until_built(views, sequence)?;
    let surface = window_surface()?;
    let built = views.actor.built_surface(surface);
    let records = views.actor.surfaces.records();
    let viewport = (records.open_viewport(surface)).map(|viewport| viewport.size);
    assert_eq!(composed.get(), viewport);
    let geometry = built.state.get(SurfaceField::WindowGeometry).cloned();
    Ok((geometry, viewport))
}

fn invalidate_window(views: &mut Views) -> TestResult {
    let records = views.actor.surfaces.records_mut();
    let view = (records.open_view_mut(window_surface()?))
        .ok_or(TestError::Missing("the view of the window"))?;
    view.invalidate();
    Ok(())
}

fn around(window: Size, margins: Insets) -> Size {
    Size::new(
        window.width + margins.left + margins.right,
        window.height + margins.top + margins.bottom,
    )
}

#[test]
fn a_floating_window_is_sized_around_the_configured_window_and_its_geometry_leaves_out_the_margin()
-> TestResult {
    let (mut views, composed) = start_framed_by(margin_on_free_edges)?;
    let window = Size::new(200.dp(), 100.dp());
    views.play([configured(window, Some(floating()))?])?;
    let inside_margin = Rect::new(MARGIN, MARGIN, window.width, window.height);
    let grown = Some(around(window, Insets::all(MARGIN)));
    assert_eq!(
        compose_frame(&mut views, &composed, 1)?,
        (Some(SurfaceChange::WindowGeometry(inside_margin)), grown)
    );
    Ok(())
}

#[test]
fn each_window_state_sizes_the_surface_around_the_configured_window_in_the_frame_after_it()
-> TestResult {
    let (mut views, composed) = start_framed_by(margin_on_free_edges)?;
    let window = Size::new(200.dp(), 100.dp());
    let output = Size::new(300.dp(), 200.dp());
    let maximized = WindowState {
        maximized: true,
        ..floating()
    };
    let fullscreen = WindowState {
        fullscreen: true,
        ..floating()
    };
    let tiled_left = WindowState {
        tiled: Edges::new([Edge::Left]),
        ..floating()
    };
    let all_but_left = Insets {
        left: Dp::ZERO,
        ..Insets::all(MARGIN)
    };
    let steps = [
        (window, floating(), Insets::all(MARGIN)),
        (output, maximized, Insets::default()),
        (window, tiled_left, all_but_left),
        (output, fullscreen, Insets::default()),
        (window, floating(), Insets::all(MARGIN)),
    ];
    for (sequence, (size, state, margins)) in (1..).zip(steps) {
        views.play([configured(size, Some(state))?])?;
        let bounds = Rect::new(margins.left, margins.top, size.width, size.height);
        assert_eq!(
            compose_frame(&mut views, &composed, sequence)?,
            (
                Some(SurfaceChange::WindowGeometry(bounds)),
                Some(around(size, margins))
            )
        );
    }
    Ok(())
}

#[test]
fn a_frame_that_keeps_its_size_on_a_grown_surface_leaves_the_surface_at_the_configured_size()
-> TestResult {
    let (mut views, composed) = start_framed_by(|_| Modifier::new().size(40.dp(), 30.dp()))?;
    let window = Size::new(100.dp(), 50.dp());
    views.play([configured(window, Some(floating()))?])?;
    let frame = Rect::new(Dp::ZERO, Dp::ZERO, 40.dp(), 30.dp());
    for sequence in 1..=3 {
        invalidate_window(&mut views)?;
        assert_eq!(
            compose_frame(&mut views, &composed, sequence)?,
            (Some(SurfaceChange::WindowGeometry(frame)), Some(window))
        );
    }
    Ok(())
}

#[test]
fn a_margin_that_vanishes_on_the_grown_surface_leaves_the_surface_at_the_configured_size()
-> TestResult {
    let (mut views, composed) = start_framed_by(|ui| {
        let width = ui.viewport().size.width;
        let margin = if width < 110.dp() { MARGIN } else { Dp::ZERO };
        Modifier::new()
            .fill_max_width()
            .fill_max_height()
            .padding(margin)
    })?;
    let window = Size::new(100.dp(), 50.dp());
    views.play([configured(window, Some(floating()))?])?;
    let inside_margin = Rect::new(MARGIN, MARGIN, 84.dp(), 34.dp());
    for sequence in 1..=3 {
        invalidate_window(&mut views)?;
        assert_eq!(
            compose_frame(&mut views, &composed, sequence)?,
            (
                Some(SurfaceChange::WindowGeometry(inside_margin)),
                Some(window)
            )
        );
    }
    Ok(())
}

#[test]
fn a_surface_configured_without_a_window_state_has_no_window_geometry() -> TestResult {
    let (mut views, composed) = start_framed_by(margin_on_free_edges)?;
    let size = Size::new(200.dp(), 100.dp());
    views.play([configured(size, None)?])?;
    assert_eq!(compose_frame(&mut views, &composed, 1)?, (None, Some(size)));
    Ok(())
}
