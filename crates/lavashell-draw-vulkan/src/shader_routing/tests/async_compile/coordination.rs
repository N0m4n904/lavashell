// SPDX-License-Identifier: GPL-3.0-only
use super::super::super::*;
use super::super::{
    SIDE, SIDE_EXTENT, awaited, smaller_groups_much_faster, solid, without_a_stored_calibration,
};
use super::{clipped_scene, drive_until_compiled, rect_scene, shape_key};
use crate::frame_slots::FrameCompletion;
use crate::pipelines::{PipelineKey, Pipelines, TargetFormat};
use crate::shader_calibration::{CalibrationKey, ProbeReply, ProbeRequest, StoredCalibration};
use crate::test_device::{DeviceTestFailure, create_render_target, open_test_device};
use lavashell_actor::{Closed, Receiver, Sender, mailbox};
use lavashell_draw::{
    BlendMode, FramePlanner, FrameSession, PixelExtent, PixelRect, ProgramLayer, RoundedRect,
    TimingLabel, WorkingColor,
};
use lavashell_draw_gpu::DrawnShading;
use lavashell_draw_shaders::{BlendRoute, Brushing, MenuGroup, MenuGroups, ShaderGroup};
use lavashell_enum_values::FlagSet;
use lavashell_vulkan::{MeasuredShaderCalibration, PipelineCache, ShaderProbes};
use std::sync::Arc;
use std::sync::atomic::AtomicBool;
use std::time::Duration;

struct ControlledProbe {
    link: ProbeLink,
    requests_rx: Receiver<ProbeRequest>,
    replies_tx: Sender<ProbeReply>,
}

fn controlled_probe(cache: &Arc<PipelineCache>) -> Result<ControlledProbe, DeviceTestFailure> {
    let copied = cache.copied()?;
    let (requests_tx, requests_rx) = mailbox();
    let (replies_tx, replies_rx) = mailbox();
    let link = ProbeLink {
        cancelled: Arc::new(AtomicBool::new(false)),
        built_pipelines: copied,
        requests: Some(requests_tx),
        replies: replies_rx,
        handle: None,
    };
    Ok(ControlledProbe {
        link,
        requests_rx,
        replies_tx,
    })
}

fn take_probe_requests(
    requests_rx: &Receiver<ProbeRequest>,
) -> Result<Vec<ProbeRequest>, DeviceTestFailure> {
    requests_rx
        .take_arrived()
        .map_err(|Closed| DeviceTestFailure::Missing("open probe request mailbox"))
}

