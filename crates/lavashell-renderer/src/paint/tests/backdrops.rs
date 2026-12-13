// SPDX-License-Identifier: GPL-3.0-only
mod tint_fusion;

use super::{
    BINARY16_ROUNDING_BELOW_TWO, Screen, assert_near, drawn_commands, leaf, premultiplied,
    register_glass, tree,
};
use crate::test_error::TestError;
use crate::test_surfaces::{EFFECT_STRIPES, EFFECT_SURFACE};
use lavashell_core::prelude::*;
use lavashell_core::scene::tree::{GroupValues, Node, SceneTree};
use lavashell_core::units::{NonNegative, NonNegativeDp};
use lavashell_draw::WorkingPixel;
use lavashell_test_fixtures::insert;

const RED: Color = Color::rgb(0x00ff_0000);
const BLACK: Color = Color::rgb(0);
const STRIPES_LEFT_BY_A_BLUR_OVER_FIVE_TIMES_THEIR_WIDTH: f64 = 0.025;
const CHANGED_BY_A_BLUR_OF_THE_STRIPES: f64 = 20.0 / 255.0;

#[derive(Clone, Copy, Debug)]
struct Placement {
    to_output: Affine,
    to_local: Affine,
}

fn screen(to_output: Affine) -> Result<Screen, TestError> {
    let size = EFFECT_SURFACE.pixel_size();
    Screen::registered(size.width, size.height, to_output, |registered| {
        register_glass(registered);
        Ok(())
    })
}

fn drawn(paint: impl Fn(&mut Drawing<'_>) + 'static) -> Result<Screen, TestError> {
    screen(Affine::IDENTITY)?.drawn(paint)
}

fn painted(scene: &SceneTree) -> Result<Screen, TestError> {
    let mut screen = screen(Affine::IDENTITY)?;
    screen.paint_all(scene)?;
    Ok(screen)
}

fn stripes(d: &mut Drawing<'_>) {
    EFFECT_STRIPES.fill_stripes(d, [Color::WHITE, BLACK]);
}

fn card() -> RoundedRect {
    RoundedRect::new(
        Rect::new(8.dp(), 6.dp(), 80.dp(), 36.dp()),
        Corners::all(10.dp()),
    )
}

fn lens() -> RoundedRect {
    RoundedRect::new(
        Rect::new(30.dp(), 14.dp(), 20.dp(), 20.dp()),
        Corners::all(Dp::INFINITY),
    )
}

fn panel() -> Rect {
    Rect::new(16.dp(), 4.dp(), 64.dp(), 40.dp())
}

fn red_channel(screen: &Screen, x: u32, y: u32) -> f64 {
    screen.pixel(x, y).channels()[0]
}

fn largest_channel_change(seen: WorkingPixel, before: WorkingPixel) -> f64 {
    (seen.channels().into_iter())
        .zip(before.channels())
        .map(|(seen, before)| (seen - before).abs())
        .fold(0.0, f64::max)
}

fn placements() -> [Placement; 3] {
    let center = EFFECT_SURFACE.center();
    let about_center = |turn: f64| {
        Affine::translate(center)
            .then(Affine::rotate(turn))
            .then(Affine::translate(Point::new(-center.x, -center.y)))
    };
    let turn = 6.0_f64.to_radians();
    [
        Placement {
            to_output: Affine::IDENTITY,
            to_local: Affine::IDENTITY,
        },
        Placement {
            to_output: Affine::scale(1.25, 1.25),
            to_local: Affine::scale(0.8, 0.8),
        },
        Placement {
            to_output: about_center(turn),
            to_local: about_center(-turn),
        },
    ]
}

fn assert_lens_sharp(
    seen: &Screen,
    stripes: &Screen,
    placement: Placement,
    label: &str,
) -> Result<(), TestError> {
    let size = EFFECT_SURFACE.pixel_size();
    let one_stripe = [
        premultiplied(Color::WHITE, 1.0)?,
        premultiplied(BLACK, 1.0)?,
    ];
    for y in 0..size.height {
        for x in 0..size.width {
            let center = Point::new(Dp::new(f64::from(x) + 0.5), Dp::new(f64::from(y) + 0.5));
            let local = placement.to_local.map_point(center);
            let in_the_lens = lens().outset(Dp::new(-1.0)).contains(local);
            let off_the_card = !card().outset(Dp::new(1.0)).contains(local);
            let (seen, before) = (seen.pixel(x, y), stripes.pixel(x, y));
            let on_the_card_over_one_stripe = card().outset(Dp::new(-1.0)).contains(local)
                && !lens().outset(Dp::new(1.0)).contains(local)
                && one_stripe.contains(&before);
            if in_the_lens || off_the_card {
                assert_eq!(seen, before, "{label}: changed at {x}, {y}");
            } else if on_the_card_over_one_stripe {
                let change = largest_channel_change(seen, before);
                assert!(
                    change > CHANGED_BY_A_BLUR_OF_THE_STRIPES,
                    "{label}: sharp at {x}, {y}"
                );
            }
        }
    }
    Ok(())
}

#[test]
fn every_blurring_effect_leaves_the_lens_sharp() -> Result<(), TestError> {
    let glass = Glass {
        refraction: NonNegativeDp::try_new(Dp::new(2.0))?,
        dispersion: NonNegativeDp::try_new(Dp::new(0.5))?,
        rim: NonNegative::try_new(0.2)?,
    };
    let effects = [
        Backdrop::blur(Dp::new(8.0))?,
        Backdrop::glass(Dp::new(8.0), glass)?,
    ];
    for placement in placements() {
        let stripes_alone = screen(placement.to_output)?.drawn(stripes)?;
        for effect in effects {
            let seen = screen(placement.to_output)?.drawn(move |d| {
                stripes(d);
                d.backdrop(card().minus(lens()), effect);
            })?;
            let label = format!("{effect:?} in {placement:?}");
            assert_lens_sharp(&seen, &stripes_alone, placement, &label)?;
        }
    }
    Ok(())
}

#[test]
fn a_frosted_and_dimmed_card_shows_the_lens_sharp() -> Result<(), TestError> {
    let blur = Backdrop::blur(Dp::new(8.0))?;
    let stripes_alone = drawn(stripes)?;
    let seen = drawn(move |d| {
        stripes(d);
        d.backdrop(card().minus(lens()), blur);
        d.fill(card().minus(lens()), BLACK.with_alpha(0.3));
    })?;
    assert_lens_sharp(&seen, &stripes_alone, placements()[0], "frost and dim")
}

#[test]
fn a_backdrop_scaled_inside_its_leaf_blurs_as_wide_as_one_scaled_by_its_placement()
-> Result<(), TestError> {
    let blur = Backdrop::blur(Dp::new(3.0))?;
    let half_size = move |d: &mut Drawing<'_>| {
        EFFECT_STRIPES.fill_stripes(d, [Color::WHITE, BLACK]);
        d.backdrop(card(), blur);
    };
    let doubled = Affine::scale(2.0, 2.0);
    let size = EFFECT_SURFACE.pixel_size();
    let placed = Screen::new(size.width * 2, size.height * 2, doubled)?.drawn(half_size)?;
    let scaled_inside = Screen::new(size.width * 2, size.height * 2, Affine::IDENTITY)?
        .drawn(move |d| d.transformed(doubled, half_size))?;
    let differing = (placed.pixels().iter())
        .zip(scaled_inside.pixels())
        .filter(|(placed, scaled)| {
            largest_channel_change(**placed, **scaled) > BINARY16_ROUNDING_BELOW_TWO
        })
        .count();
    assert_eq!(differing, 0);
    Ok(())
}

