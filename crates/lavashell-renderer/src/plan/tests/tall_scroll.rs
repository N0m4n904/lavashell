// SPDX-License-Identifier: GPL-3.0-only
use super::*;
use lavashell_core::geometry::{Size, Viewport};
use lavashell_core::platform::PlatformFacts;
use lavashell_core::prelude::{Dp, DpExt, Modifier};
use lavashell_core::scene::SceneBuilder;
use lavashell_core::scroll::ScrollState;
use lavashell_core::units::Density;
use lavashell_core::view::{View, frame_into};
use lavashell_draw::{LARGEST_FRAMEBUFFER_PX, PixelRect};
use lavashell_test_fixtures::{NoText, WithoutFailures};

#[test]
fn a_scrollable_column_taller_than_16384_device_pixels_plans_cleanly_past_the_limit()
-> Result<(), TestError> {
    let row_height = 100.dp();
    let rows = 280_u32;
    let scroll = ScrollState::new(Axis::Vertical);
    let list = scroll.clone();
    let mut view = View::new(PlatformFacts::default(), move |ui| {
        ui.scroll(
            list.clone(),
            Modifier::new().size(200.dp(), 400.dp()),
            move |ui| {
                for row in 0..rows {
                    let shade = (row % 200) << 16;
                    let fill = Color::rgb(shade | 0x0000_78c8);
                    ui.spacer(200.dp(), row_height, Modifier::new().background(fill));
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

    let mut painter = test_painter()?;
    let surface = lavashell_test_fixtures::issued_surface_id(77)?;
    let extent = PixelExtent::new(200, 400)?;
    let mut plan = ExecutionPlan::empty(extent);
    let streams = StreamFrames::default();
    painter.paint_surface(
        SurfaceFrame {
            surface,
            tree: builder.snapshot().at(Duration::ZERO),
            extent,
            dp_to_output: Affine::IDENTITY,
            damage: Some(Rect::new(Dp::ZERO, Dp::ZERO, 200.dp(), 400.dp())),
            clear: Color::TRANSPARENT,
            outline: None,
            scene: None,
            streams: &streams,
            sequence: 1,
        },
        &mut plan,
    )?;
    assert_eq!(painter.take_draw_failures().total(), 0);
    assert_ne!(plan.ops(), []);
    assert!(
        plan.ops()
            .iter()
            .any(|op| op.placement().offset() == [0, -25_000])
    );
    let visible = PixelRect::from_extent(extent);
    for op in plan.ops() {
        let placed = op.placement().device_rect(op.bounds());
        assert!(placed.overlaps(visible));
    }
    Ok(())
}
