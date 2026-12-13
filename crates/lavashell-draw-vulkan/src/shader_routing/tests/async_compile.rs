// SPDX-License-Identifier: GPL-3.0-only
mod coordination;

use super::super::*;
use super::{
    SIDE, SIDE_EXTENT, awaited, calibration_of, drawn, rounded, solid,
    without_a_stored_calibration, working,
};
use crate::VulkanDrawBackend;
use crate::output_encode::OutputTexels;
use crate::pipelines::{PipelineKey, Pipelines, TargetFormat};
use crate::test_device::{DeviceTestFailure, open_test_device};
use ash::vk;
use lavashell_draw::{
    BlendMode, Clip, ClipShape, ClipSide, ExecutionPlan, FramePlanner, FrameSession, PixelExtent,
    PixelRect, ProgramLayer, RoundedRect, WorkingColor,
};
use lavashell_draw_shaders::{BlendRoute, Brushing, MenuGroup, ShaderGroup};
use lavashell_vulkan::{
    Commands, Device, Image, ImageDescription, PipelineCache, RenderTarget, ShaderProbes,
};
use std::sync::Arc;

fn rect_scene() -> Result<ExecutionPlan, DeviceTestFailure> {
    let mut session = FrameSession::default();
    let mut draft = session.begin(PixelExtent::new(SIDE, SIDE)?);
    draft.clear(WorkingColor::from_srgb_u8(20, 24, 32, 255));
    let sharp = RoundedRect::sharp(PixelRect::from_edges(8.0, 8.0, 64.0, 48.0)?);
    draft.draw(|leaf| {
        leaf.fill_rounded_rect(sharp, solid(220, 60, 40, 200));
    });
    Ok(FramePlanner::default().plan(draft.finish_borrowed())?)
}

fn clipped_scene() -> Result<ExecutionPlan, DeviceTestFailure> {
    let mut session = FrameSession::default();
    let mut draft = session.begin(PixelExtent::new(SIDE, SIDE)?);
    draft.clear(WorkingColor::from_srgb_u8(20, 24, 32, 255));
    let card = RoundedRect::sharp(PixelRect::from_edges(10.5, 12.25, 70.75, 58.5)?);
    let cutout = Clip {
        shape: ClipShape::RoundedRect(rounded([30.0, 20.0, 60.0, 48.0], 8.0)?),
        side: ClipSide::Outside,
    };
    draft.draw(|leaf| {
        leaf.clipped(cutout, |inside| {
            inside.fill_rounded_rect(card, solid(60, 160, 220, 180));
        });
    });
    Ok(FramePlanner::default().plan(draft.finish_borrowed())?)
}

const fn shape_key(group: ShaderGroup, format: TargetFormat) -> PipelineKey {
    PipelineKey::Draw(
        Brushing::Shape,
        BlendRoute::SingleSource(BlendMode::SrcOver),
        group,
        format,
    )
}

fn create_srgb_render_target(device: &Arc<Device>) -> Result<RenderTarget, DeviceTestFailure> {
    let image = Image::new(
        device,
        &ImageDescription {
            format: TargetFormat::Rgba8Srgb.color_format().format(),
            extent: SIDE_EXTENT,
            usage: vk::ImageUsageFlags::COLOR_ATTACHMENT | vk::ImageUsageFlags::SAMPLED,
        },
    )?;
    let resting = vk::ImageLayout::COLOR_ATTACHMENT_OPTIMAL;
    let mut recording = Commands::new(device)?.record()?;
    recording.discard(&image, resting)?;
    let (created, target) = (recording.finish()?).submit_as_render_target(
        &image,
        resting,
        TargetFormat::Rgba8Srgb.color_space(),
    )?;
    drop(created.reclaim()?);
    Ok(target)
}

fn drive_until_compiled(
    backend: &mut VulkanDrawBackend,
    keys: &[PipelineKey],
    mut draw_once: impl FnMut(&mut VulkanDrawBackend) -> Result<(), DeviceTestFailure>,
) -> Result<(), DeviceTestFailure> {
    while keys
        .iter()
        .any(|&key| !backend.resources.pipelines.is_built(key))
    {
        assert!(backend.resources.routing.compiles_asynchronously());
        assert!(
            backend
                .resources
                .routing
                .compiler
                .as_ref()
                .is_some_and(AsyncCompiler::has_in_flight)
        );
        draw_once(backend)?;
    }
    Ok(())
}