#[test]
fn probing_ticks_wait_until_in_flight_compiles_complete() -> Result<(), DeviceTestFailure> {
    let device = open_test_device()?;
    let mut backend = without_a_stored_calibration(&device, ShaderProbes::Allowed)?;
    let cache = Arc::clone(backend.resources.pipelines.cache());
    let ControlledProbe {
        link: probe_link,
        requests_rx: probe_rx,
        replies_tx: probe_replies,
    } = controlled_probe(&cache)?;
    let calibration = (backend.resources.routing.calibration.as_mut())
        .ok_or(DeviceTestFailure::Missing("calibrating shader routing"))?;
    calibration.state = CalibrationState::Probing(probe_link);

    let rect_plan = rect_scene()?;
    let clipped_plan = clipped_scene()?;
    let full_key = shape_key(ShaderGroup::full(), TargetFormat::Rgba16F);
    let rects_key = shape_key(MenuGroup::Rects.group(), TargetFormat::Rgba16F);
    let clipped_key = shape_key(MenuGroup::Clipped.group(), TargetFormat::Rgba16F);
    let mut target = create_render_target(&device, SIDE_EXTENT)?;
    awaited(&mut backend, &mut target, &rect_plan)?;
    assert!(backend.resources.pipelines.is_built(full_key));
    assert!(
        backend
            .resources
            .routing
            .compiler
            .as_ref()
            .is_some_and(|compiler| compiler.is_in_flight(rects_key))
    );
    assert!(take_probe_requests(&probe_rx)?.is_empty());

    drive_until_compiled(&mut backend, &[rects_key], |backend| {
        awaited(backend, &mut target, &rect_plan)
    })?;
    assert!(
        backend
            .resources
            .routing
            .compiler
            .as_ref()
            .is_some_and(|compiler| !compiler.has_in_flight())
    );
    let mut resumed = take_probe_requests(&probe_rx)?;
    for _ in 0..PACE_SAMPLES {
        if !resumed.is_empty() {
            break;
        }
        awaited(&mut backend, &mut target, &rect_plan)?;
        resumed = take_probe_requests(&probe_rx)?;
    }
    assert!(matches!(resumed.as_slice(), [ProbeRequest::Tick { .. }]));

    awaited(&mut backend, &mut target, &clipped_plan)?;
    assert!(!backend.resources.pipelines.is_built(clipped_key));
    assert!(
        backend
            .resources
            .routing
            .compiler
            .as_ref()
            .is_some_and(|compiler| compiler.is_in_flight(clipped_key))
    );
    assert!(take_probe_requests(&probe_rx)?.is_empty());

    drive_until_compiled(&mut backend, &[clipped_key], |backend| {
        awaited(backend, &mut target, &rect_plan)
    })?;
    assert!(
        backend
            .resources
            .routing
            .compiler
            .as_ref()
            .is_some_and(|compiler| !compiler.has_in_flight())
    );

    let mut resumed = take_probe_requests(&probe_rx)?;
    for _ in 0..PACE_SAMPLES {
        if !resumed.is_empty() {
            break;
        }
        awaited(&mut backend, &mut target, &rect_plan)?;
        resumed = take_probe_requests(&probe_rx)?;
    }
    backend.retire_surface(target.key());
    let has_timestamps = device.timestamp_clock().is_ok();
    assert!(matches!(
        resumed.as_slice(),
        [ProbeRequest::Tick { gpu_headroom }]
            if !has_timestamps || gpu_headroom.is_some_and(|headroom| !headroom.is_zero())
    ));
    drop(probe_replies);
    Ok(())
}

#[test]
fn prebuilt_adoption_keeps_compiler_in_flight_until_compiler_reply_arrives()
-> Result<(), DeviceTestFailure> {
    let device = open_test_device()?;
    let cache = PipelineCache::new(&device, None)?;
    let mut pipelines = Pipelines::new(&cache, &ProgramLayer::default())?;
    let key = CalibrationKey::of(&device.physical_device().properties());
    let costs = smaller_groups_much_faster()?;
    let record = StoredCalibration::encode(&costs, MenuGroups::new(MenuGroup::ALL), &key)?;
    let store = CalibrationStore::new(key, MeasuredShaderCalibration::default());
    let mut routing = ShaderRouting::calibrating(store, Some(&record), ShaderProbes::Allowed);

    let ControlledProbe {
        link: probe_link,
        requests_rx: probe_rx,
        replies_tx: probe_replies,
    } = controlled_probe(&cache)?;
    let rects_key = shape_key(MenuGroup::Rects.group(), TargetFormat::Rgba16F);

    let mut prebuild_pipelines = pipelines.sharing_shapes(&cache);
    prebuild_pipelines.prepare([rects_key])?;
    let prebuilt = prebuild_pipelines.built([rects_key]);
    let Ok(()) = probe_replies.push(ProbeReply::Prebuilt {
        partition: Arc::new(Partition::specialized()),
        pipelines: prebuilt,
    }) else {
        return Err(DeviceTestFailure::Missing("open probe reply mailbox"));
    };

    let calibration = (routing.calibration.as_mut())
        .ok_or(DeviceTestFailure::Missing("calibrating shader routing"))?;
    calibration.state = CalibrationState::Calibrated {
        link: Some(probe_link),
        costs,
        pending_prebuild: Some(HashSet::from([rects_key])),
    };

    let mut compiler = AsyncCompiler::new();
    compiler = compiler
        .request(&pipelines, vec![rects_key])
        .ok_or(DeviceTestFailure::Missing("async pipeline compiler"))?;
    routing.compiler = Some(compiler);
    assert!(
        routing
            .compiler
            .as_ref()
            .is_some_and(|active| active.is_in_flight(rects_key))
    );

    routing.calibration = (routing.calibration.take())
        .and_then(|calibration| calibration.take_replies(&mut pipelines, &mut routing.partition));
    assert!(pipelines.is_built(rects_key));
    assert!(
        routing
            .compiler
            .as_ref()
            .is_some_and(|active| active.is_in_flight(rects_key))
    );
    assert!(take_probe_requests(&probe_rx)?.is_empty());
    Ok(())
}

