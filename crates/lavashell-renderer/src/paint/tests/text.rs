// SPDX-License-Identifier: GPL-3.0-only
use super::*;
use crate::test_font::{probe_style_at, static_test_faces, test_font};
use crate::text::Shaper;
use lavashell_core::prelude::ColoredRange;
use lavashell_draw::{GlyphFaceId, PrimitiveShape};
use lavashell_test_fixtures::private_text;
use std::collections::BTreeSet;

const TEXT: &str = "HH";
const WRAPPABLE: &str = "HH HH";
const ONE_GLYPH_PER_LINE: &str = "H\nO\nI";

fn text(rect: Rect, style: &TextStyle<Dp>) -> DrawCommand {
    text_reading(TEXT, rect, style)
}

fn text_reading(value: &str, rect: Rect, style: &TextStyle<Dp>) -> DrawCommand {
    DrawCommand::Text {
        text: value.to_owned(),
        rect,
        style: style.clone().into(),
    }
}

fn painted_pixels(screen: &Screen) -> impl Iterator<Item = (u32, u32)> + '_ {
    let extent = screen.target.extent();
    (0..extent.height())
        .flat_map(move |y| (0..extent.width()).map(move |x| (x, y)))
        .filter(|&(x, y)| screen.pixel(x, y).alpha() > 0.0)
}

fn inside(area: Rect) -> impl Fn((u32, u32)) -> bool {
    move |(x, y)| {
        let [x, y] = [f64::from(x), f64::from(y)];
        x + 1.0 > area.x.get()
            && x < (area.x + area.width).get()
            && y + 1.0 > area.y.get()
            && y < (area.y + area.height).get()
    }
}

#[test]
fn a_text_paints_its_glyphs_in_its_colour_inside_the_box_it_measures() -> Result<(), TestError> {
    let fonts = test_font()?;
    let style = probe_style_at(Sp::new(32.0));
    let measured =
        Shaper::new(&fonts)?
            .surface(super::surface()?)
            .measure(TEXT, &style, Dp::INFINITY);
    let placed = rect(4.0, 6.0, 70.0, measured.height.get());
    let mut screen = Screen::showing_text(&fonts, 80, 60)?;
    screen.paint_all(&tree([leaf(1, None, vec![text(placed, &style)])?])?)?;
    let measured_box = Rect {
        width: measured.width,
        ..placed
    };
    assert!(painted_pixels(&screen).all(inside(measured_box)));
    let fully_covered = premultiplied(style.color, 1.0)?;
    assert!((screen.pixels().iter()).any(|&pixel| within_binary16_rounding(pixel, fully_covered)));
    Ok(())
}

#[test]
fn a_coloured_range_paints_its_glyphs_in_its_own_colour() -> Result<(), TestError> {
    let fonts = test_font()?;
    let red = Color::rgb(0x00ff_0000);
    let style = TextStyle {
        color: Color::WHITE,
        colored_ranges: vec![ColoredRange {
            range: 1..2,
            color: red,
        }],
        ..probe_style_at(Sp::new(32.0))
    };
    let mut screen = Screen::showing_text(&fonts, 80, 60)?;
    let line = text(rect(4.0, 6.0, 70.0, 48.0), &style);
    screen.paint_all(&tree([leaf(1, None, vec![line])?])?)?;
    let columns_in = |color: Color| -> Result<Vec<u32>, TestError> {
        let covered = premultiplied(color, 1.0)?;
        Ok(painted_pixels(&screen)
            .filter(|&(x, y)| within_binary16_rounding(screen.pixel(x, y), covered))
            .map(|(x, _)| x)
            .collect())
    };
    let (in_white, in_red) = (columns_in(Color::WHITE)?, columns_in(red)?);
    assert_ne!(in_white, []);
    assert_ne!(in_red, []);
    assert!(in_white.iter().max() < in_red.iter().min());
    Ok(())
}