#[test]
fn unbuilt_specialized_pipeline_compiles_specialized_warms_full_and_falls_back_once_full_is_built()
-> Result<(), DeviceTestFailure> {
    let device = open_test_device()?;
    let mut reference = VulkanDrawBackend::probing(Pipelines::new(
        &PipelineCache::new(&device, None)?,
        &ProgramLayer::default(),
    )?)?;
    reference.route_by(Arc::new(Partition::full()));
    let rect_plan = rect_scene()?;
    let clipped_plan = clipped_scene()?;
    let expected_rect = working(&mut reference, &rect_plan)?;
    let expected_clipped = working(&mut reference, &clipped_plan)?;

    let mut backend = without_a_stored_calibration(&device, ShaderProbes::Allowed)?;
    let renderer_cache = Arc::clone(backend.resources.pipelines.cache());
    let full_key = shape_key(ShaderGroup::full(), TargetFormat::Rgba16F);
    let rects_key = shape_key(MenuGroup::Rects.group(), TargetFormat::Rgba16F);
    let clipped_key = shape_key(MenuGroup::Clipped.group(), TargetFormat::Rgba16F);

    assert_eq!(working(&mut backend, &rect_plan)?, expected_rect);
    assert!(backend.resources.pipelines.is_built(rects_key));
    assert!(!backend.resources.pipelines.is_built(full_key));
    assert!(
        backend
            .resources
            .routing
            .compiler
            .as_ref()
            .is_some_and(|compiler| compiler.is_in_flight(full_key))
    );

    drive_until_compiled(&mut backend, &[full_key], |backend| {
        drawn(backend, &rect_plan)
    })?;
    assert!(backend.resources.pipelines.is_built(full_key));
    let built_on_render_thread = u64::from(backend.resources.pipelines.is_built(rects_key))
        + u64::from(
            backend
                .resources
                .pipelines
                .is_built(PipelineKey::Encode(OutputTexels::Rgba16F)),
        );
    assert_eq!(renderer_cache.pipelines_built(), built_on_render_thread + 1);
    assert!(
        backend
            .resources
            .routing
            .compiler
            .as_ref()
            .is_some_and(|compiler| !compiler.has_in_flight())
    );
    let built_before_clipped = renderer_cache.pipelines_built();

    assert_eq!(working(&mut backend, &clipped_plan)?, expected_clipped);
    assert!(!backend.resources.pipelines.is_built(clipped_key));
    assert!(
        backend
            .resources
            .routing
            .compiler
            .as_ref()
            .is_some_and(|compiler| compiler.is_in_flight(clipped_key))
    );

    drive_until_compiled(&mut backend, &[clipped_key], |backend| {
        drawn(backend, &rect_plan)
    })?;
    assert!(backend.resources.pipelines.is_built(clipped_key));
    assert_eq!(renderer_cache.pipelines_built(), built_before_clipped + 1);
    assert!(
        backend
            .resources
            .routing
            .compiler
            .as_ref()
            .is_some_and(|compiler| !compiler.has_in_flight())
    );
    assert_eq!(working(&mut backend, &rect_plan)?, expected_rect);
    assert_eq!(working(&mut backend, &clipped_plan)?, expected_clipped);
    Ok(())
}

#[test]
fn srgb_direct_target_compiles_specialized_warms_full_and_falls_back_to_built_full_asynchronously()
-> Result<(), DeviceTestFailure> {
    let device = open_test_device()?;
    let cache = PipelineCache::new(&device, None)?;
    let mut backend = VulkanDrawBackend::new(&cache, &ProgramLayer::default())?;
    let mut target = create_srgb_render_target(&device)?;
    let rect_plan = rect_scene()?;
    let clipped_plan = clipped_scene()?;
    let full_srgb = shape_key(ShaderGroup::full(), TargetFormat::Rgba8Srgb);
    let rects_srgb = shape_key(MenuGroup::Rects.group(), TargetFormat::Rgba8Srgb);
    let clipped_srgb = shape_key(MenuGroup::Clipped.group(), TargetFormat::Rgba8Srgb);

    awaited(&mut backend, &mut target, &rect_plan)?;
    assert!(backend.resources.pipelines.is_built(rects_srgb));
    assert!(!backend.resources.pipelines.is_built(full_srgb));
    assert!(
        backend
            .resources
            .routing
            .compiler
            .as_ref()
            .is_some_and(|compiler| compiler.is_in_flight(full_srgb))
    );

    drive_until_compiled(&mut backend, &[full_srgb], |backend| {
        awaited(backend, &mut target, &rect_plan)
    })?;
    assert!(backend.resources.pipelines.is_built(full_srgb));
    let built_on_render_thread = u64::from(backend.resources.pipelines.is_built(rects_srgb));
    assert_eq!(cache.pipelines_built(), built_on_render_thread + 1);
    assert!(
        backend
            .resources
            .routing
            .compiler
            .as_ref()
            .is_some_and(|compiler| !compiler.has_in_flight())
    );
    let built_before_clipped = cache.pipelines_built();

    awaited(&mut backend, &mut target, &clipped_plan)?;
    assert!(!backend.resources.pipelines.is_built(clipped_srgb));
    assert!(
        backend
            .resources
            .routing
            .compiler
            .as_ref()
            .is_some_and(|compiler| compiler.is_in_flight(clipped_srgb))
    );

    drive_until_compiled(&mut backend, &[clipped_srgb], |backend| {
        awaited(backend, &mut target, &rect_plan)
    })?;
    backend.retire_surface(target.key());
    assert!(backend.resources.pipelines.is_built(clipped_srgb));
    assert_eq!(cache.pipelines_built(), built_before_clipped + 1);
    assert!(
        backend
            .resources
            .routing
            .compiler
            .as_ref()
            .is_some_and(|compiler| !compiler.has_in_flight())
    );
    Ok(())
}