#[test]
fn prebuild_and_request_compile_exclude_each_others_pending_keys() -> Result<(), DeviceTestFailure>
{
    let device = open_test_device()?;
    let cache = PipelineCache::new(&device, None)?;
    let pipelines = Pipelines::new(&cache, &ProgramLayer::default())?;
    let key = CalibrationKey::of(&device.physical_device().properties());
    let costs = smaller_groups_much_faster()?;
    let record = StoredCalibration::encode(&costs, MenuGroups::new(MenuGroup::ALL), &key)?;
    let store = CalibrationStore::new(key, MeasuredShaderCalibration::default());
    let mut routing = ShaderRouting::calibrating(store, Some(&record), ShaderProbes::Allowed);
    routing.route_by(Arc::new(Partition::full()));

    let ControlledProbe {
        link: probe_link,
        requests_rx: probe_rx,
        replies_tx: probe_replies,
    } = controlled_probe(&cache)?;
    let calibration = (routing.calibration.as_mut())
        .ok_or(DeviceTestFailure::Missing("calibrating shader routing"))?;
    calibration.state = CalibrationState::Calibrated {
        link: Some(probe_link),
        costs,
        pending_prebuild: None,
    };
    calibration.frames_since_evaluation = FRAMES_BETWEEN_EVALUATIONS - 1;

    let rects_key = shape_key(MenuGroup::Rects.group(), TargetFormat::Rgba16F);
    routing.request_compile(&pipelines, vec![rects_key]);
    assert!(
        routing
            .compiler
            .as_ref()
            .is_some_and(|compiler| compiler.is_in_flight(rects_key))
    );

    let range = PixelExtent::new(64, 64)?.pixel_range();
    let rects_piece = DrawnShading {
        brushing: Brushing::Shape,
        route: BlendRoute::SingleSource(BlendMode::SrcOver),
        needs: MenuGroup::Rects.group().features(),
    };
    let curves_piece = DrawnShading {
        brushing: Brushing::Shape,
        route: BlendRoute::SingleSource(BlendMode::SrcOver),
        needs: MenuGroup::Curves.group().features(),
    };
    if let Some(workload) = routing.pieces(TargetFormat::Rgba16F).workload {
        workload.count_drawn(rects_piece, Some(&range));
        workload.count_drawn(curves_piece, Some(&range));
    }

    routing.frame_submitted(&pipelines, true, &[], None, true);
    let arrived = take_probe_requests(&probe_rx)?;
    let Some(ProbeRequest::Prebuild { partition, keys }) = arrived.into_iter().next() else {
        return Err(DeviceTestFailure::Missing("a prebuild probe request"));
    };
    let expected_curves = PipelineKey::Draw(
        curves_piece.brushing,
        curves_piece.route,
        partition.group_of(curves_piece.needs),
        TargetFormat::Rgba16F,
    );
    assert!(!keys.contains(&rects_key));
    assert_eq!(keys, vec![expected_curves]);

    let shadows_key = shape_key(MenuGroup::PureShadows.group(), TargetFormat::Rgba16F);
    routing.request_compile(&pipelines, vec![expected_curves, shadows_key]);
    assert!(routing.compiler.as_ref().is_some_and(|compiler| {
        !compiler.is_in_flight(expected_curves) && compiler.is_in_flight(shadows_key)
    }));
    drop(probe_replies);
    Ok(())
}

