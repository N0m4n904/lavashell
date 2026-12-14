// SPDX-License-Identifier: GPL-3.0-only
use crate::error::{BackendStep, VulkanDrawError};
use crate::frame_slots::FrameSlots;
use crate::glyph_pages::SurfaceGlyphs;
use crate::instance_buffer::{DeviceInstanceSpace, device_instance_space};
use crate::pipelines::{Pipelines, RenderPasses, TargetFormat};
use crate::sampled_state::SAMPLED;
use crate::steps::Step;
use crate::uploaded_images::UploadedImage;
use ash::vk;
use lavashell_draw_gpu::{HeldImages, PathTileCache, WorkingTargetSource, WorkingTargets};
use lavashell_vulkan::{
    ColorFormat, Device, DeviceQueue, Framebuffer, Image, ImageDescription, ImageView, Recording,
    RenderPass, ResidentImage,
};
use std::sync::Arc;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum ResidentRootSpace {
    #[default]
    Empty,
    Rec2020,
    DirectTarget(TargetFormat),
}

pub(crate) struct TargetImage {
    loading: Arc<Framebuffer>,
    clearing: Arc<Framebuffer>,
    discarding: Arc<Framebuffer>,
}

pub(crate) struct ScratchTarget {
    resident: ResidentImage,
    framebuffer: Arc<Framebuffer>,
}

pub(crate) struct SurfaceImages {
    extent: vk::Extent2D,
    working: WorkingTargets<ResidentTarget, ScratchTarget>,
    srgb_working: Option<(TargetFormat, WorkingTargets<ResidentTarget, ScratchTarget>)>,
    glyphs: SurfaceGlyphs,
    held: HeldImages<UploadedImage>,
}

pub(crate) struct ResidentTarget {
    resident: ResidentImage,
    target: TargetImage,
}

struct SurfaceTargetSource<'surface> {
    device: &'surface Arc<Device>,
    pipelines: &'surface Pipelines,
    extent: vk::Extent2D,
    format: TargetFormat,
}

pub(crate) struct SurfaceState {
    pub(crate) root: ResidentTarget,
    pub(crate) resident: ResidentRootSpace,
    pub(crate) images: SurfaceImages,
    pub(crate) slots: FrameSlots,
    pub(crate) space: DeviceInstanceSpace,
    pub(crate) path_tiles: PathTileCache,
}

pub(crate) const TRANSPARENT: vk::ClearColorValue = vk::ClearColorValue { float32: [0.0; 4] };

const TARGET_USAGE: vk::ImageUsageFlags = vk::ImageUsageFlags::from_raw(
    vk::ImageUsageFlags::COLOR_ATTACHMENT.as_raw()
        | vk::ImageUsageFlags::SAMPLED.as_raw()
        | vk::ImageUsageFlags::TRANSFER_DST.as_raw(),
);

pub(crate) fn created<T, E: Into<lavashell_vulkan::Error>>(
    result: Result<T, E>,
) -> Result<T, VulkanDrawError> {
    result.map_err(VulkanDrawError::at(BackendStep::CreateSurfaceImages))
}

fn cleared_resident(
    device: &Arc<Device>,
    format: ColorFormat,
    extent: vk::Extent2D,
    usage: vk::ImageUsageFlags,
    resting: vk::ImageLayout,
) -> Result<ResidentImage, VulkanDrawError> {
    let description = ImageDescription {
        format: format.format(),
        extent,
        usage,
    };
    created(ResidentImage::cleared(
        device,
        &description,
        resting,
        TRANSPARENT,
    ))
}

fn framebuffer(
    pass: &Arc<RenderPass>,
    view: &Arc<ImageView>,
) -> Result<Arc<Framebuffer>, VulkanDrawError> {
    created(Framebuffer::new(pass, view))
}

impl TargetImage {
    pub(crate) fn of(passes: &RenderPasses, image: &Arc<Image>) -> Result<Self, VulkanDrawError> {
        let view = created(ImageView::new(image))?;
        Ok(Self {
            loading: framebuffer(&passes.loading, &view)?,
            clearing: framebuffer(&passes.clearing, &view)?,
            discarding: framebuffer(&passes.discarding, &view)?,
        })
    }

    pub(crate) fn image(&self) -> &Arc<Image> {
        self.loading.view().image()
    }

