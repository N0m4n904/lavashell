// SPDX-License-Identifier: GPL-3.0-only
#![forbid(unsafe_code)]

mod buffer_capacity;
mod cost_table;
mod draw_clusters;
mod error;
mod frame_cpu_time;
mod frame_inputs;
mod glyph_pages;
mod held_images;
mod instance_space;
mod output_constants;
mod packing;
mod pass_constants;
mod pixel_ranges;
mod scratch_size;
mod staged_bytes;
mod step_walker;
mod steps;
mod uploaded_images;
mod valid_pixels;
mod word_space;
mod working_targets;
mod workload;

pub use buffer_capacity::{BufferGrowth, BufferRoom, CapacityLimit, HeldBuffer, ReservedSpace};
pub use cost_table::CostTable;
pub use error::{CountedValue, GpuDrawError};
pub use frame_cpu_time::frame_cpu_time;
pub use frame_inputs::{
    BoundExternalImages, ExternalSamplingKey, ProgramSupport, RootInputs, SampledExternal,
    TexelExtent,
};
pub use glyph_pages::{
    AtlasPage, GlyphPages, MaskUpload, ShadowMaskPage, ShadowMaskRender, group_shadow_masks_by_page,
};
pub use held_images::HeldImages;
pub use instance_space::InstanceSpace;
pub use output_constants::{decode_constants, encode_constants};
pub use packing::{
    FrameData, FrameShading, PathTileCache, PieceRouting, SurfacePacking, TimedSpan, WorkingSpace,
};
pub use pass_constants::{
    BlurScale, BlurSourceWindow, SampledWindow, UpsampledLayer, draw_constants, signed_coordinate,
};
pub use pixel_ranges::covering;
pub use staged_bytes::{
    MaskStaging, SpaceWrite, StagedBytes, StagedTexels, TexelStaging, staged_byte_range,
};
pub use step_walker::{
    BlurDraw, CopyOutside, DrawInputs, PassLoad, RenderedPass, SampledLayer, ScratchSlot,
    StepRecorder, StepWalker, WorkingImages,
};
pub use steps::{
    BackdropBatch, BackdropDraw, BlurJob, BlurPass, DrawRun, FadeBelow, GeometryRun, ImageTexture,
    PassClear, PassStart, ProgramSight, RootStart, Shading, SightBlur, Step,
};
pub use uploaded_images::{
    FrameImages, ImageKey, ImageLevels, ImageUse, LevelPlace, UploadedImages,
};
pub use word_space::narrow_to_f32;
pub use working_targets::{WorkingTargetSource, WorkingTargets};
pub use workload::{DrawnShading, WorkloadTracker};
