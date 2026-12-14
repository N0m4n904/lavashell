// SPDX-License-Identifier: GPL-3.0-only
use crate::VulkanDrawBackend;
use crate::draw::{DrawnFrame, SurfaceFrame};
use crate::external_sampling::SampledBindings;
use crate::frame_root::FrameRoot;
use crate::frame_slots::{FRAMES_IN_FLIGHT, FrameCompletion};
use crate::output_encode::{OutputImage, SurfaceOutput, surface_encoding};
use crate::surface_state::{ResidentRootSpace, SurfaceState};
use ash::vk;
use lavashell_draw::{
    CanvasBackend, CompletedFrame, DrawError, ExecutionPlan, OutputColorSpace, PixelExtent,
    SurfaceBackend, SurfaceHistory, UntimedPasses,
};
use lavashell_ids::SurfaceKey;
use lavashell_vulkan::{DeviceQueue, QueuedTarget, RenderTarget};
use std::collections::hash_map::Entry;

pub(crate) struct RenderSurface {
    pub(crate) state: SurfaceState,
    output: SurfaceOutput,
}

impl SurfaceBackend<QueuedTarget<'_>, vk::SurfaceFormatKHR> for VulkanDrawBackend {
    fn surface_encoding(&self, format: vk::SurfaceFormatKHR) -> Option<OutputColorSpace> {
        surface_encoding(format)
    }

    fn surface_history(&self, surface: &SurfaceKey) -> SurfaceHistory {
        match self.renders.get(surface) {
            Some(rendered) if rendered.state.resident != ResidentRootSpace::Empty => {
                SurfaceHistory::Preserved
            }
            Some(_) | None => SurfaceHistory::Empty,
        }
    }

    fn max_frames_in_flight(&self) -> Option<usize> {
        Some(FRAMES_IN_FLIGHT)
    }
}

impl CanvasBackend<QueuedTarget<'_>> for VulkanDrawBackend {
    fn pass_timing(&self) -> Result<(), UntimedPasses> {
        self.resources.pass_timing()
    }

    fn execute_plan(
        &mut self,
        target: &mut QueuedTarget<'_>,
        plan: &ExecutionPlan,
    ) -> Result<CompletedFrame, DrawError> {
        let (target, queue) = target.parts_mut();
        (self.draw_frame(target, queue, plan, FrameCompletion::Submitted))
            .map(|drawn| drawn.completed)
    }

    fn retire(&mut self, surface: &SurfaceKey) {
        self.retire_surface(surface);
    }
}

impl VulkanDrawBackend {
    pub(crate) fn draw_frame(
        &mut self,
        target: &mut RenderTarget,
        queue: &mut DeviceQueue,
        plan: &ExecutionPlan,
        completion: FrameCompletion,
    ) -> Result<DrawnFrame, DrawError> {
        let resources = &mut self.resources;
        let output = OutputImage::of(target, &resources.device)?;
        let extent = target.extent();
        plan.check_target_extent(PixelExtent::new(extent.width, extent.height)?)?;
        let surface = match self.renders.entry(target.key().clone()) {
            Entry::Occupied(known) => known.into_mut(),
            Entry::Vacant(missing) => {
                let state = SurfaceState::new(&resources.device, &resources.pipelines, extent)?;
                missing.insert(RenderSurface {
                    output: SurfaceOutput::new(&resources.pipelines, &state.root)?,
                    state,
                })
            }
        };
        let RenderSurface {
            state,
            output: encoded,
        } = surface;
        let mut frame = SurfaceFrame {
            root: &state.root,
            resident: &mut state.resident,
            images: &mut state.images,
            slots: &mut state.slots,
            space: &mut state.space,
            path_tiles: &mut state.path_tiles,
        };
        let external = target.take_external_bindings();
        let root = FrameRoot {
            target,
            external: SampledBindings::of(&external),
            output,
            encoded,
        };
        resources.draw(plan, &mut frame, root, queue, completion)
    }
}
