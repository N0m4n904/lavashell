// SPDX-License-Identifier: GPL-3.0-only
#![forbid(unsafe_code)]

mod backend;
mod color;
mod dma_buf_streams;
mod error;
mod native_display;
pub mod register;
mod state;
mod stream;
pub mod vulkan;
mod wayland_presentation;

pub use backend::{HeadlessBackend, VulkanBackend, VulkanWindow};
pub use dma_buf_streams::{DmaBufStreamError, DmaBufStreams};
pub use error::Error;
pub use lavashell_vulkan::SwapchainImageAccess;
pub use state::{
    CommitError, DrawError, FrameError, RendererState, SceneSetup, StartError, StateError,
};
pub use stream::{NoStreams, RendererStreams};
pub use vulkan::{
    Completion, EmbeddedVulkanRenderer, ExternalImage, ForeignImport, ForeignImporter,
    HeadlessPresentation, PresentationBackend, SampledMemory, SurfaceTarget, VulkanRenderer,
};

#[cfg(test)]
mod test_cache_store;
#[cfg(test)]
mod test_error;
#[cfg(test)]
mod test_foreign;
#[cfg(test)]
mod test_presenting;