#[test]
fn probe_worker_failure_keeps_async_compiler_running() -> Result<(), DeviceTestFailure> {
    let device = open_test_device()?;
    let cache = PipelineCache::new(&device, None)?;
    let mut pipelines = Pipelines::new(&cache, &ProgramLayer::default())?;
    let key = CalibrationKey::of(&device.physical_device().properties());
    let store = CalibrationStore::new(key, MeasuredShaderCalibration::default());
    let mut routing = ShaderRouting::calibrating(store, None, ShaderProbes::Allowed);
    let ControlledProbe {
        link: probe_link,
        requests_rx: probe_rx,
        replies_tx: probe_replies,
    } = controlled_probe(&cache)?;
    let calibration = (routing.calibration.as_mut())
        .ok_or(DeviceTestFailure::Missing("calibrating shader routing"))?;
    calibration.state = CalibrationState::Probing(probe_link);

    drop(probe_replies);
    routing.start_frame(&mut pipelines);
    assert!(routing.calibration.is_none());
    assert!(routing.compiles_asynchronously());
    assert!(probe_rx.take_arrived().is_err());
    Ok(())
}

#[test]
fn caller_whole_frame_timings_exclude_internal_calibration_span() -> Result<(), DeviceTestFailure> {
    let device = open_test_device()?;
    let mut backend = without_a_stored_calibration(&device, ShaderProbes::Allowed)?;
    let cache = Arc::clone(backend.resources.pipelines.cache());
    let ControlledProbe {
        link: probe_link,
        requests_rx: probe_rx,
        replies_tx: probe_replies,
    } = controlled_probe(&cache)?;
    let calibration = (backend.resources.routing.calibration.as_mut())
        .ok_or(DeviceTestFailure::Missing("calibrating shader routing"))?;
    calibration.state = CalibrationState::Probing(probe_link);

    let caller_label = TimingLabel::numbered(42);
    let mut session = FrameSession::default();
    let mut draft = session.begin(PixelExtent::new(SIDE, SIDE)?);
    draft.clear(WorkingColor::from_srgb_u8(20, 24, 32, 255));
    draft.time_whole_frame(caller_label);
    let sharp = RoundedRect::sharp(PixelRect::from_edges(8.0, 8.0, 64.0, 48.0)?);
    draft.draw(|leaf| {
        leaf.fill_rounded_rect(sharp, solid(220, 60, 40, 200));
    });
    let timed_plan = FramePlanner::default().plan(draft.finish_borrowed())?;

    let mut target = create_render_target(&device, SIDE_EXTENT)?;
    let drawn_frame = backend.draw_frame(&mut target, &timed_plan, FrameCompletion::Awaited)?;

    if let Ok(pass_timings) = drawn_frame.completed.timings {
        assert_eq!(pass_timings.finished.len(), 1);
        let passes = &pass_timings.finished[0].passes;
        assert_eq!(passes.len(), 1);
        assert_eq!(passes[0].label, caller_label);
    }

    let rects_key = shape_key(MenuGroup::Rects.group(), TargetFormat::Rgba16F);
    drive_until_compiled(&mut backend, &[rects_key], |backend| {
        awaited(backend, &mut target, &timed_plan)
    })?;
    let mut ticks = take_probe_requests(&probe_rx)?;
    for _ in 0..PACE_SAMPLES {
        if !ticks.is_empty() {
            break;
        }
        awaited(&mut backend, &mut target, &timed_plan)?;
        ticks = take_probe_requests(&probe_rx)?;
    }
    backend.retire_surface(target.key());
    let has_timestamps = device.timestamp_clock().is_ok();
    assert!(matches!(
        ticks.as_slice(),
        [ProbeRequest::Tick { gpu_headroom }]
            if !has_timestamps || gpu_headroom.is_some_and(|headroom| !headroom.is_zero())
    ));
    drop(probe_replies);
    Ok(())
}

