// SPDX-License-Identifier: GPL-3.0-only
use crate::bitmap_glyph::{FaceBitmaps, GlyphPlacement};
use crate::color_glyph::{ColorGlyphDrawing, paint_color_glyph};
use crate::error::TextError;
use crate::faces::{FaceKey, StyleTable};
use crate::glyph_masks::{GlyphFaces, RunFonts};
use crate::placement::PlacedBox;
use crate::segments::Grapheme;
use crate::shaping::ShapedGlyph;
use crate::style::Direction;
use lavashell_draw::{
    DrawError, GlyphFaceId, GlyphMaskKind, GlyphMasks, GlyphPositioning, GlyphRun, ImageBrush,
    PixelRect, PositionedGlyph, PositiveScalar, RunGlyph, SubpixelOrigin, VectorPoint,
};
use lavashell_draw_fonts::FontInstance;
use skrifa::GlyphId;
use skrifa::font::Font;
use skrifa::font::glyph::color::ColorGlyphs;
use std::collections::BTreeMap;
use std::ops::Range;
use std::sync::Arc;

#[derive(Clone)]
pub struct GlyphLayer {
    faces: Vec<LaidOutFace>,
    glyphs: Vec<LaidOutGlyph>,
}

#[derive(Default)]
pub(super) struct LayerGlyphs {
    faces: FaceTable,
    glyphs: Vec<LaidOutGlyph>,
}

#[derive(Clone)]
struct LaidOutFace {
    instance: FontInstance,
    font: Font,
    size: f64,
    ink: PixelRect,
}

pub struct ParagraphGlyphs {
    pub run: Option<GlyphRun>,
    pub range_runs: Vec<Option<GlyphRun>>,
    pub colored: Vec<ColorGlyphDrawing>,
    pub bitmaps: Vec<ImageBrush>,
    pub failed: Vec<TextError>,
}

#[derive(Clone, Copy, Debug)]
struct FaceIndex(usize);

#[derive(Clone, Copy, Debug)]
struct LaidOutGlyph {
    face: FaceIndex,
    glyph: u32,
    at: VectorPoint,
    text_offset: Option<usize>,
}

#[derive(Default)]
struct FaceTable {
    indices: BTreeMap<FaceKey, FaceIndex>,
    faces: Vec<LaidOutFace>,
}

impl FaceTable {
    fn index(&mut self, styles: &StyleTable<'_>, key: FaceKey) -> Result<FaceIndex, TextError> {
        if let Some(&index) = self.indices.get(&key) {
            return Ok(index);
        }
        let size = styles.style(key.style()).size();
        let chosen = styles.face(key);
        self.faces.push(LaidOutFace {
            instance: chosen.instance.clone(),
            font: chosen.font.clone(),
            size,
            ink: chosen.ink_bounds(size).map_err(beyond_geometry)?,
        });
        let index = FaceIndex(self.faces.len() - 1);
        let _first_use_of_the_face = self.indices.insert(key, index);
        Ok(index)
    }

    fn into_faces(self) -> Vec<LaidOutFace> {
        self.faces
    }
}

impl LayerGlyphs {
    pub fn place(
        &mut self,
        shown: &[Grapheme],
        boxes: &[PlacedBox],
        baseline: f64,
        styles: &StyleTable<'_>,
    ) -> Result<(), TextError> {
        for (index, (grapheme, owner)) in shown.iter().zip(boxes).enumerate() {
            if grapheme.glyphs.is_empty() {
                continue;
            }
            let end = (index + grapheme.cluster_graphemes).min(shown.len());
            let cluster = boxes.get(index..end).unwrap_or(&[]);
            let left = (cluster.iter()).fold(owner.left, |left, placed| left.min(placed.left));
            let right = (cluster.iter()).fold(owner.left + owner.width, |right, placed| {
                right.max(placed.left + placed.width)
            });
            let start = match owner.direction {
                Direction::LeftToRight => left,
                Direction::RightToLeft => right - advance_of(&grapheme.glyphs),
            };
            let run = PlacedGlyphs {
                key: grapheme.face,
                glyphs: &grapheme.glyphs,
                text_offset: Some(grapheme.range.start),
            };
            self.place_run(styles, &run, start, baseline)?;
        }
        Ok(())
    }

