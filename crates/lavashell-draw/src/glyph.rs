// SPDX-License-Identifier: GPL-3.0-only
use crate::DrawError;
use crate::color::TransferFunction;
use crate::geometry::{AffineTransform, PixelExtent, PixelRect, VectorPoint, pixel_at_or_below};
use crate::path::{FillRule, PathData};
use crate::scalar::{NonNegativeScalar, PositiveScalar, whole_number_at_or_below};
use lavashell_enum_values::enum_with_values;
use lavashell_error_chain::erased_failure::ErasedFailure;
use std::fmt;
use std::hash::{Hash, Hasher};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

mod atlas;
mod drawing;
mod mask_keys;
mod outline_mask;
mod path_raster;
mod ramp_mask;

pub use atlas::{
    AtlasFormat, AtlasPlacement, AtlasSlot, GlyphAtlas, GlyphAtlasFull, GlyphAtlasHost,
    OptionalAtlasPlacement, OptionalAtlasReservation, ResidentHandle,
};
pub use drawing::GlyphDrawing;
pub use mask_keys::{
    AtlasMaskKey, MaskPrecision, PathMaskKey, PathMaskMode, PathMaskSpec, ShadowMaskKey,
    ShadowMaskPlan,
};
pub use ramp_mask::{RAMP_SAMPLES, RampEncoding, RampMaskKey, RampMaskSpec};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct GlyphFaceId(u64);

static NEXT_FACE: AtomicU64 = AtomicU64::new(0);
const COVERAGE_LEVELS: f64 = 255.0;
const PLACEMENT_SHIFT_PX: f64 = 0.5;

fn coverage_byte(coverage: f64) -> Result<u8, DrawError> {
    whole_number_at_or_below(coverage * COVERAGE_LEVELS + 0.5, u32::from(u8::MAX))
        .and_then(|byte| u8::try_from(byte).ok())
        .ok_or(DrawError::OutsideUnitInterval(coverage))
}

impl GlyphFaceId {
    #[must_use]
    pub fn next() -> Option<Self> {
        (NEXT_FACE.try_update(Ordering::Relaxed, Ordering::Relaxed, |id| id.checked_add(1)))
            .ok()
            .map(Self)
    }
}

