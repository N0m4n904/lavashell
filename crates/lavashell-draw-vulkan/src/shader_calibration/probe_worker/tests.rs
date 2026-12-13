// SPDX-License-Identifier: GPL-3.0-only
use super::*;
use crate::pipelines::TargetFormat;
use crate::test_device::{DeviceTestFailure, open_test_device};
use crate::{BackendStores, VulkanDrawError};
use lavashell_actor::{Receiver, mailbox};
use lavashell_draw::{BlendMode, ProgramLayer};
use lavashell_draw_shaders::{BlendRoute, Brushing, MenuGroup, ShaderGroup};
use lavashell_vulkan::PipelineCache;

#[derive(Debug, thiserror::Error)]
enum CalibrationTestFailure {
    #[error(transparent)]
    Device(#[from] DeviceTestFailure),
    #[error(transparent)]
    Backend(#[from] VulkanDrawError),
    #[error(transparent)]
    Vulkan(#[from] lavashell_vulkan::Error),
    #[error(transparent)]
    Probe(#[from] ProbeFailure),
    #[error("the worker started without a probe session")]
    NoSession,
    #[error("the warm-up ended before the probing measured anything")]
    WarmUpEnded,
    #[error("calibration finished without replying with a cost table")]
    NoCalibrationReply,
    #[error("prebuild finished without replying with prebuilt pipelines")]
    NoPrebuiltReply,
}

fn started_worker(
    cancelled: bool,
) -> Result<(ProbeWorker, Receiver<ProbeReply>), CalibrationTestFailure> {
    let device = open_test_device()?;
    let cache = PipelineCache::new(&device, None)?;
    let renderer =
        VulkanDrawBackend::with_stores(&cache, &ProgramLayer::default(), BackendStores::default())?;
    let probing = VulkanDrawBackend::probing(renderer.resources.pipelines.sharing_shapes(&cache))?;
    let (replies_to, replies) = mailbox();
    let cancelled = Arc::new(AtomicBool::new(cancelled));
    Ok((ProbeWorker::start(probing, replies_to, cancelled), replies))
}

fn no_reply_arrived(replies: &Receiver<ProbeReply>) -> bool {
    (replies.take_arrived()).is_ok_and(|arrived| arrived.is_empty())
}

#[test]
fn every_clear_and_warm_up_frame_draws_on_a_device_and_retains_one_plan_per_scene()
-> Result<(), CalibrationTestFailure> {
    let (mut worker, replies) = started_worker(false)?;
    assert!(matches!(worker.session, ProbeSessionState::Unstarted));
    let min_ticks = Probing::clock_floor_ticks().map_err(ProbeFailure::from)?;
    let clock = worker.backend.resources.device.timestamp_clock()?;
    assert!(clock.duration_of_ticks(min_ticks)? > Duration::ZERO);

    worker.ensure_session()?;
    let ProbeWorker {
        backend,
        session: ProbeSessionState::Active(session),
        ..
    } = &mut worker
    else {
        return Err(CalibrationTestFailure::NoSession);
    };
    let mut clear_frames = 0_usize;
    while session
        .probing
        .next_frame()
        .is_some_and(|frame| frame.scene() == ProbeScene::Clear)
    {
        let frame = (session.probing.next_frame()).ok_or(CalibrationTestFailure::WarmUpEnded)?;
        let timing = session.draw(backend, frame)?;
        assert!(timing.wall.is_some());
        let recorded = session.probing.record(FrameTiming {
            gpu: Duration::from_micros(10),
            wall: timing.wall,
        })?;
        assert!(recorded.is_none());
        clear_frames += 1;
    }
    assert_eq!(clear_frames, 3);

    let mut warm_up_frames = 0_usize;
    while session.probing.next_frame().is_some_and(|frame| {
        frame.scene() != ProbeScene::Clear && frame.size() == ProbeSize::initial_for(frame.scene())
    }) {
        let frame = (session.probing.next_frame()).ok_or(CalibrationTestFailure::WarmUpEnded)?;
        let timing = session.draw(backend, frame)?;
        assert!(timing.gpu > Duration::ZERO);
        let recorded = session.probing.record(FrameTiming {
            gpu: Duration::from_micros(10),
            wall: timing.wall,
        })?;
        assert!(recorded.is_none());
        warm_up_frames += 1;
    }
    let unique_drawing: usize = MenuGroup::ALL
        .into_iter()
        .map(|group| {
            MenuGroup::ALL
                .into_iter()
                .filter(|class| group.group().serves(class.group().features()))
                .count()
        })
        .sum();
    let unique_switching = (MenuGroup::ALL.len() - 1) * 2;
    assert_eq!(warm_up_frames, (unique_drawing + unique_switching) * 2);

    let grown_frame = (session.probing.next_frame()).ok_or(CalibrationTestFailure::WarmUpEnded)?;
    assert_ne!(
        grown_frame.size(),
        ProbeSize::initial_for(grown_frame.scene())
    );
    assert!(session.draw(backend, grown_frame)?.gpu > Duration::ZERO);
    let distinct_scenes = 1 + MenuGroup::ALL.len() + (MenuGroup::ALL.len() - 1);
    assert_eq!(session.plans.len(), distinct_scenes);
    assert!(no_reply_arrived(&replies));
    Ok(())
}

#[test]
fn real_device_calibration_completes_and_prices_every_served_class()
-> Result<(), CalibrationTestFailure> {
    let (mut worker, replies) = started_worker(false)?;
    while !matches!(worker.session, ProbeSessionState::Finished) {
        assert_eq!(
            worker.handle(ProbeRequest::Tick { gpu_headroom: None })?,
            Flow::Continue
        );
    }
    let Ok(arrived) = replies.take_arrived() else {
        return Err(CalibrationTestFailure::NoCalibrationReply);
    };
    let Some(ProbeReply::Calibrated(table)) = arrived.into_iter().next() else {
        return Err(CalibrationTestFailure::NoCalibrationReply);
    };
    assert!(table.prices_every_served_class());
    Ok(())
}

#[test]
fn a_cancelled_worker_stops_before_it_draws_a_probe_frame() -> Result<(), CalibrationTestFailure> {
    let (mut worker, replies) = started_worker(true)?;
    assert_eq!(
        worker.handle(ProbeRequest::Tick { gpu_headroom: None })?,
        Flow::Stop
    );
    assert!(matches!(worker.session, ProbeSessionState::Unstarted));
    assert!(no_reply_arrived(&replies));
    Ok(())
}

#[test]
fn a_cancelled_worker_stops_before_it_builds_a_pipeline_of_a_prebuild()
-> Result<(), CalibrationTestFailure> {
    let (mut worker, replies) = started_worker(true)?;
    let key = PipelineKey::Draw(
        Brushing::Shape,
        BlendRoute::SingleSource(BlendMode::SrcOver),
        ShaderGroup::full(),
        TargetFormat::Rgba16F,
    );
    let prebuild = ProbeRequest::Prebuild {
        partition: Arc::new(Partition::full()),
        keys: vec![key],
    };
    assert_eq!(worker.handle(prebuild)?, Flow::Stop);
    assert!(!worker.backend.pipelines().is_built(key));
    assert!(matches!(worker.session, ProbeSessionState::Unstarted));
    assert!(no_reply_arrived(&replies));
    Ok(())
}

#[test]
fn prebuild_builds_requested_pipelines_without_starting_a_probe_session()
-> Result<(), CalibrationTestFailure> {
    let (mut worker, replies) = started_worker(false)?;
    let key = PipelineKey::Draw(
        Brushing::Shape,
        BlendRoute::SingleSource(BlendMode::SrcOver),
        ShaderGroup::full(),
        TargetFormat::Rgba16F,
    );
    let prebuild = ProbeRequest::Prebuild {
        partition: Arc::new(Partition::full()),
        keys: vec![key],
    };
    assert_eq!(worker.handle(prebuild)?, Flow::Continue);
    assert!(matches!(worker.session, ProbeSessionState::Unstarted));
    let Ok(arrived) = replies.take_arrived() else {
        return Err(CalibrationTestFailure::NoPrebuiltReply);
    };
    assert!(matches!(
        arrived.as_slice(),
        [ProbeReply::Prebuilt { pipelines, .. }] if pipelines.len() == 1
    ));
    Ok(())
}
