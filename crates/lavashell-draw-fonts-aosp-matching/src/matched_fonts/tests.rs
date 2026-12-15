// SPDX-License-Identifier: GPL-3.0-only
use super::*;
use crate::font_matcher::{MatchedRun, NamedWeight};
use lavashell_draw_fonts::{AxisSetting, AxisTag, FaceWeight};
use std::borrow::Cow;
use std::ffi::CStr;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};

const SANS: &str = "/system/fonts/Sans";
const SERIF: &str = "/system/fonts/Serif-Regular.ttc";
const SERIF_ITALIC: &str = "/system/fonts/Serif-Italic.ttc";
const SERIF_BOLD: &str = "/system/fonts/Serif-Bold.ttc";
const SERIF_BOLD_ITALIC: &str = "/system/fonts/Serif-BoldItalic.ttc";
const SERIF_COLLECTION_INDEX: u16 = 2;
const INSTALLED: &str = "/data/fonts/installed/5d1c9a/400-0.3";
const INSTALLED_FAMILY: &str = "custom.font.installed";
const CONDENSED_WIDTH: f32 = 75.0;
const KANA: &str = "/data/fonts/installed/0b7e42/kana.otf";
const KANA_FAMILY: &str = "custom.font.kana";

struct MatchingBy<F>(F);