#[test]
fn every_glyph_at_a_weight_between_two_static_faces_adds_the_coverage_of_both_by_their_shares()
-> Result<(), TestError> {
    let fonts = static_test_faces()?;
    let at = |weight: f64| -> Result<SceneTree, TestError> {
        let style = TextStyle {
            weight: FontWeight::try_new(weight)?,
            color: Color::WHITE,
            ..probe_style_at(Sp::new(24.0))
        };
        tree([leaf(
            1,
            None,
            vec![text_reading(
                ONE_GLYPH_PER_LINE,
                rect(2.0, 2.0, 76.0, 116.0),
                &style,
            )],
        )?])
    };
    let screen_width = 80;
    let painted = |scene: SceneTree| -> Result<Vec<WorkingPixel>, TestError> {
        let mut screen = Screen::showing_text(&fonts, screen_width, 120)?;
        screen.paint_all(&scene)?;
        Ok(screen.pixels().to_vec())
    };
    let (regular, bold, between) = (
        painted(at(400.0)?)?,
        painted(at(700.0)?)?,
        painted(at(550.0)?)?,
    );
    let halfway_between_the_faces = 0.5;
    let row_length = usize::try_from(screen_width)?;
    let mut rows_covered_by_both = BTreeSet::new();
    let pixels = regular.iter().zip(&bold).zip(&between).enumerate();
    for (index, ((regular, bold), between)) in pixels {
        let added = WorkingPixel::new([0, 1, 2, 3].map(|channel| {
            halfway_between_the_faces * (regular.channels()[channel] + bold.channels()[channel])
        }))?;
        let stored_three_times_in_binary16 = 3.0 * BINARY16_ROUNDING_BELOW_TWO;
        assert!(
            (between.channels().iter().zip(added.channels()))
                .all(|(between, added)| (between - added).abs() <= stored_three_times_in_binary16),
            "{between:?} != {added:?}"
        );
        if regular.alpha() >= 1.0 && bold.alpha() >= 1.0 {
            let _newly_covered_row = rows_covered_by_both.insert(index / row_length);
            assert!(between.alpha() >= 1.0, "{between:?}");
        }
    }
    let rows: Vec<usize> = rows_covered_by_both.into_iter().collect();
    let separate_bands = 1
        + (rows.windows(2))
            .filter(|pair| pair[1] > pair[0] + 1)
            .count();
    assert_eq!(separate_bands, ONE_GLYPH_PER_LINE.lines().count());
    Ok(())
}

#[test]
fn every_face_of_a_weight_between_two_static_faces_stays_inside_the_box_its_text_measures()
-> Result<(), TestError> {
    let fonts = static_test_faces()?;
    let closer_to_the_lighter_face = TextStyle {
        weight: FontWeight::try_new(450.0)?,
        ..probe_style_at(Sp::new(24.0))
    };
    let measured = Shaper::new(&fonts)?.surface(super::surface()?).measure(
        WRAPPABLE,
        &closer_to_the_lighter_face,
        Dp::INFINITY,
    );
    let placed = rect(2.0, 2.0, measured.width.get(), measured.height.get());
    let mut screen = Screen::showing_text(&fonts, 120, 60)?;
    screen.paint_all(&tree([leaf(
        1,
        None,
        vec![text_reading(WRAPPABLE, placed, &closer_to_the_lighter_face)],
    )?])?)?;
    assert!(painted_pixels(&screen).count() > 0);
    assert!(painted_pixels(&screen).all(inside(placed)));
    Ok(())
}

