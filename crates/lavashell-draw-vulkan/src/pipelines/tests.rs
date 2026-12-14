// SPDX-License-Identifier: GPL-3.0-only
use super::{PipelineKey, Pipelines, ProgramWords, TargetFormat};
use crate::output_encode::OutputTexels;
use crate::test_device::{
    DeviceTestFailure, create_render_target, open_test_device_and_queue, open_test_device_with,
};
use crate::{BackendStores, VulkanDrawBackend};
use ash::vk;
use lavashell_draw::{
    BlendMode, CanvasBackend, CornerRadii, FramePlanner, FrameSession, Paint, PixelExtent,
    PixelRect, ProgramLayer, RoundedRect, WorkingColor,
};
use lavashell_draw_shaders::{
    BlendRoute, BlurStep, Brushing, Coverage, DualSource, MenuGroup, ShaderGroup, ShaderProgram,
};
use lavashell_enum_values::FlagSet;
use lavashell_vulkan::{DeviceFeature, Features, PipelineCache, ShaderPrecision};
use std::collections::HashSet;
use std::sync::Arc;

fn new_pipelines(features: Features) -> Result<Pipelines, DeviceTestFailure> {
    let device = open_test_device_with(features)?;
    Ok(Pipelines::new(
        &PipelineCache::new(&device, None)?,
        &ProgramLayer::default(),
    )?)
}

const COVERAGE_FOLDS_INTO_SOURCE: [BlendMode; 7] = [
    BlendMode::Dst,
    BlendMode::SrcOver,
    BlendMode::DstOver,
    BlendMode::DstOut,
    BlendMode::SrcAtop,
    BlendMode::Xor,
    BlendMode::Screen,
];

const DUAL_SOURCE: [BlendMode; 7] = [
    BlendMode::Clear,
    BlendMode::Src,
    BlendMode::SrcIn,
    BlendMode::DstIn,
    BlendMode::SrcOut,
    BlendMode::DstAtop,
    BlendMode::Modulate,
];

fn designed_route(mode: BlendMode, per_channel: bool, dual_source: bool) -> BlendRoute {
    let folds = COVERAGE_FOLDS_INTO_SOURCE.contains(&mode) && !per_channel;
    let subpixel_text = per_channel && mode == BlendMode::SrcOver;
    match (
        folds,
        DUAL_SOURCE.contains(&mode) || subpixel_text,
        dual_source,
    ) {
        (true, _, _) => BlendRoute::SingleSource(mode),
        (false, true, true) => BlendRoute::DualSource(mode),
        (false, true, false) | (false, false, _) => BlendRoute::DestinationRead,
    }
}

fn designed_draws(dual_source: bool) -> HashSet<PipelineKey> {
    (Brushing::ALL.into_iter())
        .flat_map(|brushing| {
            let glyphs = matches!(
                brushing,
                Brushing::Glyph | Brushing::GlyphImage | Brushing::GlyphRamp
            );
            [false, glyphs].into_iter().flat_map(move |per_channel| {
                (BlendMode::ALL.iter()).map(move |&mode| {
                    PipelineKey::Draw(
                        brushing,
                        designed_route(mode, per_channel, dual_source),
                        ShaderGroup::full(),
                        TargetFormat::Rgba16F,
                    )
                })
            })
        })
        .collect()
}

fn every_draw_the_device_routes(pipelines: &Pipelines) -> Vec<PipelineKey> {
    let dual_source = pipelines.shapes().dual_source;
    (Brushing::ALL.into_iter())
        .flat_map(|brushing| {
            let glyphs = matches!(
                brushing,
                Brushing::Glyph | Brushing::GlyphImage | Brushing::GlyphRamp
            );
            let coverages: &[Coverage] = if glyphs {
                &Coverage::ALL
            } else {
                &[Coverage::Shared]
            };
            (BlendMode::ALL.iter()).flat_map(move |&mode| {
                (coverages.iter()).map(move |&coverage| {
                    PipelineKey::Draw(
                        brushing,
                        dual_source.route(mode, coverage),
                        ShaderGroup::full(),
                        TargetFormat::Rgba16F,
                    )
                })
            })
        })
        .collect()
}

fn built(pipelines: &Pipelines) -> HashSet<PipelineKey> {
    pipelines.built.keys().copied().collect()
}