impl<F> FontMatcher for MatchingBy<F>
where
    F: Fn(&MatchRequest<'_>) -> MatchedRun + Send + Sync,
{
    fn match_font(&self, request: &MatchRequest<'_>) -> MatchedRun {
        (self.0)(request)
    }
}

fn matching_by(
    match_font: impl Fn(&MatchRequest<'_>) -> MatchedRun + Send + Sync,
) -> MatchedFonts<impl FontMatcher> {
    MatchedFonts::new(MatchingBy(match_font))
}

fn covering(font: MatchedFont) -> MatchedRun {
    MatchedRun { font, length: 1 }
}

fn font(path: &str, italic: bool) -> MatchedFont {
    MatchedFont {
        path: path.into(),
        collection_index: 0,
        italic,
        axes: Vec::new(),
    }
}

fn css_weight(weight: NamedWeight) -> f32 {
    match weight {
        NamedWeight::Thin => 100.0,
        NamedWeight::ExtraLight => 200.0,
        NamedWeight::Light => 300.0,
        NamedWeight::Normal => 400.0,
        NamedWeight::Medium => 500.0,
        NamedWeight::SemiBold => 600.0,
        NamedWeight::Bold => 700.0,
        NamedWeight::ExtraBold => 800.0,
        NamedWeight::Black => 900.0,
    }
}

fn is_bold(weight: NamedWeight) -> bool {
    matches!(
        weight,
        NamedWeight::Bold | NamedWeight::ExtraBold | NamedWeight::Black
    )
}

fn variable_sans(style: MatchStyle) -> MatchedFont {
    MatchedFont {
        axes: vec![AxisSetting {
            axis: AxisTag::WEIGHT,
            value: css_weight(style.weight),
        }],
        ..font(SANS, style.italic)
    }
}

fn condensed_sans(style: MatchStyle) -> MatchedFont {
    let mut font = variable_sans(style);
    font.axes.push(AxisSetting {
        axis: AxisTag::WIDTH,
        value: CONDENSED_WIDTH,
    });
    font
}

fn writes_kana_or_han(text: &[u16]) -> bool {
    char::decode_utf16(text.iter().copied()).all(|character| {
        character.is_ok_and(
            |character| matches!(character, '\u{3040}'..='\u{30FF}' | '\u{4E00}'..='\u{9FFF}'),
        )
    })
}

fn static_serif(style: MatchStyle) -> MatchedFont {
    let path = match (is_bold(style.weight), style.italic) {
        (false, false) => SERIF,
        (false, true) => SERIF_ITALIC,
        (true, false) => SERIF_BOLD,
        (true, true) => SERIF_BOLD_ITALIC,
    };
    MatchedFont {
        collection_index: usize::from(SERIF_COLLECTION_INDEX),
        ..font(path, style.italic)
    }
}

fn phone() -> MatchedFonts<impl FontMatcher> {
    matching_by(|request| {
        covering(match request.family.to_bytes() {
            b"serif" => static_serif(request.style),
            b"sans-serif-condensed" => condensed_sans(request.style),
            family if family == INSTALLED_FAMILY.as_bytes() => font(INSTALLED, false),
            family if family == KANA_FAMILY.as_bytes() && writes_kana_or_han(request.text) => {
                font(KANA, request.style.italic)
            }
            _ => variable_sans(request.style),
        })
    })
}

fn naming_the_request() -> MatchedFonts<impl FontMatcher> {
    matching_by(|request| {
        let locales = (request.locales).map_or(Cow::Borrowed("no-locales"), CStr::to_string_lossy);
        let path = format!(
            "/{}/{:?}/{}/{locales}/{}",
            request.family.to_string_lossy(),
            request.style.weight,
            request.style.italic,
            String::from_utf16_lossy(request.text),
        );
        covering(font(&path, false))
    })
}

fn files_of(
    fonts: &MatchedFonts<impl FontMatcher>,
    family: &str,
) -> Result<Vec<FaceFile>, QueryFailure> {
    Ok((fonts.family_faces(family)?.into_iter())
        .flat_map(|faces| faces.files)
        .collect())
}

fn face(path: &str, slope: Slope) -> FaceFile {
    FaceFile {
        slope: Some(slope),
        ..FaceFile::new(path, 0)
    }
}

fn serif_face(path: &str, slope: Slope) -> FaceFile {
    FaceFile {
        slope: Some(slope),
        ..FaceFile::new(path, u32::from(SERIF_COLLECTION_INDEX))
    }
}

#[test]
fn a_family_lists_each_distinct_face_matched_for_the_named_weights_and_slopes_in_order()
-> Result<(), QueryFailure> {
    let serif = [
        serif_face(SERIF, Slope::Upright),
        serif_face(SERIF_ITALIC, Slope::Italic),
        serif_face(SERIF_BOLD, Slope::Upright),
        serif_face(SERIF_BOLD_ITALIC, Slope::Italic),
    ];
    assert_eq!(files_of(&phone(), "serif")?, serif);
    Ok(())
}

#[test]
fn a_variable_family_lists_its_face_at_the_weight_axis_value_of_every_named_style()
-> Result<(), QueryFailure> {
    let sans: Vec<_> = MatchStyle::every_named()
        .map(|style| FaceFile {
            settings: vec![AxisSetting {
                axis: AxisTag::WEIGHT,
                value: css_weight(style.weight),
            }],
            ..face(
                SANS,
                if style.italic {
                    Slope::Italic
                } else {
                    Slope::Upright
                },
            )
        })
        .collect();
    assert_eq!(sans.len(), 18);
    assert_eq!(files_of(&phone(), "sans-serif")?, sans);
    Ok(())
}

#[test]
fn an_installed_font_is_listed_at_its_exact_path_without_an_extension() -> Result<(), QueryFailure>
{
    assert_eq!(
        files_of(&phone(), INSTALLED_FAMILY)?,
        [face(INSTALLED, Slope::Upright)]
    );
    Ok(())
}

#[test]
fn a_family_the_system_answers_with_its_default_faces_lists_no_faces() -> Result<(), QueryFailure> {
    let fonts = phone();
    let sans = files_of(&fonts, "sans-serif")?;
    assert_eq!(sans.len(), 18);
    assert_eq!(files_of(&fonts, "Family Listed Nowhere")?, []);
    assert_eq!(files_of(&fonts, "")?, []);
    assert_eq!(files_of(&fonts, "system-ui")?, sans);
    assert_eq!(files_of(&fonts, "ui-sans-serif")?, sans);
    Ok(())
}

#[test]
fn a_weight_alias_lists_the_faces_of_the_family_it_names_at_its_weight() -> Result<(), QueryFailure>
{
    let fonts = phone();
    let sans = files_of(&fonts, "sans-serif")?;
    let condensed = files_of(&fonts, "sans-serif-condensed")?;
    let serif = files_of(&fonts, "serif")?;
    assert_eq!(condensed.len(), 18);
    assert_ne!(condensed, sans);
    for (alias, family, weight) in [
        ("sans-serif-thin", &sans, 100.0),
        ("sans-serif-light", &sans, 300.0),
        ("sans-serif-medium", &sans, 500.0),
        ("sans-serif-black", &sans, 900.0),
        ("sans-serif-condensed-light", &condensed, 300.0),
        ("sans-serif-condensed-medium", &condensed, 500.0),
        ("serif-bold", &serif, 700.0),
    ] {
        let listed = fonts.family_faces(alias)?;
        assert!(
            matches!(
                listed.as_slice(),
                [FamilyFaces { files, weight: Some(listed_weight), .. }]
                    if files == family && *listed_weight == FaceWeight::new(weight)
            ),
            "{alias}"
        );
    }
    Ok(())
}

#[test]
fn a_family_listed_under_its_own_name_has_no_fixed_weight() -> Result<(), QueryFailure> {
    let fonts = phone();
    for family in [
        "sans-serif",
        "sans-serif-condensed",
        "serif",
        INSTALLED_FAMILY,
    ] {
        let listed = fonts.family_faces(family)?;
        assert!(
            matches!(listed.as_slice(), [FamilyFaces { weight: None, .. }]),
            "{family}"
        );
    }
    Ok(())
}

#[test]
fn a_weight_alias_is_named_exactly_like_a_generic_family() -> Result<(), QueryFailure> {
    let fonts = phone();
    for family in [
        "sans-serif-heavy",
        "Sans-Serif-Medium",
        "sans-serif-medium ",
        "Sans-Serif",
    ] {
        assert_eq!(files_of(&fonts, family)?, [], "{family}");
    }
    Ok(())
}

#[test]
fn a_family_told_apart_from_the_default_only_on_kana_and_han_lists_its_faces()
-> Result<(), QueryFailure> {
    assert_eq!(
        files_of(&phone(), KANA_FAMILY)?,
        [face(KANA, Slope::Upright), face(KANA, Slope::Italic)]
    );
    Ok(())
}

#[test]
fn a_family_answered_with_the_default_faces_on_every_sample_is_not_matched_at_named_styles()
-> Result<(), QueryFailure> {
    let expected_calls = 2 * SCRIPT_SAMPLES.len();
    let matched_calls = AtomicUsize::new(0);
    let listed = {
        let fonts = matching_by(|request| {
            assert_eq!(request.style, MatchStyle::NORMAL);
            assert!(matched_calls.fetch_add(1, Ordering::Relaxed) < expected_calls);
            covering(variable_sans(request.style))
        });
        files_of(&fonts, "Family Listed Nowhere")?
    };
    assert_eq!(listed, []);
    assert_eq!(matched_calls.load(Ordering::Relaxed), expected_calls);
    Ok(())
}

#[test]
fn generic_families_ask_the_system_for_the_family_that_serves_them() -> Result<(), QueryFailure> {
    let fonts = naming_the_request();
    let asked = |family| -> Result<Vec<String>, QueryFailure> {
        let files = files_of(&fonts, family)?;
        Ok((files.iter())
            .filter_map(|file| file.path()?.iter().nth(1))
            .map(|name| name.to_string_lossy().into_owned())
            .collect())
    };
    for (requested, system) in [
        ("system-ui", "sans-serif"),
        ("ui-sans-serif", "sans-serif"),
        ("ui-serif", "serif"),
        ("ui-monospace", "monospace"),
        ("monospace", "monospace"),
        ("cursive", "cursive"),
        ("ui-rounded", "ui-rounded"),
        ("custom.font.sample", "custom.font.sample"),
    ] {
        assert_eq!(asked(requested)?, [system; 18], "{requested}");
    }
    Ok(())
}

#[test]
fn a_family_is_matched_on_a_latin_letter_without_locales() -> Result<(), QueryFailure> {
    let first = files_of(&naming_the_request(), "serif")?.into_iter().next();
    assert_eq!(
        first.as_ref().and_then(FaceFile::path),
        Some(Path::new("/serif/Thin/false/no-locales/a"))
    );
    Ok(())
}

#[test]
fn a_family_name_holding_a_nul_lists_no_faces() -> Result<(), QueryFailure> {
    assert_eq!(files_of(&phone(), "sans\0serif")?, []);
    Ok(())
}

#[cfg(target_pointer_width = "64")]
#[test]
fn a_face_beyond_the_range_of_a_face_index_is_listed_as_unusable() -> Result<(), QueryFailure> {
    let fonts = matching_by(|request| {
        covering(MatchedFont {
            collection_index: if request.style.italic { usize::MAX } else { 0 },
            ..font(SANS, request.style.italic)
        })
    });
    let listed = fonts.family_faces("sans-serif")?;
    assert!(matches!(
        listed.as_slice(),
        [FamilyFaces { files, unusable, .. }]
            if *files == [face(SANS, Slope::Upright)]
                && matches!(
                    unusable.as_slice(),
                    [QueryFailure::FaceIndexOutOfRange { path, index: usize::MAX }]
                        if path.as_os_str() == SANS
                )
    ));
    Ok(())
}

#[test]
fn a_fallback_face_is_matched_on_the_character_in_utf16_in_the_default_family_and_language()
-> Result<(), QueryFailure> {
    let fonts = naming_the_request();
    let fallback = |character, language| -> Result<Vec<_>, QueryFailure> {
        Ok((fonts.fallback_faces(character, language)?.into_iter())
            .filter_map(|file| file.path().map(Path::to_owned))
            .collect())
    };
    assert_eq!(
        fallback('a', None)?,
        [PathBuf::from("/sans-serif/Normal/false/no-locales/a")]
    );
    assert_eq!(
        fallback('\u{1F600}', Some("und-Zsye"))?,
        [PathBuf::from("/sans-serif/Normal/false/und-Zsye/\u{1F600}")]
    );
    assert_eq!(
        fallback('\u{65E5}', Some("ja\0JP"))?,
        [PathBuf::from(
            "/sans-serif/Normal/false/no-locales/\u{65E5}"
        )]
    );
    Ok(())
}

#[test]
fn a_character_no_matched_run_covers_has_no_fallback_face() -> Result<(), QueryFailure> {
    let fonts = matching_by(|_| MatchedRun {
        font: font(SANS, false),
        length: 0,
    });
    assert_eq!(fonts.fallback_faces('a', None)?, []);
    Ok(())
}

#[test]
fn a_fallback_face_keeps_the_collection_index_and_axis_settings_of_the_matched_font()
-> Result<(), QueryFailure> {
    let fonts = matching_by(|request| covering(static_serif(request.style)));
    assert_eq!(
        fonts.fallback_faces('a', None)?,
        [serif_face(SERIF, Slope::Upright)]
    );
    let fonts = matching_by(|request| covering(variable_sans(request.style)));
    assert_eq!(
        fonts.fallback_faces('a', None)?,
        [FaceFile {
            settings: vec![AxisSetting {
                axis: AxisTag::WEIGHT,
                value: 400.0,
            }],
            ..face(SANS, Slope::Upright)
        }]
    );
    Ok(())
}
