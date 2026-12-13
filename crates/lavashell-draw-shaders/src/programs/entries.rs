// SPDX-License-Identifier: GPL-3.0-only
use crate::blend_route::{BlendRoute, Coverage, DualSource};
use lavashell_draw::{BlendMode, ProgramInput};
use lavashell_enum_values::enum_with_values;

pub const COVER_VERTEX_ENTRY: &str = "vs_cover";
pub(crate) const VS_SHAPE_ENTRY: &str = "vs_shape";
pub(crate) const VS_GLYPH_ENTRY: &str = "vs_glyph";
pub(crate) const VS_LAYER_ENTRY: &str = "vs_layer";
pub(crate) const VS_RAMP_ENTRY: &str = "vs_ramp";
pub(crate) const VS_GLYPH_RAMP_ENTRY: &str = "vs_glyph_ramp";
pub const VS_INDEXED_ENTRY: &str = "vs_indexed";
pub const ENCODE_ENTRY: &str = "fs_encode";
pub const DECODE_ENTRY: &str = "fs_decode";
pub const FILL_ENTRY: &str = "fs_fill";
pub const COPY_ENTRY: &str = "fs_copy";
pub const HALVE_LEVEL_ENTRY: &str = "fs_halve_level";
pub const PLACE_LEVEL_ENTRY: &str = "fs_place_level";
pub const SHADOW_MASK_ENTRY: &str = "fs_shadow_mask";

enum_with_values! {
    #[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
    pub enum Brushing {
        Shape,
        Layer,
        Glyph,
        Image,
        GlyphImage,
        Ramp,
        GlyphRamp,
    }

    pub const ALL;
}

enum_with_values! {
    #[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
    pub enum ExternalBrushing {
        Image,
        GlyphImage,
    }

    pub const ALL;
}

enum_with_values! {
    #[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
    pub enum ProgramBrushing {
        Shape,
        GlyphMask,
        Covered,
    }

    pub const ALL;
}

enum_with_values! {
    #[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
    pub enum BlurOutput {
        Float16,
        Unorm8,
    }

    pub const ALL;
}

enum_with_values! {
    #[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
    pub enum BlurStep {
        Downsample,
        Downsample4,
        ConvolveRows,
        ConvolveColumns,
        Convolve2d,
        Upsample,
        Upsample4,
    }

    pub const ALL;
}

impl Brushing {
    #[must_use]
    pub const fn sampling(mask: bool, image: bool) -> Self {
        match (mask, image) {
            (false, false) => Self::Shape,
            (true, false) => Self::Glyph,
            (false, true) => Self::Image,
            (true, true) => Self::GlyphImage,
        }
    }

    #[must_use]
    pub const fn vertex_entry(self) -> &'static str {
        match self {
            Self::Shape => VS_SHAPE_ENTRY,
            Self::Glyph => VS_GLYPH_ENTRY,
            Self::Layer => VS_LAYER_ENTRY,
            Self::Ramp => VS_RAMP_ENTRY,
            Self::GlyphRamp => VS_GLYPH_RAMP_ENTRY,
            Self::Image | Self::GlyphImage => VS_INDEXED_ENTRY,
        }
    }

    #[must_use]
    pub const fn fragment_entry(self, route: BlendRoute) -> &'static str {
        match (self, route) {
            (Self::Shape, BlendRoute::Overwrite | BlendRoute::SingleSource(BlendMode::SrcOver)) => {
                "fs_shape_over"
            }
            (Self::Shape, BlendRoute::SingleSource(_)) => "fs_shape_single",
            (Self::Shape, BlendRoute::DualSource(_)) => "fs_shape_dual",
            (Self::Shape, BlendRoute::DestinationRead) => "fs_shape_read",
            (Self::Layer, BlendRoute::Overwrite | BlendRoute::SingleSource(BlendMode::SrcOver)) => {
                "fs_layer_over"
            }
            (Self::Layer, BlendRoute::SingleSource(_)) => "fs_layer_single",
            (Self::Layer, BlendRoute::DualSource(_)) => "fs_layer_dual",
            (Self::Layer, BlendRoute::DestinationRead) => "fs_layer_read",
            (Self::Glyph, BlendRoute::Overwrite | BlendRoute::SingleSource(BlendMode::SrcOver)) => {
                "fs_glyph_over"
            }
            (Self::Glyph, BlendRoute::SingleSource(_)) => "fs_glyph_single",
            (Self::Glyph, BlendRoute::DualSource(_)) => "fs_glyph_dual",
            (Self::Glyph, BlendRoute::DestinationRead) => "fs_glyph_read",
            (Self::Image, BlendRoute::Overwrite | BlendRoute::SingleSource(BlendMode::SrcOver)) => {
                "fs_image_over"
            }
            (Self::Image, BlendRoute::SingleSource(_)) => "fs_image_single",
            (Self::Image, BlendRoute::DualSource(_)) => "fs_image_dual",
            (Self::Image, BlendRoute::DestinationRead) => "fs_image_read",
            (
                Self::GlyphImage,
                BlendRoute::Overwrite | BlendRoute::SingleSource(BlendMode::SrcOver),
            ) => "fs_glyph_image_over",
            (Self::GlyphImage, BlendRoute::SingleSource(_)) => "fs_glyph_image_single",
            (Self::GlyphImage, BlendRoute::DualSource(_)) => "fs_glyph_image_dual",
            (Self::GlyphImage, BlendRoute::DestinationRead) => "fs_glyph_image_read",
            (Self::Ramp, BlendRoute::Overwrite | BlendRoute::SingleSource(BlendMode::SrcOver)) => {
                "fs_ramp_over"
            }
            (Self::Ramp, BlendRoute::SingleSource(_)) => "fs_ramp_single",
            (Self::Ramp, BlendRoute::DualSource(_)) => "fs_ramp_dual",
            (Self::Ramp, BlendRoute::DestinationRead) => "fs_ramp_read",
            (
                Self::GlyphRamp,
                BlendRoute::Overwrite | BlendRoute::SingleSource(BlendMode::SrcOver),
            ) => "fs_glyph_ramp_over",
            (Self::GlyphRamp, BlendRoute::SingleSource(_)) => "fs_glyph_ramp_single",
            (Self::GlyphRamp, BlendRoute::DualSource(_)) => "fs_glyph_ramp_dual",
            (Self::GlyphRamp, BlendRoute::DestinationRead) => "fs_glyph_ramp_read",
        }
    }
}