fn assert_every_routed_draw_builds_only_the_pipelines_of_the_device_strategy(
    pipelines: &mut Pipelines,
) -> Result<(), DeviceTestFailure> {
    pipelines.prepare(every_draw_the_device_routes(pipelines))?;
    let designed = designed_draws(pipelines.shapes().dual_source == DualSource::Supported);
    assert_eq!(built(pipelines), designed);
    let blurs: Vec<_> = BlurStep::ALL
        .into_iter()
        .map(|step| PipelineKey::Blur(step, TargetFormat::Rgba16F))
        .collect();
    pipelines.prepare(blurs.iter().copied())?;
    assert_eq!(built(pipelines), &designed | &blurs.into_iter().collect());
    Ok(())
}

#[test]
fn new_pipelines_build_no_pipeline_and_parse_no_shader() -> Result<(), DeviceTestFailure> {
    let pipelines = new_pipelines(Features::new([
        DeviceFeature::DualSourceBlending,
        DeviceFeature::RobustBufferAccess,
    ]))?;
    assert!(pipelines.built.is_empty());
    assert!(pipelines.modules.is_empty());
    Ok(())
}

#[test]
fn a_device_with_dual_source_blending_gets_only_the_pipelines_of_its_routes()
-> Result<(), DeviceTestFailure> {
    let mut pipelines = new_pipelines(Features::new([
        DeviceFeature::DualSourceBlending,
        DeviceFeature::RobustBufferAccess,
    ]))?;
    assert_eq!(pipelines.shapes().dual_source, DualSource::Supported);
    assert_every_routed_draw_builds_only_the_pipelines_of_the_device_strategy(&mut pipelines)
}

#[test]
fn a_device_without_dual_source_blending_gets_no_dual_source_pipeline()
-> Result<(), DeviceTestFailure> {
    let mut pipelines = new_pipelines(Features::new([DeviceFeature::RobustBufferAccess]))?;
    assert_eq!(pipelines.shapes().dual_source, DualSource::Unsupported);
    assert_every_routed_draw_builds_only_the_pipelines_of_the_device_strategy(&mut pipelines)?;
    let dual_source_routes = (pipelines.built.keys())
        .filter(|key| matches!(key, PipelineKey::Draw(_, BlendRoute::DualSource(_), _, _)))
        .count();
    assert_eq!(dual_source_routes, 0);
    Ok(())
}

#[test]
fn a_frame_of_one_solid_rect_parses_only_the_program_it_draws_with() -> Result<(), DeviceTestFailure>
{
    let (device, mut queue) = open_test_device_and_queue()?;
    let mut backend = VulkanDrawBackend::with_stores(
        &PipelineCache::new(&device, None)?,
        &ProgramLayer::default(),
        BackendStores::default(),
    )?;
    let extent = PixelExtent::new(32, 32)?;
    let rect = RoundedRect::new(
        PixelRect::from_origin_size(4.0, 6.0, 20.0, 12.0)?,
        CornerRadii::uniform(0.0)?,
    );
    let paint = Paint::solid(WorkingColor::from_srgb_u8(200, 30, 160, 255));
    let mut session = FrameSession::default();
    let mut draft = session.begin(extent);
    draft.clear(WorkingColor::from_srgb_u8(18, 22, 30, 255));
    draft.draw(|leaf| leaf.fill_rounded_rect(rect, paint));
    let plan = FramePlanner::default().plan(draft.finish_borrowed())?;
    let size = vk::Extent2D {
        width: extent.width(),
        height: extent.height(),
    };
    let mut target = create_render_target(&device, &mut queue, size)?;
    let _completed = backend.execute_plan(&mut target.on(&mut queue), &plan)?;
    let pipelines = &backend.resources.pipelines;
    let source_over = BlendRoute::SingleSource(BlendMode::SrcOver);
    let rects = MenuGroup::Rects.group();
    assert_eq!(
        built(pipelines),
        HashSet::from([
            PipelineKey::Draw(Brushing::Shape, source_over, rects, TargetFormat::Rgba16F),
            PipelineKey::Encode(OutputTexels::Rgba16F),
        ])
    );
    let parsed: HashSet<_> = pipelines.modules.keys().copied().collect();
    assert_eq!(
        parsed,
        HashSet::from([ShaderProgram::Draw(rects), ShaderProgram::Encode])
    );
    Ok(())
}

