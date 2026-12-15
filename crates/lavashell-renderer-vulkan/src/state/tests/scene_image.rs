// SPDX-License-Identifier: GPL-3.0-only
use super::captured_frames::capturing;
use super::*;
use crate::vulkan::{ExternalImage, PendingScene};
use ash::vk;
use lavashell_core::prelude::PixelSize;
use lavashell_draw::{WorkingColor, WorkingImage};
use lavashell_vulkan::{Commands, ExternalRelease, Image, ImageDescription, ReleaseLender};

struct ProducerGone;

impl ReleaseLender for ProducerGone {
    fn take_back(&self, _freed_as_no_producer_takes_it: ExternalRelease) {}
}

const SURFACE_BUFFER: PixelSize = PixelSize {
    width: WIDTH,
    height: HEIGHT,
};

#[derive(Clone, Copy)]
struct RedScenes {
    alpha: f32,
    buffer: PixelSize,
    generation: u64,
}

fn red_scene(alpha: f32, buffer: PixelSize) -> Result<ExternalImage, Error> {
    let mut producer = VulkanRenderer::headless()?;
    let description = ImageDescription {
        format: vk::Format::R8G8B8A8_SRGB,
        extent: vk::Extent2D {
            width: buffer.width,
            height: buffer.height,
        },
        usage: vk::ImageUsageFlags::SAMPLED | vk::ImageUsageFlags::TRANSFER_DST,
    };
    let red = vk::ClearColorValue {
        float32: [1.0, 0.0, 0.0, alpha],
    };
    let source = Image::exportable(producer.device(), &description).map_err(Error::ImportScene)?;
    let mut recording = (Commands::new(producer.device()))
        .and_then(Commands::record)
        .map_err(Error::ImportScene)?;
    (recording.discard(&source, vk::ImageLayout::TRANSFER_DST_OPTIMAL))
        .and_then(|()| recording.clear(&source, red))
        .map_err(Error::ImportScene)?;
    ExternalImage::release(
        producer.queue_mut()?,
        recording,
        source,
        Arc::new(ProducerGone),
    )
}

impl SceneSource for RedScenes {
    fn next_deadline(&self) -> Duration {
        Duration::ZERO
    }

    fn produce(
        &mut self,
        gpu: &mut VulkanRenderer,
        now: Duration,
        _: ScaledViewport,
    ) -> Result<Option<PendingScene>, Error> {
        self.generation += 1;
        gpu.import_scene(red_scene(self.alpha, self.buffer)?, self.generation, now)
            .map(Some)
    }
}

type ReportedFrames = Vec<(FrameOutcome, Option<u64>)>;

fn drawn_over_red_scenes(
    alpha: f32,
    buffer: PixelSize,
    snapshot: &SceneSnapshot,
) -> Result<(ReportedFrames, WorkingImage), TestError> {
    let red_scenes = RedScenes {
        alpha,
        buffer,
        generation: 0,
    };
    let scenes: SceneSetup = Box::new(move || Box::new(red_scenes));
    let mut state: RendererState<NoControl> = RendererState::with_streams(
        &HeadlessPresentation::with_surfaces(),
        &registered(),
        &setup(),
        RendererStart::Initial,
        Some(&scenes),
        |_| Ok(NoStreams::default()),
    )
    .map_err(StartError::into_state)?;
    let captured = capturing(&mut state, &registered())?;
    state.attach(Attach {
        surface: surface()?,
        window: Arc::new(HeadlessWindow),
        alpha: SurfaceAlpha::Opaque,
        output: OutputRequest::default(),
        hdr_metadata: None,
        control: NoControl,
    })?;
    let surface_state = SurfaceState::default();
    let scale = PixelScale::filling(viewport(), buffer)?;
    let scaled_frame = |sequence| {
        let square = frame(sequence, &surface_state);
        PresentFrame {
            scaled_viewport: ScaledViewport {
                scale,
                ..square.scaled_viewport
            },
            ..square
        }
    };
    let reported: ReportedFrames = (1..=3)
        .map(|sequence| {
            let drawn = state.draw(surface()?, scaled_frame(sequence), snapshot)?;
            Ok((drawn.outcome, drawn.scene_generation))
        })
        .collect::<Result<_, TestError>>()?;
    Ok((reported, captured.last()?))
}

