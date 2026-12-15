// SPDX-License-Identifier: GPL-3.0-only

mod bound_external;
mod buffer;
mod buffer_offset_alignment;
mod color_format;
mod commands;
mod descriptor;
mod device;
mod device_identity;
mod device_queue;
mod discardable_image;
mod dma_buf;
mod drawn_pipelines;
mod error;
mod export;
mod extensions;
mod external_release;
mod external_sampler;
mod fd;
mod feature_requests;
mod foreign_memory;
mod host_image;
mod image;
mod image_memory;
mod image_support;
mod image_view;
mod instance;
mod layout_access;
mod lent_release;
mod memory_type;
mod offered_device;
mod ownership;
mod physical;
mod pipeline;
mod pipeline_cache;
mod recordable_image;
mod render_pass;
mod render_target_claim;
mod sampler_conversion;
mod shader;
mod shader_calibration;
mod signaled_semaphore;
mod submission;
mod surface;
mod swapchain;
mod sync;
mod timer;
mod wayland;

#[cfg(test)]
mod tests;

pub use bound_external::BoundExternalImage;
pub use buffer::{Buffer, BufferDescription, BufferError, BufferMemoryKind, BufferUse, BufferUses};
pub use buffer_offset_alignment::BufferOffsetAlignment;
pub use color_format::ColorFormat;
pub use commands::{
    BufferRangeCopy, Commands, CopyError, CopyExtent, CopyRegion, ExternalBindings, ImageState,
    QueueFamily, QueuedTarget, Recorded, Recording, RenderPassRecording, RenderTarget,
    RenderTargetError, ResidentImage, Submitted,
};
pub use descriptor::{
    DescriptorBinding, DescriptorError, DescriptorKind, DescriptorPool, DescriptorSet,
    DescriptorSetLayout, ImmutablySampled, SampledLayout,
};
pub use device::{Device, DeviceRequest, HostDevice, MemoryInUse};
pub use device_identity::DeviceIdentity;
pub use device_queue::{DeviceQueue, GpuProgress, SubmissionId, WatchedStatus};
pub use discardable_image::DiscardableImage;
pub use dma_buf::{
    DMA_BUF_EXTENSIONS, DRM_FORMAT_MOD_LINEAR, DmaBufAccess, DmaBufBuffer, DmaBufError,
    DmaBufLayout, DmaBufPlan, DmaBufPlane,
};
pub use drawn_pipelines::{OfferedDrawnPipelines, RecordedDrawnPipelines};
pub use error::Error;
pub use export::{ExportableImage, OpaqueFdExport};
pub use extensions::{ExtensionSet, Extensions};
pub use external_release::{ExternalRelease, HeldImage, ImportedImage, PendingExternalRelease};
pub use external_sampler::{ExternalSampler, ExternalSampling};
pub use feature_requests::{DeviceFeatureRequests, RequestableFeature};
pub use foreign_memory::{
    ForeignFormat, ForeignMemory, ForeignMemoryDescription, ForeignSampling, ImportableForeign,
};
pub use host_image::{HostImage, HostOwnedImage};
pub use image::{Image, ImageDescription, ImageFormat};
pub use image_view::{ImageView, Sampler, ViewError};
pub use instance::{HostInstance, Instance, InstanceRequest};
pub use lent_release::{LentRelease, PendingReturn, ReleaseLender};
pub use offered_device::OfferedDevice;
pub use ownership::KeepAlive;
pub use physical::{
    DeviceFeature, DrmRenderNode, Features, HeapBudget, MemoryBudgetSupport, PhysicalDevice,
};
pub use pipeline::{
    Blend, BlendEquation, BlendFactor, BlendOp, GraphicsPipeline, GraphicsPipelineSpec,
    PipelineError, PipelineLayout, PushConstantRange,
};
pub use pipeline_cache::{
    OfferedPipelineCache, PipelineCache, PipelineCacheMerge, PipelineCacheRef, WorkerPipelineCache,
};
pub use recordable_image::{RecordableImage, RecordedImage};
pub use render_pass::{
    AttachmentLayout, AttachmentLoad, ColorAttachment, Framebuffer, PassError, RenderPass,
    RenderTargetFramebuffer,
};
pub use sampler_conversion::{ConversionKey, SamplerConversion};
pub use shader::{
    CombineSamplerError, ImageSamplerPair, PairRole, RelaxPrecisionError, ResourceSlot,
    ShaderError, ShaderModule, ShaderPrecision, ShaderStage, ShaderStages, ValidatedShaderWords,
};
pub use shader_calibration::{MeasuredShaderCalibration, OfferedShaderCalibration, ShaderProbes};
pub use signaled_semaphore::SignaledSemaphore;
pub use submission::{Submission, SyncFdSignal};
pub use surface::{Presentation, Surface, SwapchainImageAccess, Window};
pub use swapchain::{
    AcquiredImage, Acquisition, Chromaticity, FinishedDrawing, Fit, ImageUsageSupport,
    MasteringDisplay, PastPresentationTiming, PresentTiming, Presented, Swapchain,
    SwapchainProperty, SwapchainRequest,
};
pub use sync::{Semaphore, Status};
pub use timer::{GpuTimer, SpanEdge, SpanTime, TimestampClock};
pub use wayland::{WaylandDisplay, WaylandWindow};
