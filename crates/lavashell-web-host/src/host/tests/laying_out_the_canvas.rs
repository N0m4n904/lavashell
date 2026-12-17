// SPDX-License-Identifier: GPL-3.0-only
use super::*;

#[test]
fn the_first_layout_adds_the_output_and_sizes_the_canvas() -> TestResult {
    let mut host = WebHost::new(OUTPUT, ShortcutModifier::Control);
    assert_eq!(
        seen(host.change_layout(layout(400.0, 300.0, 2.0))?),
        [
            Seen::Output(OutputEvent::Added(OUTPUT)),
            monitor(400.0, 300.0),
            Seen::Browser(BrowserCommand::ResizeCanvas(PixelSize::new(800, 600))),
        ]
    );
    assert_eq!(seen(host.change_layout(layout(400.0, 300.0, 2.0))?), []);
    Ok(())
}

#[test]
fn a_resize_updates_the_monitor_and_configures_the_shown_surface() -> TestResult {
    let mut hosting = Hosting::shown()?;
    let surface = hosting.surface;
    assert_eq!(
        seen(hosting.host.change_layout(layout(500.0, 300.0, 2.0))?),
        [
            monitor(500.0, 300.0),
            Seen::Browser(BrowserCommand::ResizeCanvas(PixelSize::new(1000, 600))),
            Seen::Surface(surface, SurfaceEvent::ScaleChanged(PixelScale::SQUARE)),
            configured(surface, 500.0, 300.0, Some(tiled_window())),
        ]
    );
    Ok(())
}

#[test]
fn a_new_device_pixel_ratio_changes_the_density_and_forgets_the_refresh() -> TestResult {
    let mut hosting = Hosting::shown()?;
    let surface = hosting.surface;
    assert_eq!(
        hosting.request(PlatformRequest::FrameDemand(surface, FrameDemand::Wanted))?,
        [Seen::Browser(BrowserCommand::RequestAnimationFrame)]
    );
    for millis in [0.0, 10.0, 20.0] {
        assert_eq!(
            seen(hosting.host.show_animation_frame(DomTimestamp(millis))).len(),
            2,
            "{millis}"
        );
    }
    assert_eq!(
        seen(hosting.host.show_animation_frame(DomTimestamp(30.0))).first(),
        Some(&Seen::Output(OutputEvent::Refresh(
            OUTPUT,
            Some(Duration::from_millis(10))
        )))
    );
    assert_eq!(
        seen(hosting.host.change_layout(layout(400.0, 300.0, 1.0))?),
        [
            Seen::Output(OutputEvent::Updated(
                OUTPUT,
                MonitorInfo {
                    name: None,
                    description: None,
                    size: Size::new(Dp::new(400.0), Dp::new(300.0)),
                    physical_size: None,
                }
            )),
            Seen::Output(OutputEvent::Refresh(OUTPUT, None)),
            Seen::Browser(BrowserCommand::ResizeCanvas(PixelSize::new(400, 300))),
            Seen::Surface(surface, SurfaceEvent::DensityChanged(density(1.0)?)),
            Seen::Surface(surface, SurfaceEvent::ScaleChanged(PixelScale::SQUARE)),
            configured(surface, 400.0, 300.0, Some(tiled_window())),
        ]
    );
    Ok(())
}

#[test]
fn an_unusable_layout_is_refused_and_keeps_the_last_one() -> TestResult {
    let mut hosting = Hosting::laid_out()?;
    let refused = hosting.host.change_layout(layout(400.0, 300.0, 0.0));
    assert!(matches!(
        refused,
        Err(WebHostError::Layout(UnusableLayout::DevicePixelRatio(_)))
    ));
    assert_eq!(
        seen(hosting.host.change_layout(layout(400.0, 300.0, 2.0))?),
        []
    );
    Ok(())
}