#[test]
fn private_text_paints_like_ordinary_text_of_its_value() -> Result<(), TestError> {
    let line = rect(2.0, 2.0, 76.0, 36.0);
    let at_weight = |weight: f64| -> Result<TextStyle<Dp>, TestError> {
        Ok(TextStyle {
            weight: FontWeight::try_new(weight)?,
            ..probe_style_at(Sp::new(24.0))
        })
    };
    for (fonts, style) in [
        (test_font()?, at_weight(400.0)?),
        (static_test_faces()?, at_weight(550.0)?),
    ] {
        let private = DrawCommand::PrivateText {
            text: private_text(TEXT, '*')?,
            rect: line,
            style: style.clone().into(),
        };
        let painted = |command: DrawCommand| -> Result<Screen, TestError> {
            let mut screen = Screen::showing_text(&fonts, 80, 40)?;
            screen.paint_all(&tree([leaf(1, None, vec![command])?])?)?;
            Ok(screen)
        };
        assert_eq!(
            painted(private)?.pixels(),
            painted(text(line, &style))?.pixels()
        );
    }
    Ok(())
}

fn glyphs_drawn(plan: &ExecutionPlan) -> Vec<(GlyphFaceId, u32)> {
    (plan.ops().iter())
        .filter_map(|op| match op.shape() {
            PrimitiveShape::Glyphs(glyphs) => Some(glyphs),
            PrimitiveShape::RoundedRect(_)
            | PrimitiveShape::Band { .. }
            | PrimitiveShape::Field(_)
            | PrimitiveShape::Path(_)
            | PrimitiveShape::Shadow { .. } => None,
        })
        .flat_map(|glyphs| glyphs.run().glyphs().iter())
        .map(|positioned| (positioned.glyph.face, positioned.glyph.glyph))
        .collect()
}

#[test]
fn a_colour_change_draws_the_glyphs_of_the_same_faces_again() -> Result<(), TestError> {
    let fonts = test_font()?;
    let line = rect(2.0, 2.0, 70.0, 30.0);
    let white = TextStyle {
        color: Color::WHITE,
        ..probe_style_at(Sp::new(20.0))
    };
    let red = TextStyle {
        color: Color::rgb(0x00ff_0000),
        ..white.clone()
    };
    let mut screen = Screen::showing_text(&fonts, 80, 40)?;
    screen.paint_all(&tree([leaf(1, None, vec![text(line, &white)])?])?)?;
    let in_white = glyphs_drawn(&screen.plan);
    screen.paint_all(&tree([leaf(1, None, vec![text(line, &red)])?])?)?;
    assert_ne!(in_white, []);
    assert_eq!(glyphs_drawn(&screen.plan), in_white);
    Ok(())
}

#[test]
fn a_partial_repaint_of_clipped_text_matches_a_full_repaint() -> Result<(), TestError> {
    let fonts = test_font()?;
    let style = probe_style_at(Sp::new(20.0));
    let scene = |x: f64| {
        tree([leaf(
            1,
            None,
            vec![
                DrawCommand::Save,
                DrawCommand::Clip {
                    rect: rect(4.0, 4.0, 50.0, 24.0),
                    corners: Corners::all(Dp::new(6.0)).into(),
                },
                text(rect(x, 2.0, 70.0, 30.0), &style),
                DrawCommand::Restore,
            ],
        )?])
    };
    let mut repainted = Screen::showing_text(&fonts, 80, 40)?;
    repainted.paint_all(&scene(2.0)?)?;
    repainted.paint(&scene(9.5)?, Some(rect(0.0, 0.0, 60.0, 34.0)))?;
    let mut fresh = Screen::showing_text(&fonts, 80, 40)?;
    fresh.paint_all(&scene(9.5)?)?;
    assert_eq!(repainted.pixels(), fresh.pixels());
    Ok(())
}

