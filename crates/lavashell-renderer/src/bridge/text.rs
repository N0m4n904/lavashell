// SPDX-License-Identifier: GPL-3.0-only
use super::{BridgeError, Recording, working_color};
use crate::text::{PlacedRun, RunRequest};
use lavashell_core::prelude::{Color, Dp, Rect, TextStyle};
use lavashell_draw::{
    AffineTransform, BlendMode, Group, LeafDraft, Paint, PositiveScalar, UnitInterval,
};
use lavashell_draw_text::{ParagraphGlyphs, TextError, TextLayers};
use std::iter;
use std::sync::Arc;

pub(super) fn record(
    recording: &Recording<'_>,
    text: &str,
    rect: Rect,
    style: &TextStyle<Dp>,
    leaf: &mut LeafDraft,
) -> Result<(), BridgeError> {
    record_run(recording, rect, style, leaf, |request| {
        recording.text().run(text, style, request)
    })
}

pub(super) fn record_run(
    recording: &Recording<'_>,
    rect: Rect,
    style: &TextStyle<Dp>,
    leaf: &mut LeafDraft,
    run: impl FnOnce(RunRequest) -> Result<Option<PlacedRun>, TextError>,
) -> Result<(), BridgeError> {
    let Some(request) = run_request(recording, rect)? else {
        return Ok(());
    };
    let Some(PlacedRun {
        glyphs,
        paragraph,
        origin: [x, y],
        pixels_per_dp,
    }) = run(request)?
    else {
        return Ok(());
    };
    if let Some(paragraph) = paragraph {
        recording.retain_paragraph(paragraph);
    }
    let device_pixel = 1.0 / pixels_per_dp.get();
    let to_dp = AffineTransform::translation(x.get(), y.get())?
        .concat(AffineTransform::scale(device_pixel, device_pixel)?)?;
    let colors = GlyphColors::of(style);
    match glyphs {
        TextLayers::Single(glyphs) => draw(recording, glyphs, to_dp, &colors, leaf),
        TextLayers::Crossfade { from, to, progress } => {
            let shown = Group::with_opacity(UnitInterval::new(style.color.alpha())?);
            let opaque = colors.opaque();
            let shares = [
                (
                    from,
                    BlendMode::SrcOver,
                    UnitInterval::new(1.0 - progress.get())?,
                ),
                (to, BlendMode::Plus, progress),
            ];
            let mut recorded = Ok(());
            leaf.grouped(shown, |text| {
                recorded = shares.into_iter().try_for_each(|(glyphs, blend, share)| {
                    let mut drawn = Ok(());
                    let share = Group {
                        blend,
                        ..Group::with_opacity(share)
                    };
                    text.grouped(share, |layer| {
                        drawn = draw(recording, glyphs, to_dp, &opaque, layer);
                    });
                    drawn
                });
            });
            recorded
        }
    }
}

fn run_request(recording: &Recording<'_>, rect: Rect) -> Result<Option<RunRequest>, BridgeError> {
    let pixels_per_dp = recording.target().pixels_per_dp;
    let shown = (pixels_per_dp > 0.0).then(|| PositiveScalar::new(pixels_per_dp));
    Ok(shown.transpose()?.map(|pixels_per_dp| RunRequest {
        surface: recording.surface(),
        rect,
        pixels_per_dp,
    }))
}

struct GlyphColors {
    base: Color,
    ranges: Vec<Color>,
}

impl GlyphColors {
    fn of(style: &TextStyle<Dp>) -> Self {
        Self {
            base: style.color,
            ranges: (style.colored_ranges.iter())
                .map(|colored| colored.color)
                .collect(),
        }
    }

    fn opaque(&self) -> Self {
        Self {
            base: self.base.with_alpha(1.0),
            ranges: (self.ranges.iter())
                .map(|color| color.with_alpha(1.0))
                .collect(),
        }
    }
}

fn draw(
    recording: &Recording<'_>,
    glyphs: ParagraphGlyphs,
    to_dp: AffineTransform,
    colors: &GlyphColors,
    leaf: &mut LeafDraft,
) -> Result<(), BridgeError> {
    let ParagraphGlyphs {
        run,
        range_runs,
        colored,
        bitmaps,
        failed,
    } = glyphs;
    for failure in failed {
        recording.leave_out(&BridgeError::Text(failure));
    }
    let color = working_color(colors.base)?;
    let range_colors = (colors.ranges.iter())
        .map(|color| working_color(*color))
        .collect::<Result<Vec<_>, _>>()?;
    let runs = iter::once(run)
        .chain(range_runs)
        .zip(iter::once(color).chain(range_colors));
    let mut recorded = Ok(());
    leaf.transformed(to_dp, |placed| {
        for (run, color) in runs {
            if let Some(run) = run {
                placed.draw_glyphs(Arc::new(run), Paint::solid(color));
            }
        }
        for brush in bitmaps {
            placed.draw_image(brush);
        }
        recorded = (colored.iter()).try_for_each(|drawing| drawing.record(color, placed));
    });
    Ok(recorded?)
}
