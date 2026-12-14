// SPDX-License-Identifier: GPL-3.0-only
use super::{Screen, assert_near, premultiplied};
use crate::test_error::TestError;
use lavashell_core::prelude::*;
use lavashell_core::scroll::ScrollState;
use lavashell_core::view::frame_into;
use lavashell_draw::LARGEST_FRAMEBUFFER_PX;
use lavashell_test_fixtures::{NoText, WithoutFailures};

fn row_color(row: u32) -> Color {
    let red = ((row * 37) % 200) + 30;
    let green = ((row * 73) % 200) + 30;
    let blue = ((row * 109) % 200) + 30;
    Color::rgb((red << 16) | (green << 8) | blue)
}

#[test]
fn a_tall_scrolled_column_past_16384_px_renders_expected_row_pixels_at_screen_coordinates()
-> Result<(), TestError> {
    let row_height = 100.dp();
    let rows = 280_u32;
    let scroll = ScrollState::new(Axis::Vertical);
    let list = scroll.clone();
    let mut view = View::new(lavashell_test_fixtures::facts(), move |ui| {
        ui.scroll(
            list.clone(),
            Modifier::new().size(200.dp(), 400.dp()),
            move |ui| {
                for row in 0..rows {
                    ui.spacer(
                        200.dp(),
                        row_height,
                        Modifier::new().background(row_color(row)),
                    );
                }
            },
        );
    });
    let viewport = Viewport::new(Size::new(200.dp(), 400.dp()), Density::ONE);
    let mut builder = SceneBuilder::default();
    frame_into(&mut view, viewport, &mut NoText, &mut builder).without_failures()?;

    let deep_offset = f64::from(LARGEST_FRAMEBUFFER_PX) + 8_616.0;
    scroll.jump_to(Dp::new(deep_offset));
    frame_into(&mut view, viewport, &mut NoText, &mut builder).without_failures()?;

    let mut screen = Screen::new(200, 400, Affine::IDENTITY)?;
    let full = Some(Rect::new(Dp::ZERO, Dp::ZERO, 200.dp(), 400.dp()));
    screen.paint_snapshot(&builder.snapshot(), full)?;
    assert_eq!(screen.painter.take_draw_failures().total(), 0);
    for (band, expected_row) in [(50, 250), (150, 251), (250, 252), (350, 253)] {
        assert_near(
            screen.pixel(100, band),
            premultiplied(row_color(expected_row), 1.0)?,
        );
    }

    scroll.jump_to(Dp::new(deep_offset + 50.5));
    frame_into(&mut view, viewport, &mut NoText, &mut builder).without_failures()?;
    screen.paint_snapshot(&builder.snapshot(), full)?;
    assert_eq!(screen.painter.take_draw_failures().total(), 0);
    assert_near(screen.pixel(100, 20), premultiplied(row_color(250), 1.0)?);
    assert_near(screen.pixel(100, 80), premultiplied(row_color(251), 1.0)?);
    Ok(())
}