    pub(crate) fn view(&self) -> &Arc<ImageView> {
        self.loading.view()
    }

    pub(crate) const fn loading(&self) -> &Arc<Framebuffer> {
        &self.loading
    }

    pub(crate) const fn clearing(&self) -> &Arc<Framebuffer> {
        &self.clearing
    }

    pub(crate) const fn discarding(&self) -> &Arc<Framebuffer> {
        &self.discarding
    }
}

impl ResidentTarget {
    pub(crate) fn new(
        device: &Arc<Device>,
        passes: &RenderPasses,
        format: ColorFormat,
        extent: vk::Extent2D,
    ) -> Result<Self, VulkanDrawError> {
        let resting = vk::ImageLayout::COLOR_ATTACHMENT_OPTIMAL;
        Self::resting_in(device, passes, format, extent, TARGET_USAGE, resting)
    }

    fn sampled(
        device: &Arc<Device>,
        passes: &RenderPasses,
        format: ColorFormat,
        extent: vk::Extent2D,
    ) -> Result<Self, VulkanDrawError> {
        Self::resting_in(device, passes, format, extent, TARGET_USAGE, SAMPLED.layout)
    }

    fn resting_in(
        device: &Arc<Device>,
        passes: &RenderPasses,
        format: ColorFormat,
        extent: vk::Extent2D,
        usage: vk::ImageUsageFlags,
        resting: vk::ImageLayout,
    ) -> Result<Self, VulkanDrawError> {
        let resident = cleared_resident(device, format, extent, usage, resting)?;
        Ok(Self {
            target: TargetImage::of(passes, resident.image())?,
            resident,
        })
    }

    pub(crate) const fn resident(&self) -> &ResidentImage {
        &self.resident
    }

    pub(crate) const fn target(&self) -> &TargetImage {
        &self.target
    }
}

impl SurfaceState {
    pub(crate) fn new(
        device: &Arc<Device>,
        pipelines: &Pipelines,
        extent: vk::Extent2D,
    ) -> Result<Self, VulkanDrawError> {
        Ok(Self {
            root: ResidentTarget::new(
                device,
                &pipelines.shapes().working,
                TargetFormat::Rgba16F.color_format(),
                extent,
            )?,
            resident: ResidentRootSpace::Empty,
            images: SurfaceImages::new(device, extent)?,
            slots: FrameSlots::default(),
            space: device_instance_space(),
            path_tiles: PathTileCache::default(),
        })
    }
}

impl ScratchTarget {
    fn new(
        device: &Arc<Device>,
        pass: &Arc<RenderPass>,
        format: ColorFormat,
        extent: vk::Extent2D,
    ) -> Result<Self, VulkanDrawError> {
        let usage = vk::ImageUsageFlags::COLOR_ATTACHMENT
            | vk::ImageUsageFlags::SAMPLED
            | vk::ImageUsageFlags::TRANSFER_DST;
        let resting = vk::ImageLayout::COLOR_ATTACHMENT_OPTIMAL;
        let resident = cleared_resident(device, format, extent, usage, resting)?;
        let view = created(ImageView::new(resident.image()))?;
        Ok(Self {
            framebuffer: framebuffer(pass, &view)?,
            resident,
        })
    }

    pub(crate) const fn framebuffer(&self) -> &Arc<Framebuffer> {
        &self.framebuffer
    }
}

impl SurfaceTargetSource<'_> {
    fn passes(&self) -> Result<&RenderPasses, VulkanDrawError> {
        (self.pipelines.shapes().passes_for(self.format))
            .ok_or_else(|| self.format.unsupported_error())
    }
}

impl WorkingTargetSource for SurfaceTargetSource<'_> {
    type Target = ResidentTarget;
    type Scratch = ScratchTarget;
    type Error = VulkanDrawError;

    fn create_working(&self) -> Result<ResidentTarget, VulkanDrawError> {
        ResidentTarget::new(
            self.device,
            self.passes()?,
            self.format.color_format(),
            self.extent,
        )
    }

    fn create_destination_copy(&self) -> Result<ResidentTarget, VulkanDrawError> {
        ResidentTarget::sampled(
            self.device,
            self.passes()?,
            self.format.color_format(),
            self.extent,
        )
    }

    fn create_scratch(&self, [width, height]: [u32; 2]) -> Result<ScratchTarget, VulkanDrawError> {
        let extent = vk::Extent2D { width, height };
        let blur_format = self.format.blur_format();
        ScratchTarget::new(
            self.device,
            self.pipelines.shapes().blur_pass_for(blur_format),
            blur_format.color_format(),
            extent,
        )
    }
}

