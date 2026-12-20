// SPDX-License-Identifier: GPL-3.0-only
use crate::effects::{Backdrop, BlendMode, ShaderFill, Shadow, SourceFilter, Stroke};
use crate::geometry::{Color, PixelScale, Point, Rect, ScaledViewport};
use crate::local::Local;
use crate::platform::{FONT_ROLES, FontRole, FontRoles, LayoutDirection, RoleFont};
use crate::preferences::TextScaling;
use crate::shape::{Corners, Radius, RoundedRect, Shape};
use crate::units::{Density, Dp, Em, NonNegativeDp, NumberError, Radians, Sp};

mod font_feature;
mod font_weight;

pub use font_feature::{FeatureTag, FontFeature, FontFeatures, UnprintableFeatureTag};
pub use font_weight::FontWeight;

mod line_height;

pub use line_height::LineHeight;

mod icon;

pub use icon::{Icon, IconPath, IconStyle};

mod segment;

pub(crate) use segment::path_points;
pub use segment::{PathSegments, Segment};

mod drawing;

mod fade;

pub use fade::fade_of_opacity;

pub use drawing::Drawing;

mod material;

pub(crate) use material::MaterialCommands;

mod paragraph_direction;

mod builder;
#[cfg(test)]
mod builder_tests;
#[cfg(test)]
pub(crate) mod test_sink;

pub use builder::{ChangeSink, GraftedScene, SceneBuilder, SinkId};

pub mod tree;

mod transform;

pub(crate) use transform::Transform;

pub use crate::brush::Brush;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub enum TextAlignment {
    #[default]
    Start,
    Center,
    End,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HorizontalAlignment {
    Left,
    Center,
    Right,
}

impl TextAlignment {
    #[must_use]
    pub fn horizontal(self, direction: LayoutDirection) -> HorizontalAlignment {
        match (self, direction) {
            (Self::Start, LayoutDirection::LeftToRight)
            | (Self::End, LayoutDirection::RightToLeft) => HorizontalAlignment::Left,
            (Self::Center, _) => HorizontalAlignment::Center,
            (Self::Start, LayoutDirection::RightToLeft)
            | (Self::End, LayoutDirection::LeftToRight) => HorizontalAlignment::Right,
        }
    }

    pub(crate) fn share_of_widening_on_the_left(self, direction: LayoutDirection) -> f64 {
        match self.horizontal(direction) {
            HorizontalAlignment::Left => 0.0,
            HorizontalAlignment::Center => 0.5,
            HorizontalAlignment::Right => 1.0,
        }
    }
}

mod sealed {
    pub trait Sealed {}

    impl Sealed for crate::units::Sp {}

    impl Sealed for crate::units::Dp {}
}

pub trait FontSize: sealed::Sealed + Copy + std::fmt::Debug + PartialEq {
    fn number(self) -> f64;
}

impl FontSize for Sp {
    fn number(self) -> f64 {
        self.get()
    }
}

impl FontSize for Dp {
    fn number(self) -> f64 {
        self.get()
    }
}

#[derive(Clone, Debug, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct TextStyle<S: FontSize = Sp> {
    pub size: S,
    pub color: Color,
    pub family: String,
    pub features: FontFeatures,
    pub weight: FontWeight,
    pub max_lines: Option<usize>,
    pub letter_spacing: Em,
    pub line_height: Option<LineHeight<S>>,
    pub alignment: TextAlignment,
    pub layout_direction: LayoutDirection,
    #[cfg_attr(
        feature = "serde",
        serde(deserialize_with = "crate::encoding::sequence")
    )]
    pub spans: Vec<TextSpan>,
    #[cfg_attr(
        feature = "serde",
        serde(deserialize_with = "crate::encoding::sequence")
    )]
    pub colored_ranges: Vec<ColoredRange>,
}

#[derive(Clone, Debug, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct ColoredRange {
    pub range: std::ops::Range<usize>,
    pub color: Color,
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct TextSpan {
    pub range: std::ops::Range<usize>,
    pub weight: Option<FontWeight>,
    pub italic: bool,
    pub family: Option<String>,
    pub features: Option<FontFeatures>,
}