#[test]
fn backdrops_on_other_shapes_blur_inside_the_shape() -> Result<(), TestError> {
    let glass = Backdrop::glass(
        5.dp(),
        Glass {
            refraction: NonNegativeDp::try_new(Dp::new(12.0))?,
            dispersion: NonNegativeDp::try_new(Dp::new(0.7))?,
            rim: NonNegative::try_new(0.14)?,
        },
    )?;
    let one_round_corner = RoundedRect::new(panel(), Corners::new(20.dp(), 0.dp(), 0.dp(), 0.dp()));
    let screen = drawn(move |d| {
        stripes(d);
        d.material(
            one_round_corner,
            &Material::new(Color::TRANSPARENT).backdrop(glass),
        );
    })?;
    assert_near(screen.pixel(17, 5), premultiplied(Color::WHITE, 1.0)?);
    for (x, y) in [(35, 24), (77, 24), (78, 5)] {
        let blurred = red_channel(&screen, x, y);
        assert!(
            (blurred - 0.5).abs() < STRIPES_LEFT_BY_A_BLUR_OVER_FIVE_TIMES_THEIR_WIDTH,
            "{x}, {y}: {blurred}"
        );
    }
    Ok(())
}

fn stripes_under_a_blurred_layer(
    opacity: f64,
    stripes_alpha: f64,
) -> Result<Vec<DrawCommand>, TestError> {
    let blur = Backdrop::blur(Dp::new(5.0))?;
    let mut commands = drawn_commands(EFFECT_SURFACE.size(), move |d| {
        EFFECT_STRIPES.fill_stripes(
            d,
            [Color::WHITE, BLACK].map(|color| color.with_alpha(stripes_alpha)),
        );
    })?;
    commands.extend([
        DrawCommand::OpacityLayer {
            alpha: opacity,
            bounds: Rect::new(12.dp(), 0.dp(), 72.dp(), EFFECT_SURFACE.size().height),
        },
        DrawCommand::Backdrop {
            shape: Shape::rounded(panel(), 8.dp()),
            effect: blur,
        },
        DrawCommand::Fill {
            shape: Rect::new(40.dp(), 20.dp(), 4.dp(), 4.dp()).into(),
            brush: RED.into(),
        },
        DrawCommand::Restore,
    ]);
    Ok(commands)
}

