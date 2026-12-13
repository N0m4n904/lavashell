// SPDX-License-Identifier: GPL-3.0-only
use bytemuck::{Pod, Zeroable};

pub type Words = [u32; 4];

#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Pod, Zeroable)]
pub struct InstanceRecord {
    pub quad: [f32; 4],
    pub clip_bounds: [f32; 4],
    pub color: [f32; 4],
    pub shape: [u32; 4],
    pub clips: [u32; 4],
    pub paint: [u32; 4],
    pub paint_x: [f32; 4],
    pub paint_y: [f32; 4],
    pub placement: [u32; 4],
}

#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Pod, Zeroable)]
pub struct PlacementRecord {
    pub offset: [i32; 4],
    pub clips: [u32; 4],
    pub clip_bounds: [f32; 4],
}

#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Pod, Zeroable)]
pub struct DrawConstants {
    pub viewport: [f32; 2],
    pub blend: u32,
    pub layer_upsample: u32,
    pub layer_offset: [i32; 2],
    pub layer_valid_min: [i32; 2],
    pub layer_valid_max: [i32; 2],
    pub layer_source_size: [i32; 2],
    pub layer_source_origin: [i32; 2],
    pub size_alignment: [u32; 2],
}

#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Pod, Zeroable)]
pub struct BlurConstants {
    pub source_offset: [i32; 2],
    pub source_size: [i32; 2],
    pub valid_min: [i32; 2],
    pub valid_max: [i32; 2],
    pub destination_offset: [i32; 2],
    pub edge: u32,
    pub first_weight: u32,
    pub radius: u32,
    pub size_alignment: u32,
    pub tail_alignment: [u32; 2],
}

#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Pod, Zeroable)]
pub struct LevelConstants {
    pub source_offset: [u32; 2],
    pub source_size: [u32; 2],
    pub destination_offset: [u32; 2],
    pub destination_size: [u32; 2],
}

#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Pod, Zeroable)]
pub struct ShadowMaskConstants {
    pub caster: [f32; 4],
    pub upper_corners: [f32; 4],
    pub lower_corners: [f32; 4],
    pub x_map: [f32; 4],
    pub y_map: [f32; 4],
    pub cell_offset: [u32; 2],
    pub step: [u32; 2],
}

#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Pod, Zeroable)]
pub struct EncodeConstants {
    pub working_to_output: [[f32; 4]; 3],
    pub code_steps: [f32; 2],
    pub transfer: u32,
    pub channels: u32,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Pod, Zeroable)]
pub struct DecodeConstants {
    pub clear: [f32; 4],
    pub output_to_working: [[f32; 4]; 3],
    pub transfer: u32,
    pub alignment_padding: [u32; 3],
}

#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Pod, Zeroable)]
pub struct AxisRrectRecord {
    pub bounds: [f32; 4],
    pub top_radii: [f32; 4],
    pub bottom_radii: [f32; 4],
}

#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Pod, Zeroable)]
pub struct CountedRecordHeader {
    pub bounds: [f32; 4],
    pub count: [u32; 4],
}

#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Pod, Zeroable)]
pub struct OutlinePieceRecord {
    pub rows_side_x: [f32; 4],
    pub tail: [f32; 4],
}

#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Pod, Zeroable)]
pub struct ShadowRecord {
    pub x_row: [f32; 4],
    pub y_row: [f32; 4],
    pub caster: [f32; 4],
    pub upper_corners: [f32; 4],
    pub lower_corners: [f32; 4],
}

#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Pod, Zeroable)]
pub struct BilinearMaskRecord {
    pub tile: [u32; 4],
    pub mapping: [f32; 4],
}

#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Pod, Zeroable)]
pub struct AffineMaskRecord {
    pub tile: [u32; 4],
    pub map_x: [f32; 4],
    pub map_y: [f32; 4],
}

#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Pod, Zeroable)]
pub struct FieldHeaderRecord {
    pub counts: [u32; 4],
    pub grid_blend: [f32; 4],
    pub area: [u32; 4],
    pub levels: [f32; 4],
    pub x_row: [f32; 4],
    pub y_row: [f32; 4],
    pub extent: [f32; 4],
    pub bounds: [f32; 4],
}

#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Pod, Zeroable)]
pub struct FieldMemberRecord {
    pub reach: [f32; 4],
    pub kind: [u32; 4],
    pub area: [u32; 4],
    pub shape: [f32; 4],
    pub radii: [f32; 4],
    pub hole: [f32; 4],
    pub hole_radii: [f32; 4],
}

#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Pod, Zeroable)]
pub struct GradientHeader {
    pub codes: [u32; 4],
    pub stops: [u32; 4],
    pub first: [f32; 4],
    pub second: [f32; 4],
}

#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Pod, Zeroable)]
pub struct ProgramCallRecord {
    pub local_x: [f32; 4],
    pub local_y: [f32; 4],
    pub data: [u32; 4],
}

#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Pod, Zeroable)]
pub struct GradientStopRecord {
    pub coordinates: [f32; 4],
    pub premultiplied: [f32; 4],
    pub position: [f32; 4],
}

#[must_use]
pub const fn words_of<Record>() -> usize {
    size_of::<Record>() / size_of::<Words>()
}

pub const BLOCK_WORDS: usize = words_of::<InstanceRecord>();