impl TextSpan {
    #[must_use]
    pub fn weighted(range: std::ops::Range<usize>, weight: FontWeight) -> Self {
        Self {
            range,
            weight: Some(weight),
            italic: false,
            family: None,
            features: None,
        }
    }

    #[must_use]
    pub fn in_font(range: std::ops::Range<usize>, font: &RoleFont) -> Self {
        Self {
            range,
            weight: Some(font.weight),
            italic: false,
            family: Some(font.family.clone()),
            features: Some(font.features.clone()),
        }
    }
}

pub static TEXT_STYLE: Local<TextStyle> = Local::following(|locals| {
    let (size, color) = locals.platform(|platform| (platform.text_size, platform.foreground));
    TextStyle::in_font(locals.get(&FONT_ROLES).get(FontRole::Body), size, color)
});

impl TextStyle {
    pub fn new(family: impl Into<String>, size: Sp, color: Color) -> Self {
        Self {
            size,
            color,
            family: family.into(),
            features: FontFeatures::default(),
            weight: FontWeight::NORMAL,
            max_lines: None,
            letter_spacing: Em::ZERO,
            line_height: None,
            alignment: TextAlignment::Start,
            layout_direction: LayoutDirection::default(),
            spans: Vec::new(),
            colored_ranges: Vec::new(),
        }
    }

    #[must_use]
    pub fn in_font(font: &RoleFont, size: Sp, color: Color) -> Self {
        Self::new(String::new(), size, color).font(font)
    }

    #[must_use]
    pub fn color(mut self, color: Color) -> Self {
        self.color = color;
        self
    }

    #[must_use]
    pub fn font(self, font: &RoleFont) -> Self {
        Self {
            family: font.family.clone(),
            features: font.features.clone(),
            weight: font.weight,
            ..self
        }
    }

    #[must_use]
    pub fn role(self, roles: &FontRoles, role: FontRole) -> Self {
        self.font(roles.get(role))
    }

    #[must_use]
    pub fn features(mut self, features: impl Into<FontFeatures>) -> Self {
        self.features = features.into();
        self
    }

    #[must_use]
    pub fn weight(mut self, weight: FontWeight) -> Self {
        self.weight = weight;
        self
    }

    #[must_use]
    pub fn size(mut self, size: Sp) -> Self {
        self.size = size;
        self
    }

    #[must_use]
    pub fn letter_spacing(mut self, spacing: Em) -> Self {
        self.letter_spacing = spacing;
        self
    }

    pub fn line_height(mut self, line_height: Sp) -> Result<Self, NumberError> {
        self.line_height = Some(LineHeight::try_new(line_height)?);
        Ok(self)
    }

    #[must_use]
    pub fn resolve(self, scaling: &TextScaling) -> TextStyle<Dp> {
        let size = scaling.to_dp(self.size);
        TextStyle {
            size,
            line_height: (self.line_height).and_then(|height| height.rescale(self.size, size)),
            color: self.color,
            family: self.family,
            features: self.features,
            weight: self.weight,
            max_lines: self.max_lines,
            letter_spacing: self.letter_spacing,
            alignment: self.alignment,
            layout_direction: self.layout_direction,
            spans: self.spans,
            colored_ranges: self.colored_ranges,
        }
    }

    #[must_use]
    pub fn resolve_unscaled(self) -> TextStyle<Dp> {
        self.resolve(&TextScaling::default())
    }
}

impl TextStyle<Dp> {
    pub(crate) fn set_size(&mut self, size: Dp) {
        self.line_height = (self.line_height).and_then(|height| height.rescale(self.size, size));
        self.size = size;
    }
}

pub const ELLIPSIS: &str = "…";

#[derive(Clone, Copy, Debug, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct Affine {
    pub xx: f64,
    pub xy: f64,
    pub yx: f64,
    pub yy: f64,
    pub translation: Point,
}

impl Affine {
    pub const IDENTITY: Self = Self {
        xx: 1.0,
        xy: 0.0,
        yx: 0.0,
        yy: 1.0,
        translation: Point::new(Dp::ZERO, Dp::ZERO),
    };

