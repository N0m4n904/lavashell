// SPDX-License-Identifier: GPL-3.0-only
use super::*;
use crate::geometry::Viewport;
use crate::local::LocalReport;
use crate::platform::{FONT_ROLES, FontRole, FontRoles, RoleFont};
use crate::scene::{FeatureTag, FontFeature, FontWeight, TextSpan};
use crate::units::SpExt;

const WINDOW: Viewport = Viewport::new(Size::new(Dp::new(300.0), Dp::new(100.0)), Density::ONE);

fn ledger_font() -> RoleFont {
    (RoleFont::new("ledger"))
        .weight(FontWeight::MEDIUM)
        .features([
            FontFeature::on(FeatureTag::TABULAR_FIGURES),
            FontFeature::off(FeatureTag::SLASHED_ZERO),
        ])
}

fn drawn_fonts(scene: &Scene) -> Vec<(String, RoleFont)> {
    (scene.drawn_texts().into_iter())
        .map(|(text, style)| (text, font_drawn_in(style)))
        .collect()
}

fn font_drawn_in(style: TextStyle<Dp>) -> RoleFont {
    RoleFont {
        family: style.family,
        weight: style.weight,
        features: style.features,
    }
}

fn font_of(text: &str, font: &RoleFont) -> (String, RoleFont) {
    (text.to_owned(), font.clone())
}

fn reading_body_and_precise_text() -> View {
    View::new(crate::platform::fixture::facts(), |ui| {
        ui.text("body", Modifier::new());
        let roles = ui.local(&FONT_ROLES);
        let style = ui.local(&TEXT_STYLE).role(&roles, FontRole::Precise);
        ui.provide(&TEXT_STYLE, style, |ui| ui.text("0123", Modifier::new()));
    })
}

#[test]
fn unstyled_text_reads_in_the_body_font_and_styled_text_in_the_font_of_its_role() -> TestResult {
    let mut view = reading_body_and_precise_text();
    let mut scene = Scene::default();
    advance_with(&mut scene, &mut view, WINDOW, &mut Metrics)?;
    let standard = FontRoles::default();
    assert_eq!(
        drawn_fonts(&scene),
        [
            font_of("body", standard.get(FontRole::Body)),
            font_of("0123", standard.get(FontRole::Precise)),
        ]
    );
    Ok(())
}

#[test]
fn reported_roles_restyle_open_text_and_withdrawn_roles_return_to_the_facts() -> TestResult {
    let mut view = reading_body_and_precise_text();
    let mut scene = Scene::default();
    advance_with(&mut scene, &mut view, WINDOW, &mut Metrics)?;
    let reported = (FontRoles::default())
        .with(
            FontRole::Body,
            &RoleFont::new("reading").weight(FontWeight::LIGHT),
        )
        .with(FontRole::Precise, &ledger_font());
    LocalReport::value(&FONT_ROLES, reported.clone()).provide_to(&view);
    assert!(view.needs_frame());
    advance_with(&mut scene, &mut view, WINDOW, &mut Metrics)?;
    assert_eq!(
        drawn_fonts(&scene),
        [
            font_of("body", reported.get(FontRole::Body)),
            font_of("0123", &ledger_font()),
        ]
    );
    LocalReport::withdrawn(&FONT_ROLES).provide_to(&view);
    advance_with(&mut scene, &mut view, WINDOW, &mut Metrics)?;
    let standard = FontRoles::default();
    assert_eq!(
        drawn_fonts(&scene),
        [
            font_of("body", standard.get(FontRole::Body)),
            font_of("0123", standard.get(FontRole::Precise)),
        ]
    );
    Ok(())
}

#[test]
fn the_default_text_style_follows_the_body_font_and_the_text_size_of_new_facts() -> TestResult {
    let mut view = View::new(crate::platform::fixture::facts(), |ui| {
        ui.text("body", Modifier::new());
    });
    let mut scene = Scene::default();
    advance_with(&mut scene, &mut view, WINDOW, &mut Metrics)?;
    let facts = PlatformFacts {
        text_size: 20.sp(),
        font_roles: FontRoles::default().with(FontRole::Body, &ledger_font()),
        ..crate::platform::fixture::facts()
    };
    view.provide_platform(facts);
    advance_with(&mut scene, &mut view, WINDOW, &mut Metrics)?;
    let drawn: Vec<_> = (scene.drawn_texts().into_iter())
        .map(|(_, style)| (style.size, font_drawn_in(style)))
        .collect();
    assert_eq!(drawn, [(Dp::new(20.0), ledger_font())]);
    Ok(())
}

#[test]
fn a_span_in_the_font_of_a_role_takes_its_family_weight_and_features() -> TestResult {
    let mut view = View::new(crate::platform::fixture::facts(), |ui| {
        let style = ui.local(&TEXT_STYLE);
        let ledger = TextStyle {
            spans: vec![TextSpan::in_font(4..8, &ledger_font())],
            ..style
        };
        ui.provide(&TEXT_STYLE, ledger, |ui| {
            ui.text("sum 1024", Modifier::new());
        });
    });
    let mut scene = Scene::default();
    advance_with(&mut scene, &mut view, WINDOW, &mut Metrics)?;
    let spans: Vec<_> = (scene.drawn_texts().into_iter())
        .flat_map(|(_, style)| style.spans)
        .map(|span| (span.range, span.family, span.weight, span.features))
        .collect();
    let ledger = ledger_font();
    assert_eq!(
        spans,
        [(
            4..8,
            Some(ledger.family),
            Some(ledger.weight),
            Some(ledger.features)
        )]
    );
    Ok(())
}

#[test]
fn text_spans_set_by_a_modifier_reach_the_drawn_style() -> TestResult {
    let mut view = View::new(crate::platform::fixture::facts(), |ui| {
        let bold = vec![TextSpan::weighted(4..8, FontWeight::BOLD)];
        ui.text("sum 1024", Modifier::new().text_spans(bold));
    });
    let mut scene = Scene::default();
    advance_with(&mut scene, &mut view, WINDOW, &mut Metrics)?;
    let spans: Vec<_> = (scene.drawn_texts().into_iter())
        .flat_map(|(_, style)| style.spans)
        .collect();
    assert_eq!(spans, [TextSpan::weighted(4..8, FontWeight::BOLD)]);
    Ok(())
}
