// SPDX-License-Identifier: GPL-3.0-only
#![cfg(target_arch = "wasm32")]
#![forbid(unsafe_code)]

pub mod register;

mod backend;
mod blend_state;
mod draw;
mod error;
mod frame_constants;
mod frame_passes;
mod glyph_pages;
mod growing_buffer;
mod instance_buffer;
mod join_all;
mod layouts;
mod offered_pipelines;
mod output_encode;
mod pipelines;
mod recorder;
mod render_target;
mod shader_modules;
mod shadow_masks;
mod steps;
mod surface_state;
mod texture_groups;
mod textures;
mod uploaded_images;
mod uploads;
mod view_identity;

pub use backend::WebGpuDrawBackend;
pub use error::{BackendStep, WebGpuDrawError};
pub use offered_pipelines::OfferedWebGpuPipelines;
pub use pipelines::WebGpuPipelines;
pub use render_target::{TargetPixels, WebGpuRenderTarget};

pub const BACKEND_NAME: &str = "webgpu";
