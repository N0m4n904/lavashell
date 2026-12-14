// SPDX-License-Identifier: GPL-3.0-only
use super::{CARD, Screen, assert_near, fill, group, leaf, premultiplied, rect, tree};
use crate::failure::{DrawFailure, DrawingFailure};
use crate::test_error::TestError;
use lavashell_core::gradient::{ColorStop, Gradient, GradientKind};
use lavashell_core::prelude::*;
use lavashell_core::scene::tree::GroupValues;
use lavashell_draw::LARGEST_PIXEL_COORDINATE;

fn stopless_fill() -> DrawCommand {
    let stopless = Gradient::new(
        GradientKind::Linear {
            from: Point::new(0.dp(), 0.dp()),
            to: Point::new(10.dp(), 0.dp()),
        },
        Vec::new(),
    );
    DrawCommand::Fill {
        shape: rect(2.0, 2.0, 10.0, 10.0).into(),
        brush: stopless.into(),
    }
}

#[test]
fn a_draw_left_out_of_a_frame_is_counted_by_its_kind_once_after_that_frame() -> Result<(), TestError>
{
    let mut screen = Screen::unscaled()?;
    screen.paint_all(&tree([leaf(1, None, vec![stopless_fill()])?])?)?;
    let refused = screen.painter.take_draw_failures();
    assert_eq!(refused.count(DrawFailure::GradientWithoutStops), 1);
    assert_eq!(refused.total(), 1);
    screen.paint_all(&tree([leaf(
        1,
        None,
        vec![fill(rect(2.0, 2.0, 10.0, 10.0), CARD)],
    )?])?)?;
    assert_eq!(screen.painter.take_draw_failures().total(), 0);
    Ok(())
}

#[test]
fn a_conical_gradient_with_a_negative_radius_is_counted_as_a_number_outside_its_bounds()
-> Result<(), TestError> {
    let negative_radius = Gradient::new(
        GradientKind::Conical {
            start: Point::new(4.dp(), 4.dp()),
            start_radius: Dp::new(-2.0),
            end: Point::new(10.dp(), 10.dp()),
            end_radius: 6.dp(),
        },
        [ColorStop::new(0.0, CARD), ColorStop::new(1.0, CARD)],
    );
    let mut screen = Screen::unscaled()?;
    screen.paint_all(&tree([leaf(
        1,
        None,
        vec![DrawCommand::Fill {
            shape: rect(2.0, 2.0, 10.0, 10.0).into(),
            brush: negative_radius.into(),
        }],
    )?])?)?;
    let refused = screen.painter.take_draw_failures();
    assert_eq!(
        refused.count(DrawFailure::Drawing(DrawingFailure::NumberOutsideItsBounds)),
        1
    );
    assert_eq!(refused.total(), 1);
    Ok(())
}

#[test]
fn a_leaf_past_the_shader_coordinate_bound_is_left_out_while_sibling_leaves_draw()
-> Result<(), TestError> {
    let beyond = f64::from(LARGEST_PIXEL_COORDINATE) + 5_000.0;
    let scene = tree([
        leaf(1, None, vec![fill(rect(2.0, 2.0, 10.0, 10.0), CARD)])?,
        group(
            2,
            GroupValues {
                transform: Affine::translate(Point::new(Dp::ZERO, Dp::new(-beyond))),
                ..GroupValues::default()
            },
        ),
        leaf(
            3,
            Some(2),
            vec![fill(rect(20.0, beyond + 2.0, 10.0, 10.0), CARD)],
        )?,
    ])?;
    let mut screen = Screen::unscaled()?;
    screen.paint_all(&scene)?;
    let refused = screen.painter.take_draw_failures();
    assert_eq!(refused.count(DrawFailure::NumberRange), 1);
    assert_eq!(refused.total(), 1);
    assert_near(screen.pixel(5, 5), premultiplied(CARD, 1.0)?);
    assert_near(screen.pixel(25, 5), premultiplied(Color::TRANSPARENT, 0.0)?);
    Ok(())
}