#[test]
fn forbidden_probes_and_new_backend_compile_asynchronously_without_probing()
-> Result<(), DeviceTestFailure> {
    let device = open_test_device()?;
    let rect_plan = rect_scene()?;
    let clipped_plan = clipped_scene()?;
    let full_key = shape_key(ShaderGroup::full(), TargetFormat::Rgba16F);
    let rects_key = shape_key(MenuGroup::Rects.group(), TargetFormat::Rgba16F);
    let clipped_key = shape_key(MenuGroup::Clipped.group(), TargetFormat::Rgba16F);

    let backends = [
        without_a_stored_calibration(&device, ShaderProbes::Forbidden)?,
        VulkanDrawBackend::new(
            &PipelineCache::new(&device, None)?,
            &ProgramLayer::default(),
        )?,
    ];
    for mut backend in backends {
        assert!(backend.resources.routing.compiles_asynchronously());
        assert!(calibration_of(&mut backend).is_none());
        let renderer_cache = Arc::clone(backend.resources.pipelines.cache());

        let frame_one = working(&mut backend, &rect_plan)?;
        assert!(backend.resources.pipelines.is_built(rects_key));
        assert!(!backend.resources.pipelines.is_built(full_key));
        assert!(calibration_of(&mut backend).is_none());

        drive_until_compiled(&mut backend, &[full_key], |backend| {
            drawn(backend, &rect_plan)
        })?;
        assert_eq!(working(&mut backend, &rect_plan)?, frame_one);
        assert!(backend.resources.pipelines.is_built(full_key));
        let built_on_render_thread = u64::from(backend.resources.pipelines.is_built(rects_key))
            + u64::from(
                backend
                    .resources
                    .pipelines
                    .is_built(PipelineKey::Encode(OutputTexels::Rgba16F)),
            );
        assert_eq!(renderer_cache.pipelines_built(), built_on_render_thread + 1);
        assert!(
            backend
                .resources
                .routing
                .compiler
                .as_ref()
                .is_some_and(|compiler| !compiler.has_in_flight())
        );

        let built_before_clipped = renderer_cache.pipelines_built();
        let clipped_fallback = working(&mut backend, &clipped_plan)?;
        assert!(!backend.resources.pipelines.is_built(clipped_key));

        drive_until_compiled(&mut backend, &[clipped_key], |backend| {
            drawn(backend, &rect_plan)
        })?;
        assert_eq!(working(&mut backend, &clipped_plan)?, clipped_fallback);
        assert!(backend.resources.pipelines.is_built(clipped_key));
        assert_eq!(renderer_cache.pipelines_built(), built_before_clipped + 1);
        assert!(calibration_of(&mut backend).is_none());
    }
    Ok(())
}

#[test]
fn probing_backend_uses_fixed_routing_and_builds_specialized_pipelines_synchronously()
-> Result<(), DeviceTestFailure> {
    let device = open_test_device()?;
    let cache = PipelineCache::new(&device, None)?;
    let mut backend =
        VulkanDrawBackend::probing(Pipelines::new(&cache, &ProgramLayer::default())?)?;
    assert!(!backend.resources.routing.compiles_asynchronously());
    assert!(backend.resources.routing.compiler.is_none());

    let rect_plan = rect_scene()?;
    let full_key = shape_key(ShaderGroup::full(), TargetFormat::Rgba16F);
    let rects_key = shape_key(MenuGroup::Rects.group(), TargetFormat::Rgba16F);

    drawn(&mut backend, &rect_plan)?;
    assert!(backend.resources.pipelines.is_built(rects_key));
    assert!(!backend.resources.pipelines.is_built(full_key));
    assert!(backend.resources.routing.compiler.is_none());
    Ok(())
}