    #[must_use]
    pub fn translate(offset: Point) -> Self {
        Self {
            translation: offset,
            ..Self::IDENTITY
        }
    }

    #[must_use]
    pub fn scale(x: f64, y: f64) -> Self {
        Self {
            xx: x,
            yy: y,
            ..Self::IDENTITY
        }
    }

    #[must_use]
    pub fn rotate(radians: f64) -> Self {
        let (sin, cos) = radians.sin_cos();
        Self {
            xx: cos,
            xy: -sin,
            yx: sin,
            yy: cos,
            translation: Point::default(),
        }
    }

    #[must_use]
    pub fn rotate_about(pivot: Point, angle: Radians) -> Self {
        Self::translate(pivot)
            .then(Self::rotate(angle.get()))
            .then(Self::translate(Point::new(-pivot.x, -pivot.y)))
    }

    #[must_use]
    pub fn shrink_about(pivot: Point, factor: f64) -> Self {
        let factor = factor.clamp(0.0, 1.0);
        Self::translate(pivot)
            .then(Self::scale(factor, factor))
            .then(Self::translate(Point::new(-pivot.x, -pivot.y)))
    }

    #[must_use]
    pub fn translated(self, offset: Point) -> Self {
        Self {
            translation: self.translation.offset(offset.x, offset.y),
            ..self
        }
    }

    #[must_use]
    pub fn then(self, inner: Self) -> Self {
        Self {
            xx: self.xx * inner.xx + self.xy * inner.yx,
            xy: self.xx * inner.xy + self.xy * inner.yy,
            yx: self.yx * inner.xx + self.yy * inner.yx,
            yy: self.yx * inner.xy + self.yy * inner.yy,
            translation: self.map_point(inner.translation),
        }
    }

    #[must_use]
    pub fn map_point(self, point: Point) -> Point {
        Point::new(
            point.x * self.xx + point.y * self.xy + self.translation.x,
            point.x * self.yx + point.y * self.yy + self.translation.y,
        )
    }

    #[must_use]
    pub fn map_rect(self, rect: Rect) -> Rect {
        if let Some(transform) = Transform::try_of(self)
            && transform.scale.x >= 0.0
            && transform.scale.y >= 0.0
        {
            return transform.rect(rect);
        }
        let corners = [
            self.map_point(Point::new(rect.x, rect.y)),
            self.map_point(Point::new(rect.x + rect.width, rect.y)),
            self.map_point(Point::new(rect.x, rect.y + rect.height)),
            self.map_point(Point::new(rect.x + rect.width, rect.y + rect.height)),
        ];
        let min_x = corners.iter().fold(Dp::INFINITY, |min, p| min.min(p.x));
        let min_y = corners.iter().fold(Dp::INFINITY, |min, p| min.min(p.y));
        let max_x = corners.iter().fold(-Dp::INFINITY, |max, p| max.max(p.x));
        let max_y = corners.iter().fold(-Dp::INFINITY, |max, p| max.max(p.y));
        Rect::new(min_x, min_y, max_x - min_x, max_y - min_y)
    }

    #[must_use]
    pub fn inverse(self) -> Option<Self> {
        let Self {
            xx,
            xy,
            yx,
            yy,
            translation,
        } = self;
        let determinant = xx * yy - xy * yx;
        if determinant == 0.0 || !determinant.is_finite() {
            return None;
        }
        let inverse = Self {
            xx: yy / determinant,
            xy: -xy / determinant,
            yx: -yx / determinant,
            yy: xx / determinant,
            translation: Point::new(
                -(translation.x * yy - translation.y * xy) / determinant,
                -(-translation.x * yx + translation.y * xx) / determinant,
            ),
        };
        let finite = inverse.xx.is_finite()
            && inverse.xy.is_finite()
            && inverse.yx.is_finite()
            && inverse.yy.is_finite()
            && inverse.translation.x.is_finite()
            && inverse.translation.y.is_finite();
        finite.then_some(inverse)
    }