impl SurfaceImages {
    pub(crate) fn new(device: &Arc<Device>, extent: vk::Extent2D) -> Result<Self, VulkanDrawError> {
        Ok(Self {
            extent,
            working: WorkingTargets::new([extent.width, extent.height]),
            srgb_working: None,
            glyphs: SurfaceGlyphs::new(device)?,
            held: HeldImages::default(),
        })
    }

    pub(crate) fn prepare(
        &mut self,
        device: &Arc<Device>,
        pipelines: &Pipelines,
        format: TargetFormat,
        offscreen_targets: usize,
        steps: &[Step],
    ) -> Result<(), VulkanDrawError> {
        let source = SurfaceTargetSource {
            device,
            pipelines,
            extent: self.extent,
            format,
        };
        let working = match format {
            TargetFormat::Rgba16F => &mut self.working,
            TargetFormat::Rgba8Srgb | TargetFormat::Bgra8Srgb => match &mut self.srgb_working {
                Some((held, working)) if *held == format => working,
                slot => {
                    &mut slot
                        .insert((
                            format,
                            WorkingTargets::new([self.extent.width, self.extent.height]),
                        ))
                        .1
                }
            },
        };
        working.prepare(&source, offscreen_targets, steps)
    }

    pub(crate) fn track(
        &self,
        recording: &mut Recording,
        queue: &DeviceQueue,
    ) -> Result<(), VulkanDrawError> {
        let mut track_working =
            |working: &WorkingTargets<ResidentTarget, ScratchTarget>| -> Result<(), VulkanDrawError> {
                let targets = (working.offscreen().iter())
                    .chain(working.fade_views())
                    .chain(working.copy())
                    .map(ResidentTarget::resident);
                let scratch =
                    (working.scratch().into_iter().flatten()).map(|target| &target.resident);
                for resident in targets.chain(scratch) {
                    (recording.track_resident(queue, resident))
                        .map_err(VulkanDrawError::at(BackendStep::RecordFrame))?;
                }
                Ok(())
            };
        track_working(&self.working)?;
        if let Some((_, srgb)) = &self.srgb_working {
            track_working(srgb)?;
        }
        Ok(())
    }

    fn working_for(
        &self,
        format: TargetFormat,
    ) -> Option<&WorkingTargets<ResidentTarget, ScratchTarget>> {
        match format {
            TargetFormat::Rgba16F => Some(&self.working),
            TargetFormat::Rgba8Srgb | TargetFormat::Bgra8Srgb => self
                .srgb_working
                .as_ref()
                .filter(|(held, _)| *held == format)
                .map(|(_, working)| working),
        }
    }

    pub(crate) fn offscreen_for(&self, format: TargetFormat) -> impl Iterator<Item = &TargetImage> {
        (self.working_for(format))
            .into_iter()
            .flat_map(|working| working.offscreen().iter().map(ResidentTarget::target))
    }

    pub(crate) fn fade_views_for(
        &self,
        format: TargetFormat,
    ) -> impl Iterator<Item = &TargetImage> {
        (self.working_for(format))
            .into_iter()
            .flat_map(|working| working.fade_views().iter().map(ResidentTarget::target))
    }

    pub(crate) fn copy_for(&self, format: TargetFormat) -> Option<&TargetImage> {
        self.working_for(format)
            .and_then(|working| working.copy().map(ResidentTarget::target))
    }

    pub(crate) fn scratch_for(&self, format: TargetFormat) -> Option<&[ScratchTarget; 2]> {
        self.working_for(format).and_then(WorkingTargets::scratch)
    }

    pub(crate) const fn glyphs(&self) -> &SurfaceGlyphs {
        &self.glyphs
    }

    pub(crate) const fn glyphs_mut(&mut self) -> &mut SurfaceGlyphs {
        &mut self.glyphs
    }

    pub(crate) const fn held(&self) -> &HeldImages<UploadedImage> {
        &self.held
    }

    pub(crate) const fn held_mut(&mut self) -> &mut HeldImages<UploadedImage> {
        &mut self.held
    }
}