#[test]
fn the_held_scene_image_draws_and_its_generation_is_reported() -> Result<(), TestError> {
    let (reported, working) = drawn_over_red_scenes(1.0, SURFACE_BUFFER, &scene()?)?;
    assert!(
        (reported.iter()).all(|(outcome, _)| *outcome == FrameOutcome::Shown),
        "{reported:?}"
    );
    let shown_scenes: Vec<_> = reported.iter().filter_map(|(_, scene)| *scene).collect();
    assert!(!shown_scenes.is_empty(), "{reported:?}");
    assert!(shown_scenes.is_sorted(), "{reported:?}");
    let not_red = pixels_beside_the_white_square_that_are_not_red(&working);
    assert!(not_red.is_empty(), "{not_red:?}");
    Ok(())
}

#[test]
fn a_scene_image_draws_opaque_whatever_alpha_its_producer_wrote() -> Result<(), TestError> {
    let (_reported_scenes_not_checked_here, working) =
        drawn_over_red_scenes(0.5, SURFACE_BUFFER, &scene()?)?;
    let not_red = pixels_beside_the_white_square_that_are_not_red(&working);
    assert!(not_red.is_empty(), "{not_red:?}");
    Ok(())
}

#[test]
fn a_scene_image_fills_a_target_drawn_at_a_wide_scale() -> Result<(), TestError> {
    let wide = PixelSize {
        width: 64,
        height: HEIGHT,
    };
    let (_reported_scenes_not_checked_here, working) =
        drawn_over_red_scenes(1.0, wide, &SceneTree::default().snapshot())?;
    let red = WorkingColor::from_srgb_u8(u8::MAX, 0, 0, u8::MAX).to_premultiplied();
    let not_red = pixels_unlike(&working, red, |_, _| true);
    assert_eq!(working.extent().width(), wide.width);
    assert!(not_red.is_empty(), "{not_red:?}");
    Ok(())
}

fn pixels_beside_the_white_square_that_are_not_red(working: &WorkingImage) -> Vec<(u32, u32)> {
    let red = WorkingColor::from_srgb_u8(u8::MAX, 0, 0, u8::MAX).to_premultiplied();
    pixels_unlike(working, red, |x, y| {
        x >= WHITE_SQUARE_SIDE || y >= WHITE_SQUARE_SIDE
    })
}

struct FailingEmbeddedScene;

impl SceneSource for FailingEmbeddedScene {
    fn next_deadline(&self) -> Duration {
        Duration::ZERO
    }

    fn produce(
        &mut self,
        _gpu: &mut VulkanRenderer,
        _now: Duration,
        _scaled_viewport: ScaledViewport,
    ) -> Result<Option<PendingScene>, Error> {
        Err(Error::DrawFrame(
            lavashell_draw::DrawError::TransformOverflow,
        ))
    }
}

#[test]
fn an_embedded_scene_draw_error_does_not_abort_host_surface_drawing() -> Result<(), TestError> {
    let scenes: SceneSetup = Box::new(|| Box::new(FailingEmbeddedScene));
    let mut state: RendererState<NoControl> = RendererState::with_streams(
        &HeadlessPresentation::with_surfaces(),
        &registered(),
        &setup(),
        RendererStart::Initial,
        Some(&scenes),
        |_gpu| Ok(NoStreams::default()),
    )
    .map_err(StartError::into_state)?;
    state.attach(Attach {
        surface: surface()?,
        window: Arc::new(HeadlessWindow),
        alpha: SurfaceAlpha::Opaque,
        output: OutputRequest::default(),
        hdr_metadata: None,
        control: NoControl,
    })?;
    let surface_state = SurfaceState::default();
    let snapshot = scene()?;
    for sequence in 1..=3 {
        let drawn = state.draw(surface()?, frame(sequence, &surface_state), &snapshot)?;
        assert_eq!(drawn.outcome, FrameOutcome::Shown);
        assert_eq!(drawn.scene_generation, None);
    }
    Ok(())
}

thread_local! {
    static LOG_RECORDS: std::cell::RefCell<Vec<(log::Level, String)>> =
        const { std::cell::RefCell::new(Vec::new()) };
}

struct LogRecorder;

impl log::Log for LogRecorder {
    fn enabled(&self, _metadata: &log::Metadata) -> bool {
        true
    }

    fn log(&self, record: &log::Record) {
        LOG_RECORDS
            .with_borrow_mut(|records| records.push((record.level(), record.args().to_string())));
    }