#[test]
fn app_frame_pace_waits_for_both_samples_rejects_missed_vsync_spikes_and_clears_once_calibrated()
-> Result<(), DeviceTestFailure> {
    let mut pace = AppFramePace::default();
    assert_eq!(pace.headroom(false), ProbeHeadroom::Untimed);
    assert_eq!(pace.headroom(true), ProbeHeadroom::Waiting);

    pace.record(&[Duration::ZERO], None);
    assert_eq!(pace.headroom(true), ProbeHeadroom::Waiting);

    pace.record(&[Duration::from_millis(4)], None);
    assert_eq!(pace.headroom(true), ProbeHeadroom::Waiting);

    pace.record(&[], Some(Duration::from_millis(12)));
    assert_eq!(
        pace.headroom(true),
        ProbeHeadroom::Available(Duration::from_millis(4))
    );

    pace.record(&[Duration::from_millis(4)], Some(Duration::from_millis(24)));
    assert_eq!(
        pace.headroom(true),
        ProbeHeadroom::Available(Duration::from_millis(4))
    );

    pace.record(&[Duration::from_millis(4)], Some(Duration::from_millis(24)));
    assert_eq!(
        pace.headroom(true),
        ProbeHeadroom::Available(Duration::from_millis(4))
    );

    pace.record(&[Duration::from_millis(4)], Some(Duration::from_millis(24)));
    assert_eq!(
        pace.headroom(true),
        ProbeHeadroom::Available(Duration::from_millis(10))
    );

    pace.record(
        &[Duration::from_millis(11)],
        Some(Duration::from_millis(11)),
    );
    assert_eq!(pace.headroom(true), ProbeHeadroom::Saturated);

    for _ in 0..PACE_SAMPLES {
        pace.record(&[Duration::from_millis(3)], Some(Duration::from_millis(11)));
    }
    assert_eq!(
        pace.headroom(true),
        ProbeHeadroom::Available(Duration::from_millis(4))
    );

    let device = open_test_device()?;
    let cache = PipelineCache::new(&device, None)?;
    let mut pipelines = Pipelines::new(&cache, &ProgramLayer::default())?;
    let key = CalibrationKey::of(&device.physical_device().properties());
    let store = CalibrationStore::new(key, MeasuredShaderCalibration::default());
    let mut routing = ShaderRouting::calibrating(store, None, ShaderProbes::Allowed);
    let ControlledProbe {
        link: probe_link,
        requests_rx: probe_rx,
        replies_tx: probe_replies,
    } = controlled_probe(&cache)?;
    let calibration = (routing.calibration.as_mut())
        .ok_or(DeviceTestFailure::Missing("calibrating shader routing"))?;
    calibration.state = CalibrationState::Probing(probe_link);
    assert!(routing.observes_app_frame_gpu());

    routing.frame_submitted(&pipelines, true, &[Duration::from_millis(4)], None, true);
    assert!(take_probe_requests(&probe_rx)?.is_empty());

    routing.frame_submitted(
        &pipelines,
        true,
        &[Duration::from_millis(11)],
        Some(Duration::from_millis(11)),
        true,
    );
    assert!(take_probe_requests(&probe_rx)?.is_empty());

    for _ in 0..PACE_SAMPLES {
        routing.frame_submitted(
            &pipelines,
            true,
            &[Duration::from_millis(4)],
            Some(Duration::from_millis(16)),
            true,
        );
    }
    let ticks = take_probe_requests(&probe_rx)?;
    assert!(matches!(
        ticks.as_slice(),
        [ProbeRequest::Tick { gpu_headroom }] if *gpu_headroom == Some(Duration::from_millis(6))
    ));
    let Ok(()) = probe_replies.push(ProbeReply::Calibrated(smaller_groups_much_faster()?)) else {
        return Err(DeviceTestFailure::Missing("open probe reply mailbox"));
    };
    routing.start_frame(&mut pipelines);
    assert!(!routing.observes_app_frame_gpu());
    let calibration = (routing.calibration.as_mut())
        .ok_or(DeviceTestFailure::Missing("calibrated shader routing"))?;
    assert_eq!(
        calibration.app_frame_pace.headroom(true),
        ProbeHeadroom::Waiting
    );
    Ok(())
}