#[test]
fn a_draw_group_built_before_the_full_group_parses_only_its_own_program()
-> Result<(), DeviceTestFailure> {
    let mut pipelines = new_pipelines(Features::new([DeviceFeature::RobustBufferAccess]))?;
    let source_over = BlendRoute::SingleSource(BlendMode::SrcOver);
    let rects = MenuGroup::Rects.group();
    pipelines.prepare([PipelineKey::Draw(
        Brushing::Shape,
        source_over,
        rects,
        TargetFormat::Rgba16F,
    )])?;
    let parsed: HashSet<_> = pipelines.modules.keys().copied().collect();
    assert_eq!(parsed, HashSet::from([ShaderProgram::Draw(rects)]));
    Ok(())
}

#[test]
fn relaxed_fragment_precision_applies_only_to_eight_bit_draw_and_blur_pipelines() {
    let route = BlendRoute::SingleSource(BlendMode::SrcOver);
    let rects = MenuGroup::Rects.group();
    assert_eq!(
        PipelineKey::Draw(Brushing::Shape, route, rects, TargetFormat::Rgba8Srgb)
            .fragment_precision(),
        ShaderPrecision::RelaxedFragmentColor
    );
    assert_eq!(
        PipelineKey::Draw(Brushing::Shape, route, rects, TargetFormat::Bgra8Srgb)
            .fragment_precision(),
        ShaderPrecision::RelaxedFragmentColor
    );
    assert_eq!(
        PipelineKey::Draw(Brushing::Shape, route, rects, TargetFormat::Rgba16F)
            .fragment_precision(),
        ShaderPrecision::Full
    );
    assert_eq!(
        PipelineKey::Blur(BlurStep::Convolve2d, TargetFormat::Rgba8Srgb).fragment_precision(),
        ShaderPrecision::RelaxedFragmentColor
    );
    assert_eq!(
        PipelineKey::Blur(BlurStep::Convolve2d, TargetFormat::Rgba16F).fragment_precision(),
        ShaderPrecision::Full
    );
    assert_eq!(
        PipelineKey::Copy(TargetFormat::Rgba8Srgb).fragment_precision(),
        ShaderPrecision::Full
    );
    assert_eq!(
        PipelineKey::Encode(OutputTexels::Rgba8Srgb).fragment_precision(),
        ShaderPrecision::Full
    );
    assert_eq!(
        PipelineKey::Decode.fragment_precision(),
        ShaderPrecision::Full
    );
    assert_eq!(
        PipelineKey::HalveLevel.fragment_precision(),
        ShaderPrecision::Full
    );
    assert_eq!(
        PipelineKey::PlaceLevel.fragment_precision(),
        ShaderPrecision::Full
    );
}

#[test]
fn sharing_shapes_reuses_already_parsed_programs_without_reparsing() -> Result<(), DeviceTestFailure>
{
    let mut main = new_pipelines(Features::new([DeviceFeature::RobustBufferAccess]))?;
    let source_over = BlendRoute::SingleSource(BlendMode::SrcOver);
    let rects = MenuGroup::Rects.group();
    let program = ShaderProgram::Draw(rects);
    main.prepare([PipelineKey::Draw(
        Brushing::Shape,
        source_over,
        rects,
        TargetFormat::Rgba16F,
    )])?;
    let worker_cache = PipelineCache::new(main.device(), None)?;
    let mut shared = main.sharing_shapes(&worker_cache);
    assert!(shared.built.is_empty());
    assert_eq!(
        shared.modules.keys().copied().collect::<HashSet<_>>(),
        HashSet::from([program])
    );
    let main_words = main
        .modules
        .get(&program)
        .ok_or(DeviceTestFailure::Missing("main parsed shader program"))?
        .words();
    let shared_words = shared
        .modules
        .get(&program)
        .ok_or(DeviceTestFailure::Missing("shared parsed shader program"))?
        .words();
    assert!(matches!(
        (main_words, shared_words),
        (ProgramWords::Separate(main_program), ProgramWords::Separate(shared_program))
            if Arc::ptr_eq(main_program, shared_program)
    ));
    let worker_key =
        PipelineKey::Draw(Brushing::Shape, source_over, rects, TargetFormat::Rgba8Srgb);
    shared.prepare([worker_key])?;
    assert!(shared.is_built(worker_key));
    let shared_words_after = shared
        .modules
        .get(&program)
        .ok_or(DeviceTestFailure::Missing("shared parsed shader program"))?
        .words();
    assert!(matches!(
        (main_words, shared_words_after),
        (ProgramWords::Separate(main_program), ProgramWords::Separate(shared_program))
            if Arc::ptr_eq(main_program, shared_program)
    ));
    Ok(())
}

mod convolve_2d;
mod registered_programs;