    pub fn place_run(
        &mut self,
        styles: &StyleTable<'_>,
        run: &PlacedGlyphs<'_>,
        start: f64,
        baseline: f64,
    ) -> Result<(), TextError> {
        let face = self.faces.index(styles, run.key)?;
        let mut pen = start;
        for glyph in run.glyphs {
            self.glyphs.push(LaidOutGlyph {
                face,
                glyph: glyph.glyph,
                at: VectorPoint::new(pen + glyph.x_offset, baseline - glyph.y_offset)
                    .map_err(beyond_finite_range)?,
                text_offset: run.text_offset,
            });
            pen += glyph.advance;
        }
        Ok(())
    }

    pub fn into_layer(self) -> GlyphLayer {
        GlyphLayer {
            faces: self.faces.into_faces(),
            glyphs: self.glyphs,
        }
    }
}

impl GlyphLayer {
    pub fn glyphs(
        &self,
        faces: &GlyphFaces,
        scale: PositiveScalar,
        kind: GlyphMaskKind,
        positioning: GlyphPositioning,
    ) -> Result<ParagraphGlyphs, TextError> {
        self.glyphs_split_at(faces, scale, kind, positioning, &[])
    }

    pub fn glyphs_split_at(
        &self,
        faces: &GlyphFaces,
        scale: PositiveScalar,
        kind: GlyphMaskKind,
        positioning: GlyphPositioning,
        ranges: &[Range<usize>],
    ) -> Result<ParagraphGlyphs, TextError> {
        let scale = scale.get();
        let face_keys = (self.faces.iter())
            .map(|laid_out| FaceGlyphs::of(faces, laid_out, scale))
            .collect::<Result<Vec<_>, TextError>>()?;
        let placed = (self.glyphs.iter())
            .map(|glyph| PlacedGlyph::of(glyph, &face_keys, scale, positioning))
            .collect::<Result<Vec<_>, TextError>>()?;
        let brushes: Vec<_> = faces.with_bitmaps(|images| {
            (placed.iter())
                .map(|glyph| {
                    let face = glyph.face;
                    images.brush(&face.bitmaps, *face.id, glyph.glyph, &glyph.placement)
                })
                .collect()
        });
        let mut positioned = Vec::with_capacity(placed.len());
        let mut in_ranges: Vec<Vec<PositionedGlyph>> = ranges.iter().map(|_| Vec::new()).collect();
        let mut colored = Vec::new();
        let mut bitmaps = Vec::new();
        let mut failed = Vec::new();
        for (glyph, brush) in placed.iter().zip(brushes) {
            let face = glyph.face;
            match brush {
                Ok(Some(brush)) => {
                    bitmaps.push(brush);
                    continue;
                }
                Ok(None) => {}
                Err(source) => failed.push(TextError::PaintBitmapGlyph {
                    glyph: glyph.glyph,
                    source,
                }),
            }
            if let Some(color) = face.color_glyphs.get(GlyphId::new(glyph.glyph)) {
                let pixels_per_unit = face.size.get() / glyph.placement.units_per_em;
                let pen = glyph.placement.pen;
                match paint_color_glyph(&face.laid_out.font, &color, pen, pixels_per_unit) {
                    Ok(drawing) => {
                        colored.push(drawing);
                        continue;
                    }
                    Err(source) => failed.push(TextError::PaintColorGlyph {
                        glyph: glyph.glyph,
                        source,
                    }),
                }
            }
            let at = glyph.at;
            let ink = &face.laid_out.ink;
            let ink = PixelRect::from_edges(
                at.x() + ink.min_x() * scale,
                at.y() + ink.min_y() * scale,
                at.x() + ink.max_x() * scale,
                at.y() + ink.max_y() * scale,
            )
            .map_err(beyond_geometry)?;
            let range = (glyph.text_offset)
                .and_then(|offset| ranges.iter().position(|range| range.contains(&offset)));
            let run = range.and_then(|index| in_ranges.get_mut(index));
            run.unwrap_or(&mut positioned).push(PositionedGlyph {
                glyph: RunGlyph {
                    face: *face.id,
                    glyph: glyph.glyph,
                    size: face.size,
                },
                origin: at,
                ink,
            });
        }
        let fonts = (face_keys.iter())
            .map(|face| (Arc::clone(&face.id), face.laid_out.font.clone()))
            .collect();
        let masks: Arc<dyn GlyphMasks> = Arc::new(RunFonts::new(fonts));
        let run_of = |glyphs| {
            GlyphRun::new(glyphs, positioning, kind, Arc::clone(&masks)).map_err(beyond_geometry)
        };
        Ok(ParagraphGlyphs {
            range_runs: in_ranges
                .into_iter()
                .map(run_of)
                .collect::<Result<_, _>>()?,
            run: run_of(positioned)?,
            colored,
            bitmaps,
            failed,
        })
    }
}