#[test]
fn a_backdrop_in_an_opacity_layer_blurs_what_lies_below_and_composites_over_it()
-> Result<(), TestError> {
    for stripes_alpha in [1.0, 0.25] {
        for opacity in [0.1, 0.5, 0.9, 1.0] {
            let commands = stripes_under_a_blurred_layer(opacity, stripes_alpha)?;
            let screen = painted(&tree([leaf(1, None, commands)?])?)?;
            let label = format!("opacity {opacity}, stripes {stripes_alpha}");
            let over_a_black_stripe = screen.pixel(38, 12);
            let blurred_in_the_layer = opacity * stripes_alpha * 0.5;
            assert!(
                (over_a_black_stripe.channels()[0] - blurred_in_the_layer).abs()
                    < STRIPES_LEFT_BY_A_BLUR_OVER_FIVE_TIMES_THEIR_WIDTH,
                "{label}: {over_a_black_stripe:?}"
            );
            let alpha_of_what_lies_below = stripes_alpha;
            assert!(
                (over_a_black_stripe.alpha() - alpha_of_what_lies_below).abs()
                    <= BINARY16_ROUNDING_BELOW_TWO,
                "{label}: {over_a_black_stripe:?}"
            );
            let white_below = premultiplied(Color::WHITE, stripes_alpha * (1.0 - opacity))?;
            assert_near(
                screen.pixel(41, 21),
                premultiplied(RED, opacity)? + white_below,
            );
            assert_near(
                screen.pixel(2, 24),
                premultiplied(Color::WHITE, stripes_alpha)?,
            );
            assert_near(screen.pixel(6, 24), premultiplied(BLACK, stripes_alpha)?);
        }
    }
    Ok(())
}

#[test]
fn nested_fading_groups_preserve_hdr_and_blur_samples_outside_the_panel() -> Result<(), TestError> {
    let (headroom, stripes_alpha) = (3.0, 0.25);
    let bright = Color::linear([headroom; 3], stripes_alpha, Gamut::Srgb);
    let below = drawn_commands(EFFECT_SURFACE.size(), move |d| {
        EFFECT_STRIPES.fill_stripes(d, [bright, BLACK.with_alpha(stripes_alpha)]);
    })?;
    let inside = vec![
        DrawCommand::Opacity(0.5),
        DrawCommand::Backdrop {
            shape: Shape::rounded(panel(), 10.dp()),
            effect: Backdrop::blur(Dp::new(9.0))?,
        },
        DrawCommand::Restore,
    ];
    let faded = |opacity: f64| -> Result<Screen, TestError> {
        let group = GroupValues {
            opacity,
            ..GroupValues::default()
        };
        painted(&tree([
            leaf(1, None, below.clone())?,
            insert(2, None, 1, Node::Group(group.into())),
            leaf(3, Some(2), inside.clone())?,
        ])?)
    };
    let (parent, whole, half) = (faded(0.0)?, faded(1.0)?, faded(0.5)?);
    for (x, y) in [(16, 24), (38, 12), (17, 5), (2, 24)] {
        let midpoint = parent.pixel(x, y).lerp(whole.pixel(x, y), 0.5);
        assert_near(half.pixel(x, y), midpoint);
    }
    assert_near(half.pixel(2, 24), premultiplied(bright, 1.0)?);
    let shown = headroom * stripes_alpha;
    let stripes_on_both_sides_of_the_edge = shown / 2.0;
    let at_the_edge = 0.5 * stripes_on_both_sides_of_the_edge + 0.5 * shown;
    assert!(
        (red_channel(&whole, 16, 24) - at_the_edge).abs()
            < STRIPES_LEFT_BY_A_BLUR_OVER_FIVE_TIMES_THEIR_WIDTH,
        "blur halo lost the samples beside the panel: {}",
        red_channel(&whole, 16, 24)
    );
    Ok(())
}

#[test]
fn a_backdrop_layer_fading_in_over_translucent_content_meets_the_unfaded_layer()
-> Result<(), TestError> {
    let (nearly_whole, stripes_alpha) = (0.999, 0.25);
    let shown = |opacity: f64| -> Result<Screen, TestError> {
        let commands = stripes_under_a_blurred_layer(opacity, stripes_alpha)?;
        painted(&tree([leaf(1, None, commands)?])?)
    };
    let (nearly, whole) = (shown(nearly_whole)?, shown(1.0)?);
    let size = EFFECT_SURFACE.pixel_size();
    let largest_step_of_a_unit_channel = 1.0 - nearly_whole;
    for y in 0..size.height {
        for x in 0..size.width {
            let change = largest_channel_change(nearly.pixel(x, y), whole.pixel(x, y));
            assert!(
                change <= largest_step_of_a_unit_channel + BINARY16_ROUNDING_BELOW_TWO,
                "jump at {x}, {y}: {change}"
            );
        }
    }
    Ok(())
}