    #[must_use]
    pub fn is_rigid(self) -> bool {
        let finite = self.xx.is_finite()
            && self.xy.is_finite()
            && self.yx.is_finite()
            && self.yy.is_finite()
            && self.translation.x.is_finite()
            && self.translation.y.is_finite();
        if !finite {
            return false;
        }
        let (same, flipped) = self.linear_parts();
        flipped <= RIGID_TOLERANCE && (same - 1.0).abs() <= RIGID_TOLERANCE
    }

    #[must_use]
    pub fn stretch(self) -> f64 {
        let (same, flipped) = self.linear_parts();
        same + flipped
    }

    fn linear_parts(self) -> (f64, f64) {
        let Self { xx, xy, yx, yy, .. } = self;
        let same = f64::midpoint(xx, yy).hypot(f64::midpoint(yx, -xy));
        let flipped = f64::midpoint(xx, -yy).hypot(f64::midpoint(yx, xy));
        (same, flipped)
    }
}

const RIGID_TOLERANCE: f64 = 4.0 * f64::EPSILON;

impl PixelScale {
    #[must_use]
    pub fn dp_to_output(self, density: Density) -> Affine {
        let ratios = self.ratios();
        Affine::scale(density.get() * ratios.x, density.get() * ratios.y)
    }
}

impl ScaledViewport {
    #[must_use]
    pub fn dp_to_output(self) -> Affine {
        self.scale.dp_to_output(self.viewport.density)
    }
}

#[derive(Clone, Debug, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub enum DrawCommand {
    Save,
    Restore,
    Clip {
        rect: Rect,
        corners: Corners<Radius>,
    },
    Opacity(f64),
    OpacityLayer {
        alpha: f64,
        bounds: Rect,
    },
    Transform(Affine),
    EffectLayer {
        bounds: Rect,
        blend: BlendMode,
        blur: NonNegativeDp,
        filter: Option<SourceFilter>,
    },
    Backdrop {
        shape: Shape,
        effect: Backdrop,
    },
    Shadow {
        shape: Shape,
        shadow: Shadow,
    },
    Stroke {
        shape: Shape,
        stroke: Stroke,
    },
    Fill {
        shape: Shape,
        brush: Brush,
    },
    ShaderFill {
        shape: RoundedRect,
        fill: ShaderFill,
    },
    Circle {
        center: Point,
        radius: Dp,
        brush: Brush,
    },
    Path {
        start: Point,
        segments: PathSegments,
        closed: bool,
        brush: Brush,
        stroke: Option<Dp>,
    },
    Text {
        text: String,
        rect: Rect,
        style: Box<TextStyle<Dp>>,
    },
    PrivateText {
        text: crate::protected_text::PrivateText,
        rect: Rect,
        style: Box<TextStyle<Dp>>,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum SaveStackChange {
    Push,
    Pop,
    Unchanged,
}

impl DrawCommand {
    pub(crate) fn save_stack_change(&self) -> SaveStackChange {
        match self {
            Self::Save
            | Self::Opacity(_)
            | Self::OpacityLayer { .. }
            | Self::EffectLayer { .. } => SaveStackChange::Push,
            Self::Restore => SaveStackChange::Pop,
            Self::Clip { .. }
            | Self::Transform(_)
            | Self::Backdrop { .. }
            | Self::Shadow { .. }
            | Self::Stroke { .. }
            | Self::Fill { .. }
            | Self::ShaderFill { .. }
            | Self::Circle { .. }
            | Self::Path { .. }
            | Self::Text { .. }
            | Self::PrivateText { .. } => SaveStackChange::Unchanged,
        }
    }

    #[must_use]
    pub fn is_transient(&self) -> bool {
        matches!(self, Self::PrivateText { .. })
    }

    #[must_use]
    pub fn is_structural(&self) -> bool {
        matches!(
            self,
            Self::Save
                | Self::Restore
                | Self::Opacity(_)
                | Self::OpacityLayer { .. }
                | Self::Transform(_)
                | Self::Clip { .. }
                | Self::EffectLayer { .. }
        )
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct DrawContext {
    pub text_scaling: TextScaling,
}

#[cfg(test)]
mod tests;