pub(super) struct PlacedGlyphs<'g> {
    pub key: FaceKey,
    pub glyphs: &'g [ShapedGlyph],
    pub text_offset: Option<usize>,
}

struct FaceGlyphs<'a> {
    id: Arc<GlyphFaceId>,
    size: PositiveScalar,
    laid_out: &'a LaidOutFace,
    color_glyphs: ColorGlyphs<'a>,
    bitmaps: FaceBitmaps<'a>,
}

impl<'a> FaceGlyphs<'a> {
    fn of(faces: &GlyphFaces, laid_out: &'a LaidOutFace, scale: f64) -> Result<Self, TextError> {
        Ok(Self {
            id: faces.id_of(&laid_out.instance)?,
            size: PositiveScalar::new(laid_out.size * scale).map_err(beyond_geometry)?,
            laid_out,
            color_glyphs: laid_out.font.color_glyphs(),
            bitmaps: FaceBitmaps::of(&laid_out.font),
        })
    }
}

struct PlacedGlyph<'f, 'a> {
    face: &'f FaceGlyphs<'a>,
    glyph: u32,
    at: VectorPoint,
    placement: GlyphPlacement,
    text_offset: Option<usize>,
}

impl<'f, 'a> PlacedGlyph<'f, 'a> {
    fn of(
        glyph: &LaidOutGlyph,
        face_keys: &'f [FaceGlyphs<'a>],
        scale: f64,
        positioning: GlyphPositioning,
    ) -> Result<Self, TextError> {
        let FaceIndex(index) = glyph.face;
        let face = &face_keys[index];
        let (x, y) = (glyph.at.x() * scale, glyph.at.y() * scale);
        let (origin, subpixel) = device_origin(positioning, x, y)?;
        let pen = VectorPoint::new(origin.x() + subpixel.offset(), origin.y())
            .map_err(beyond_geometry)?;
        Ok(Self {
            face,
            glyph: glyph.glyph,
            at: VectorPoint::new(x, y).map_err(beyond_geometry)?,
            text_offset: glyph.text_offset,
            placement: GlyphPlacement {
                pixels_per_em: face.size.get(),
                units_per_em: f64::from(face.laid_out.font.units_per_em()),
                pen,
            },
        })
    }
}

fn advance_of(glyphs: &[ShapedGlyph]) -> f64 {
    glyphs.iter().map(|glyph| glyph.advance).sum()
}

fn device_origin(
    positioning: GlyphPositioning,
    x: f64,
    y: f64,
) -> Result<(VectorPoint, SubpixelOrigin), TextError> {
    let (whole, subpixel) = positioning.split(x).map_err(beyond_geometry)?;
    let origin = VectorPoint::new(f64::from(whole), y.round()).map_err(beyond_geometry)?;
    Ok((origin, subpixel))
}

fn beyond_finite_range(source: impl Into<DrawError>) -> TextError {
    TextError::LaidOutBeyondFiniteRange {
        source: source.into(),
    }
}

fn beyond_geometry(source: impl Into<DrawError>) -> TextError {
    TextError::GeometryOverflow {
        source: source.into(),
    }
}

#[cfg(test)]
mod tests;