    fn flush(&self) {}
}

fn record_logs<T>(
    run: impl FnOnce() -> Result<T, TestError>,
) -> Result<(T, Vec<(log::Level, String)>), TestError> {
    static INSTALLED: std::sync::OnceLock<Result<(), log::SetLoggerError>> =
        std::sync::OnceLock::new();
    INSTALLED
        .get_or_init(|| {
            let installed = log::set_logger(&LogRecorder);
            log::set_max_level(log::LevelFilter::Trace);
            installed
        })
        .as_ref()
        .copied()
        .map_err(TestError::Logger)?;
    LOG_RECORDS.with_borrow_mut(Vec::clear);
    let value = run()?;
    Ok((value, LOG_RECORDS.take()))
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum ScriptedMode {
    ProduceRed,
    FailChangeTheScene,
}

const NO_ERROR_LOGS: [&str; 0] = [];

struct EmbeddedSceneControl {
    mode: ScriptedMode,
    deadline: Duration,
    generation: u64,
    produce_calls: usize,
}

#[derive(Clone)]
struct SceneControlHandle(Arc<Mutex<EmbeddedSceneControl>>);

impl SceneControlHandle {
    fn new(mode: ScriptedMode) -> Self {
        Self(Arc::new(Mutex::new(EmbeddedSceneControl {
            mode,
            deadline: Duration::ZERO,
            generation: 0,
            produce_calls: 0,
        })))
    }

    fn set_mode(&self, mode: ScriptedMode) {
        self.0.lock().unwrap_or_else(PoisonError::into_inner).mode = mode;
    }

    fn set_deadline(&self, deadline: Duration) {
        self.0
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .deadline = deadline;
    }

    fn produce_calls(&self) -> usize {
        self.0
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .produce_calls
    }
}

struct ScriptedEmbeddedScene {
    control: SceneControlHandle,
}

impl SceneSource for ScriptedEmbeddedScene {
    fn next_deadline(&self) -> Duration {
        self.control
            .0
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .deadline
    }

    fn produce(
        &mut self,
        gpu: &mut VulkanRenderer,
        now: Duration,
        _scaled_viewport: ScaledViewport,
    ) -> Result<Option<PendingScene>, Error> {
        let (mode, generation) = {
            let mut control = self
                .control
                .0
                .lock()
                .unwrap_or_else(PoisonError::into_inner);
            control.produce_calls += 1;
            let mode = control.mode;
            let generation = if mode == ScriptedMode::ProduceRed {
                control.generation += 1;
                control.generation
            } else {
                control.generation
            };
            (mode, generation)
        };
        match mode {
            ScriptedMode::ProduceRed => gpu
                .import_scene(red_scene(1.0, SURFACE_BUFFER)?, generation, now)
                .map(Some),
            ScriptedMode::FailChangeTheScene => Err(Error::DrawFrame(
                lavashell_draw::DrawError::TransformOverflow,
            )),
        }
    }
}

fn error_logs(logs: &[(log::Level, String)]) -> Vec<&str> {
    logs.iter()
        .filter_map(|(level, message)| {
            (*level == log::Level::Error && message.contains("cannot advance the embedded scene"))
                .then_some(message.as_str())
        })
        .collect()
}

fn scripted_renderer_state(
    control: &SceneControlHandle,
) -> Result<RendererState<NoControl>, TestError> {
    let source_control = control.clone();
    let scenes: SceneSetup = Box::new(move || {
        Box::new(ScriptedEmbeddedScene {
            control: source_control.clone(),
        })
    });
    let state = RendererState::with_streams(
        &HeadlessPresentation::with_surfaces(),
        &registered(),
        &setup(),
        RendererStart::Initial,
        Some(&scenes),
        |_gpu| Ok(NoStreams::default()),
    )
    .map_err(StartError::into_state)?;
    Ok(state)
}

fn attach_headless_surface(state: &mut RendererState<NoControl>) -> Result<(), TestError> {
    state.attach(Attach {
        surface: surface()?,
        window: Arc::new(HeadlessWindow),
        alpha: SurfaceAlpha::Opaque,
        output: OutputRequest::default(),
        hdr_metadata: None,
        control: NoControl,
    })?;
    Ok(())
}

#[test]
fn persistent_embedded_scene_rejection_logs_once_across_advance_draw_and_noop_ticks_and_recovers()
-> Result<(), TestError> {
    let control = SceneControlHandle::new(ScriptedMode::FailChangeTheScene);
    let mut state = scripted_renderer_state(&control)?;
    let scaled_viewport = ScaledViewport {
        viewport: viewport(),
        scale: PixelScale::SQUARE,
    };
    let surface_state = SurfaceState::default();
    let snapshot = scene()?;

    let ((), absent_mailbox_logs) = record_logs(|| {
        state
            .advance_scene(scaled_viewport, Duration::from_millis(1))
            .map_err(TestError::from)
    })?;
    assert_eq!(error_logs(&absent_mailbox_logs), NO_ERROR_LOGS);
    assert_eq!(control.produce_calls(), 0);

    attach_headless_surface(&mut state)?;
    control.set_mode(ScriptedMode::ProduceRed);
    let (warmup, warmup_logs) = record_logs(|| {
        state
            .draw(surface()?, frame(1, &surface_state), &snapshot)
            .map_err(TestError::from)
    })?;
    assert_eq!(warmup.outcome, FrameOutcome::Shown);
    assert_eq!(error_logs(&warmup_logs), NO_ERROR_LOGS);
    let (initial, initial_logs) = record_logs(|| {
        state
            .draw(surface()?, frame(2, &surface_state), &snapshot)
            .map_err(TestError::from)
    })?;
    assert_eq!(initial.outcome, FrameOutcome::Shown);
    assert_eq!(initial.scene_generation, Some(1));
    assert_eq!(error_logs(&initial_logs), NO_ERROR_LOGS);

    control.set_mode(ScriptedMode::FailChangeTheScene);
    let ((), first_failure_logs) = record_logs(|| {
        state
            .advance_scene(scaled_viewport, Duration::from_millis(2))
            .map_err(TestError::from)
    })?;
    assert_eq!(error_logs(&first_failure_logs).len(), 1);

    let (kept_during_failure, repeated_logs) = record_logs(|| {
        state.advance_scene(scaled_viewport, Duration::from_millis(3))?;
        let drawn = state.draw(surface()?, frame(3, &surface_state), &snapshot)?;
        control.set_deadline(Duration::from_secs(60));
        let calls_before_noop = control.produce_calls();
        state.advance_scene(scaled_viewport, Duration::from_millis(4))?;
        assert_eq!(control.produce_calls(), calls_before_noop);
        control.set_deadline(Duration::ZERO);
        if let Some(scene_images) = &mut state.scene {
            scene_images.tick(
                &mut state.gpu,
                Duration::from_millis(5),
                scaled_viewport,
                Some(0),
            )?;
        }
        assert_eq!(control.produce_calls(), calls_before_noop);
        state.advance_scene(scaled_viewport, Duration::from_millis(6))?;
        assert!(control.produce_calls() > calls_before_noop);
        let drawn_again = state.draw(surface()?, frame(4, &surface_state), &snapshot)?;
        Ok((drawn, drawn_again))
    })?;
    assert_eq!(kept_during_failure.0.outcome, FrameOutcome::Shown);
    assert_eq!(kept_during_failure.0.scene_generation, Some(1));
    assert_eq!(kept_during_failure.1.outcome, FrameOutcome::Shown);
    assert_eq!(kept_during_failure.1.scene_generation, Some(1));
    assert_eq!(error_logs(&repeated_logs), NO_ERROR_LOGS);

    control.set_mode(ScriptedMode::ProduceRed);
    let (recovered, recovery_logs) = record_logs(|| {
        state
            .draw(surface()?, frame(5, &surface_state), &snapshot)
            .map_err(TestError::from)
    })?;
    assert_eq!(recovered.outcome, FrameOutcome::Shown);
    assert_eq!(recovered.scene_generation, Some(2));
    assert_eq!(error_logs(&recovery_logs), NO_ERROR_LOGS);

    control.set_mode(ScriptedMode::FailChangeTheScene);
    let (after_recovery_failure, relogged) = record_logs(|| {
        state.advance_scene(scaled_viewport, Duration::from_millis(10))?;
        state
            .draw(surface()?, frame(6, &surface_state), &snapshot)
            .map_err(TestError::from)
    })?;
    assert_eq!(after_recovery_failure.outcome, FrameOutcome::Shown);
    assert_eq!(after_recovery_failure.scene_generation, Some(2));
    assert_eq!(error_logs(&relogged).len(), 1, "{relogged:?}");
    Ok(())
}