impl ExternalBrushing {
    #[must_use]
    pub const fn fragment_entry(self, route: BlendRoute) -> &'static str {
        match (self, route) {
            (Self::Image, BlendRoute::Overwrite | BlendRoute::SingleSource(_)) => {
                "fs_external_image_single"
            }
            (Self::Image, BlendRoute::DualSource(_)) => "fs_external_image_dual",
            (Self::Image, BlendRoute::DestinationRead) => "fs_external_image_read",
            (Self::GlyphImage, BlendRoute::Overwrite | BlendRoute::SingleSource(_)) => {
                "fs_external_glyph_image_single"
            }
            (Self::GlyphImage, BlendRoute::DualSource(_)) => "fs_external_glyph_image_dual",
            (Self::GlyphImage, BlendRoute::DestinationRead) => "fs_external_glyph_image_read",
        }
    }
}

impl ProgramBrushing {
    #[must_use]
    pub const fn of_input(input: ProgramInput) -> &'static [Self] {
        match input {
            ProgramInput::Absent => &[Self::Covered],
            ProgramInput::Image => &[Self::Shape, Self::GlyphMask],
        }
    }

    #[must_use]
    pub const fn blend(self) -> BlendMode {
        match self {
            Self::Shape | Self::GlyphMask => BlendMode::Src,
            Self::Covered => BlendMode::SrcOver,
        }
    }

    const fn coverage(self) -> Coverage {
        match self {
            Self::Shape | Self::Covered => Coverage::Shared,
            Self::GlyphMask => Coverage::PerChannel,
        }
    }

    #[must_use]
    pub fn route(self, dual_source: DualSource) -> BlendRoute {
        dual_source.route(self.blend(), self.coverage())
    }

    #[must_use]
    pub const fn fragment_entry(self, route: BlendRoute) -> &'static str {
        match (self, route) {
            (Self::Shape, BlendRoute::Overwrite | BlendRoute::SingleSource(_)) => {
                "fs_program_single"
            }
            (Self::Shape, BlendRoute::DualSource(_)) => "fs_program_dual",
            (Self::Shape, BlendRoute::DestinationRead) => "fs_program_read",
            (Self::GlyphMask, BlendRoute::Overwrite | BlendRoute::SingleSource(_)) => {
                "fs_masked_program_single"
            }
            (Self::GlyphMask, BlendRoute::DualSource(_)) => "fs_masked_program_dual",
            (Self::GlyphMask, BlendRoute::DestinationRead) => "fs_masked_program_read",
            (Self::Covered, _) => "fs_covered_program",
        }
    }
}

impl BlurStep {
    #[must_use]
    pub const fn fragment_entry(self) -> &'static str {
        match self {
            Self::Downsample => "fs_downsample",
            Self::Downsample4 => "fs_downsample_4",
            Self::ConvolveRows => "fs_convolve_rows",
            Self::ConvolveColumns => "fs_convolve_columns",
            Self::Convolve2d => "fs_convolve_2d",
            Self::Upsample => "fs_upsample",
            Self::Upsample4 => "fs_upsample_4",
        }
    }
}