enum_with_values! {
    #[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
    pub enum SubpixelOrigin {
        Zero,
        Quarter,
        Half,
        ThreeQuarters,
    }
    pub const ALL;
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum GlyphPositioning {
    QuarterPixel,
}

impl GlyphPositioning {
    pub fn split(self, position: f64) -> Result<(i32, SubpixelOrigin), DrawError> {
        match self {
            Self::QuarterPixel => SubpixelOrigin::nearest_quarter(position),
        }
    }
}

impl SubpixelOrigin {
    fn nearest_quarter(position: f64) -> Result<(i32, Self), DrawError> {
        let quarters = (position * 4.0).round();
        let whole = pixel_at_or_below(quarters / 4.0)?;
        let remainder = quarters - f64::from(whole) * 4.0;
        (Self::ALL.into_iter())
            .find(|origin| (origin.offset() * 4.0 - remainder).abs() < 0.5)
            .map(|origin| (whole, origin))
            .ok_or(DrawError::GeometryOverflow)
    }

    #[must_use]
    pub const fn offset(self) -> f64 {
        match self {
            Self::Zero => 0.0,
            Self::Quarter => 0.25,
            Self::Half => 0.5,
            Self::ThreeQuarters => 0.75,
        }
    }
}

enum_with_values! {
    #[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
    pub enum GlyphMaskKind {
        Aliased,
        Grayscale,
        SubpixelRgb,
        SubpixelBgr,
    }

    pub const ALL;
}

impl GlyphMaskKind {
    const fn columns_per_pixel(self) -> u8 {
        match self {
            Self::Aliased | Self::Grayscale => 1,
            Self::SubpixelRgb | Self::SubpixelBgr => 3,
        }
    }
}

#[derive(Clone, Copy, Debug)]
pub struct GlyphMaskKey {
    pub face: GlyphFaceId,
    pub glyph: u32,
    pub size: PositiveScalar,
    pub subpixel: SubpixelOrigin,
    pub kind: GlyphMaskKind,
}

impl GlyphMaskKey {
    fn identity(&self) -> (GlyphFaceId, u32, u64, SubpixelOrigin, GlyphMaskKind) {
        (
            self.face,
            self.glyph,
            self.size.get().to_bits(),
            self.subpixel,
            self.kind,
        )
    }
}

impl PartialEq for GlyphMaskKey {
    fn eq(&self, other: &Self) -> bool {
        self.identity() == other.identity()
    }
}

impl Eq for GlyphMaskKey {}

impl Hash for GlyphMaskKey {
    fn hash<H: Hasher>(&self, state: &mut H) {
        self.identity().hash(state);
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct RunGlyph {
    pub face: GlyphFaceId,
    pub glyph: u32,
    pub size: PositiveScalar,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PositionedGlyph {
    pub glyph: RunGlyph,
    pub origin: VectorPoint,
    pub ink: PixelRect,
}

#[derive(Clone)]
pub struct GlyphRun {
    glyphs: Vec<PositionedGlyph>,
    bounds: PixelRect,
    positioning: GlyphPositioning,
    kind: GlyphMaskKind,
    masks: Arc<dyn GlyphMasks>,
}

impl GlyphRun {
    pub fn new(
        glyphs: Vec<PositionedGlyph>,
        positioning: GlyphPositioning,
        kind: GlyphMaskKind,
        masks: Arc<dyn GlyphMasks>,
    ) -> Result<Option<Self>, DrawError> {
        let Some(ink) = (glyphs.iter())
            .map(|glyph| glyph.ink)
            .reduce(PixelRect::union)
        else {
            return Ok(None);
        };
        Ok(Some(Self {
            glyphs,
            bounds: ink
                .grown(NonNegativeScalar::new(PLACEMENT_SHIFT_PX)?)?
                .covered_pixels(),
            positioning,
            kind,
            masks,
        }))
    }

    #[must_use]
    pub fn masks(&self) -> &dyn GlyphMasks {
        self.masks.as_ref()
    }

    #[must_use]
    pub fn glyphs(&self) -> &[PositionedGlyph] {
        &self.glyphs
    }

    #[must_use]
    pub const fn bounds(&self) -> PixelRect {
        self.bounds
    }

    #[must_use]
    pub const fn kind(&self) -> GlyphMaskKind {
        self.kind
    }
}

impl PartialEq for GlyphRun {
    fn eq(&self, other: &Self) -> bool {
        let Self {
            glyphs,
            bounds,
            positioning,
            kind,
            masks: _masks_compared_by_face_id,
        } = self;
        std::ptr::eq(self, other)
            || ((*bounds == other.bounds)
                && (*positioning == other.positioning)
                && (*kind == other.kind)
                && (*glyphs == other.glyphs))
    }
}

impl fmt::Debug for GlyphRun {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("GlyphRun")
            .field("glyphs", &self.glyphs)
            .field("bounds", &self.bounds)
            .field("positioning", &self.positioning)
            .field("kind", &self.kind)
            .finish_non_exhaustive()
    }
}

#[derive(Clone, Debug)]
pub struct GlyphsShape {
    run: Arc<GlyphRun>,
    transform: AffineTransform,
    bounds: PixelRect,
}

impl PartialEq for GlyphsShape {
    fn eq(&self, other: &Self) -> bool {
        let Self {
            run,
            transform,
            bounds,
        } = self;
        *transform == other.transform && *bounds == other.bounds && *run == other.run
    }
}

impl GlyphsShape {
    pub(crate) fn new(run: &Arc<GlyphRun>, transform: AffineTransform) -> Result<Self, DrawError> {
        Ok(Self {
            run: Arc::clone(run),
            transform,
            bounds: transform.transform_rect_bounds(run.bounds)?,
        })
    }

    #[must_use]
    pub fn run(&self) -> &GlyphRun {
        &self.run
    }

    #[must_use]
    pub const fn transform(&self) -> AffineTransform {
        self.transform
    }

    #[must_use]
    pub const fn bounds(&self) -> PixelRect {
        self.bounds
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum GlyphMaskPixels {
    R8(Vec<u8>),
    Rgba8(Vec<[u8; 4]>),
    Rgba8Srgb(Vec<[u8; 4]>),
    R16F(Vec<u16>),
    Rgba16F(Vec<[u16; 4]>),
}

impl GlyphMaskPixels {
    const fn len(&self) -> usize {
        match self {
            Self::R8(pixels) => pixels.len(),
            Self::Rgba8(pixels) | Self::Rgba8Srgb(pixels) => pixels.len(),
            Self::R16F(pixels) => pixels.len(),
            Self::Rgba16F(pixels) => pixels.len(),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GlyphMask {
    left: i32,
    top: i32,
    extent: PixelExtent,
    pixels: GlyphMaskPixels,
}

impl GlyphMask {
    pub fn new(
        left: i32,
        top: i32,
        extent: PixelExtent,
        pixels: GlyphMaskPixels,
    ) -> Result<Self, DrawError> {
        if pixels.len() == extent.pixel_count() {
            Ok(Self {
                left,
                top,
                extent,
                pixels,
            })
        } else {
            Err(DrawError::PixelBufferLength {
                expected: extent.pixel_count(),
                actual: pixels.len(),
            })
        }
    }

    #[must_use]
    pub const fn left(&self) -> i32 {
        self.left
    }

    #[must_use]
    pub const fn top(&self) -> i32 {
        self.top
    }

    #[must_use]
    pub const fn extent(&self) -> PixelExtent {
        self.extent
    }

    #[must_use]
    pub const fn pixels(&self) -> &GlyphMaskPixels {
        &self.pixels
    }

    #[must_use]
    pub fn channel_coverage(&self, column: u32, row: u32) -> Option<[f64; 4]> {
        if column >= self.extent.width() {
            return None;
        }
        let width = usize::try_from(self.extent.width()).ok()?;
        let index = (usize::try_from(row).ok()?.checked_mul(width))?
            .checked_add(usize::try_from(column).ok()?)?;
        let unit = |level: u8| f64::from(level) / COVERAGE_LEVELS;
        match &self.pixels {
            GlyphMaskPixels::R8(levels) => levels.get(index).map(|&level| [unit(level); 4]),
            GlyphMaskPixels::Rgba8(levels) => levels.get(index).map(|levels| levels.map(unit)),
            GlyphMaskPixels::Rgba8Srgb(texels) => {
                let decoded = TransferFunction::Srgb.decoded_bytes();
                texels.get(index).map(|&[r, g, b, a]| {
                    [
                        decoded[usize::from(r)],
                        decoded[usize::from(g)],
                        decoded[usize::from(b)],
                        unit(a),
                    ]
                })
            }
            GlyphMaskPixels::R16F(levels) => levels
                .get(index)
                .map(|&bits| [half::f16::from_bits(bits).to_f64(); 4]),
            GlyphMaskPixels::Rgba16F(texels) => texels
                .get(index)
                .map(|channels| channels.map(|bits| half::f16::from_bits(bits).to_f64())),
        }
    }
}

pub trait GlyphMasks: Send + Sync {
    fn outline(&self, key: &GlyphMaskKey) -> Result<Option<PathData>, ErasedFailure>;

    fn rasterize(&self, key: &GlyphMaskKey) -> Result<Option<GlyphMask>, ErasedFailure> {
        let Some(outline) = self.outline(key)? else {
            return Ok(None);
        };
        GlyphMask::of_outline(&outline, FillRule::NonZero, key.kind).map_err(ErasedFailure::of)
    }
}