#[test]
fn text_keeps_the_same_glyph_face_id_after_multiple_packet_cache_hit_frames()
-> Result<(), TestError> {
    let fonts = test_font()?;
    let style = probe_style_at(Sp::new(20.0));
    let first_line = rect(2.0, 2.0, 70.0, 24.0);
    let second_line = rect(2.0, 28.0, 70.0, 24.0);
    let mut screen = Screen::showing_text(&fonts, 80, 60)?;
    let initial = tree([leaf(1, None, vec![text(first_line, &style)])?])?;
    screen.paint_all(&initial)?;
    let first_glyphs = glyphs_drawn(&screen.plan);
    assert_ne!(first_glyphs, []);
    let hits_before = screen.painter.render_stats().cache_hits;
    for _ in 0..4_u8 {
        screen.paint_all(&initial)?;
    }
    assert_eq!(screen.painter.render_stats().cache_hits, hits_before + 4);
    let expanded = tree([
        leaf(1, None, vec![text(first_line, &style)])?,
        leaf(2, None, vec![text(second_line, &style)])?,
    ])?;
    screen.paint_all(&expanded)?;
    let expected: Vec<_> = first_glyphs
        .iter()
        .copied()
        .chain(first_glyphs.iter().copied())
        .collect();
    assert_eq!(glyphs_drawn(&screen.plan), expected);
    Ok(())
}

#[test]
fn static_paragraphs_in_packet_cache_stay_shaped_while_an_animated_label_updates()
-> Result<(), TestError> {
    use crate::failure::DrawFailure;
    use crate::failure::recorded_counts::count_recorded;
    use lavashell_core::prelude::TextSpan;
    use lavashell_core::scene::tree::{Change, Content, Packet, SceneNodeId, SceneTree};

    let fonts = test_font()?;
    let counted_style = |label: &str, color: Color| TextStyle {
        color,
        spans: vec![TextSpan {
            range: 0..label.len() + 1,
            weight: None,
            italic: false,
            family: None,
            features: None,
        }],
        ..probe_style_at(Sp::new(14.0))
    };
    let line = rect(2.0, 2.0, 70.0, 20.0);
    let mut screen = Screen::showing_text(&fonts, 80, 40)?;
    let layouts =
        |screen: &Screen| count_recorded(&screen.painter.failures, DrawFailure::MisplacedTextSpan);

    let static_labels: Vec<String> = (0..100_u32).map(|i| format!("S{i}")).collect();
    let static_leaves = |color: Color| -> Result<Vec<Change>, TestError> {
        static_labels
            .iter()
            .enumerate()
            .map(|(index, label)| {
                let id = u64::try_from(index + 1)?;
                leaf(
                    id,
                    None,
                    vec![text_reading(label, line, &counted_style(label, color))],
                )
            })
            .collect()
    };

    let mut scene_nodes = static_leaves(Color::WHITE)?;
    scene_nodes.push(leaf(
        101,
        None,
        vec![text_reading("A0", line, &counted_style("A0", Color::WHITE))],
    )?);
    let mut scene = tree(scene_nodes)?;
    screen.paint_all(&scene)?;
    assert_eq!(layouts(&screen), 101);

    for frame in 1..=10_u32 {
        let label = format!("A{frame}");
        scene.apply_change(
            SceneTree::ROOT,
            Change::SetContent {
                id: SceneNodeId(101),
                content: Content::Packet(Packet::new(Arc::from([text_reading(
                    &label,
                    line,
                    &counted_style(&label, Color::WHITE),
                )]))?),
            },
        )?;
        screen.paint_all(&scene)?;
    }
    assert_eq!(layouts(&screen), 111);

    let recolored = tree(static_leaves(Color::rgb(0x00ff_0000))?)?;
    screen.paint_all(&recolored)?;
    assert_eq!(layouts(&screen), 111);

    let empty = tree([])?;
    drop(scene);
    drop(recolored);
    screen.paint_all(&empty)?;
    screen.paint_all(&empty)?;
    let recreated = tree([leaf(
        1,
        None,
        vec![text_reading(
            &static_labels[0],
            line,
            &counted_style(&static_labels[0], Color::WHITE),
        )],
    )?])?;
    screen.paint_all(&recreated)?;
    assert_eq!(layouts(&screen), 112);
    Ok(())
}
