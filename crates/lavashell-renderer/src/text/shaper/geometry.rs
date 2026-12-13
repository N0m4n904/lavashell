// SPDX-License-Identifier: GPL-3.0-only
use super::SurfaceText;
use lavashell_core::accessibility::TextDirection;
use lavashell_core::prelude::*;
use lavashell_core::protected_text::PrivateText;
use lavashell_core::view::{TextWidths, min_text_width};
use lavashell_draw::FiniteScalar;
use lavashell_draw_text::{Direction, Line, Paragraph};
use std::ops::Range;

impl TextMeasurer for SurfaceText<'_> {
    fn measure(&mut self, text: &str, style: &TextStyle<Dp>, max_width: Dp) -> Size {
        (self.paragraph(text, style, max_width))
            .map_or(Size::ZERO, |paragraph| size_of(&paragraph, max_width))
    }

    fn min_width(&mut self, text: &str, style: &TextStyle<Dp>) -> Dp {
        min_text_width(text, style, |text| {
            (self.paragraph(text, style, Dp::INFINITY))
                .map_or(NO_WIDTHS, |paragraph| widths(&paragraph))
        })
    }

    fn geometry(&mut self, text: &str, style: &TextStyle<Dp>, width: Dp) -> TextGeometry {
        (self.paragraph(text, style, width))
            .map(|paragraph| geometry_of(&paragraph, text, width))
            .unwrap_or_default()
    }

    fn private_measure(
        &mut self,
        text: &PrivateText,
        style: &TextStyle<Dp>,
        max_width: Dp,
    ) -> Size {
        text.expose(|value| {
            (self.private_paragraph(value, style, max_width))
                .map_or(Size::ZERO, |paragraph| size_of(&paragraph, max_width))
        })
    }

    fn private_min_width(&mut self, text: &PrivateText, style: &TextStyle<Dp>) -> Dp {
        text.expose(|value| {
            min_text_width(value, style, |text| {
                (self.private_paragraph(text, style, Dp::INFINITY))
                    .map_or(NO_WIDTHS, |paragraph| widths(&paragraph))
            })
        })
    }

    fn private_geometry(
        &mut self,
        text: &PrivateText,
        style: &TextStyle<Dp>,
        width: Dp,
    ) -> TextGeometry {
        text.geometry(|value| {
            (self.private_paragraph(value, style, width))
                .map(|paragraph| geometry_of(&paragraph, value, width))
                .unwrap_or_default()
        })
    }
}

const NO_WIDTHS: TextWidths = TextWidths {
    widest_line: Dp::ZERO,
    longest_word: Dp::ZERO,
};

fn size_of(paragraph: &Paragraph, max_width: Dp) -> Size {
    Size::new(
        Dp::new(paragraph.max_intrinsic_width().get().ceil()).min(max_width),
        Dp::new(paragraph.height().get()),
    )
}

fn widths(paragraph: &Paragraph) -> TextWidths {
    TextWidths {
        longest_word: Dp::new(paragraph.min_intrinsic_width().get().ceil()),
        widest_line: Dp::new(paragraph.max_intrinsic_width().get().ceil()),
    }
}

fn geometry_of(paragraph: &Paragraph, text: &str, width: Dp) -> TextGeometry {
    let lines = paragraph.lines();
    let line_rect = |line: usize, left: FiniteScalar, width: FiniteScalar| {
        let line = lines.get(line)?;
        Some(Rect::new(
            Dp::new(left.get()),
            Dp::new(line.top().get()),
            Dp::new(width.get()),
            Dp::new(line.height().get()),
        ))
    };
    let carets = (paragraph.carets().iter()).filter_map(|caret| {
        Some(TextCaret {
            index: caret.offset(),
            rect: line_rect(caret.line(), caret.x(), FiniteScalar::ZERO)?,
            line: caret.line(),
        })
    });
    let clusters = (paragraph.clusters().iter()).filter_map(|cluster| {
        Some(TextCluster {
            byte_range: cluster.range(),
            bounds: line_rect(cluster.line(), cluster.left(), cluster.width())?,
            direction: match cluster.direction() {
                Direction::LeftToRight => TextDirection::LeftToRight,
                Direction::RightToLeft => TextDirection::RightToLeft,
            },
            line: cluster.line(),
        })
    });
    TextGeometry {
        carets: carets.collect(),
        size: Size::new(width, Dp::new(paragraph.height().get())),
        clusters: clusters.collect(),
        lines: lines.iter().map(Line::range).collect(),
        word_starts: Some(word_starts(paragraph, text)),
    }
}

fn word_starts(paragraph: &Paragraph, text: &str) -> Vec<usize> {
    let words = std::iter::successors(Some(paragraph.word_at(0)), |word: &Range<usize>| {
        (word.end < text.len()).then(|| paragraph.word_at(word.end))
    });
    words
        .filter(|word| {
            (text.get(word.clone()))
                .is_some_and(|word| word.chars().any(|character| !character.is_whitespace()))
        })
        .map(|word| word.start)
        .collect()
}

#[cfg(test)]
mod tests;
