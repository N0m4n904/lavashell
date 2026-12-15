// SPDX-License-Identifier: GPL-3.0-only
#![forbid(unsafe_code)]

mod axis_backdrop;
mod axis_band_split;
mod axis_rrect;
mod blur_pyramid;
mod clipped_program_edges;
mod coalesced_shapes;
mod color_glyphs;
mod copied_regions;
mod coverage_edge_cases;
mod coverage_programs;
mod damage;
mod device_target;
mod direct_srgb;
mod discarded;
mod external_colors;
mod external_images;
mod fast_ramp_and_masks;
mod fields;
mod glyphs;
mod hdr_tone_map;
mod hidden_groups;
mod images;
mod opaque_clear_overwrite;
mod output_encode;
mod pack_support;
mod parity;
mod partial_damage_over_backdrops;
mod placement_clip_and_glyphs;
mod programs;
mod projection_effects;
mod ramp_and_sampler;
mod refusals;
mod render_target;
mod retained_leaves;
mod shadows;
mod shared_texture_sets;
mod taskbar_glass;
mod timings;
mod unaligned_effects;

use ash::vk;
use device_target::{DrawnFrame, PairedTarget};
use lavashell_actor::{Closed, Merge, MergeEffect, Receiver, Sender, mailbox};
use lavashell_draw::{
    CanvasBackend, CornerRadii, DrawError, ExecutionPlan, FrameDraft, FramePlanner, FrameSceneRef,
    FrameSession, OutputColorSpace, PixelExtent, PixelRect, ProgramRegisteredTwice, RoundedRect,
    ScalarError, SurfaceBackend, WorkingColor, WorkingImage, select_backend,
};
use lavashell_draw_vulkan::{BACKEND_NAME, VulkanDrawError};
use lavashell_enum_values::FlagSet;
use lavashell_enum_values::enum_with_values;
use lavashell_store::{SelectionError, Store};
use lavashell_test_draw_reference::{
    HostTarget, PixelBuffer, ReferenceBackend, ReferencePrecision, WriteCounts,
};
use lavashell_test_vulkan::{
    DebugMessenger, TestDeviceError, open_test_device, open_test_device_reporting_render_area_tiles,
};
use lavashell_test_vulkan_readback::Reader;
use lavashell_vulkan::{Device, DeviceFeature, DeviceQueue, Features, OfferedDevice, QueuedTarget};
use std::any::Any;
use std::error::Error;
use std::iter::successors;
use std::panic::{self, AssertUnwindSafe};
use std::sync::{Arc, OnceLock, mpsc};
use std::thread;

const CODE_STEP_BOUND: u8 = 1;
const WORKING_STEP_PER_WRITE: f64 = 1.0 / 1024.0;
const PARITY_SPACE: OutputColorSpace = OutputColorSpace::SrgbRgba8;

#[derive(Debug, thiserror::Error)]
enum VulkanTestFailure {
    #[error(transparent)]
    Draw(#[from] DrawError),
    #[error(transparent)]
    Scalar(#[from] ScalarError),
    #[error(transparent)]
    Programs(#[from] ProgramRegisteredTwice),
    #[error(transparent)]
    Backend(#[from] VulkanDrawError),
    #[error(transparent)]
    Vulkan(#[from] lavashell_vulkan::Error),
    #[error(transparent)]
    Buffer(#[from] lavashell_vulkan::BufferError),
    #[error(transparent)]
    Untimed(#[from] lavashell_draw::UntimedPasses),
    #[error("the store did not select a backend")]
    Selection(#[from] SelectionError<DrawError>),
    #[error(transparent)]
    TestDevice(#[from] TestDeviceError),
    #[error(transparent)]
    ForeignProducer(#[from] lavashell_test_vulkan::ForeignProducerError),
    #[error("a test value is outside the integer range of the type it is converted to")]
    IntegerRange(#[from] std::num::TryFromIntError),
    #[error(transparent)]
    Readback(#[from] lavashell_test_vulkan_readback::ReadbackError),
    #[error(transparent)]
    Pixels(#[from] lavashell_test_draw_reference::PixelBufferError),
    #[error("the test reads no pixels from a target of the format {0:?}")]
    NoOutputFormat(lavashell_vulkan::ColorFormat),
    #[error("the pixels read from the working target are not half floats")]
    NotWorkingPixels,
    #[error("the encoded signal {0} has no output code")]
    UncodedSignal(f64),
    #[error("the test planned no frames")]
    NoFrames,
    #[error("the frame redrew no pixels")]
    NothingRedrawn,
    #[error("the process has used up its glyph face ids")]
    FaceIdsUsedUp,
    #[error("the test built a glyph run without glyphs")]
    NoGlyphs,
    #[error("the test laid out a crossfade of two glyph layers where it draws one")]
    CrossfadedLayout,
    #[error("the process has used up its image ids")]
    ImageIdsUsedUp,
    #[error("Vulkan reported errors: {0:?}")]
    Reported(Vec<String>),
    #[error("the environment does not name the test font in {0}")]
    UnsetFontVariable(&'static str),
    #[error("the test font could not be read")]
    ReadFont(#[from] std::io::Error),
    #[error(transparent)]
    Font(#[from] lavashell_draw_fonts::FontError),
    #[error(transparent)]
    Text(#[from] lavashell_draw_text::TextError),
    #[error(transparent)]
    Image(#[from] lavashell_draw_image::ImageFileError),
    #[error(transparent)]
    WritePng(#[from] lavashell_test_draw_reference::PngWriteError),
    #[error("the shared test device actor stopped")]
    SharedDeviceClosed,
}

enum_with_values! {
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    enum DualSourceBlending {
        Requested,
        Left,
    }

    const ALL;
}

enum_with_values! {
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    enum RenderAreas {
        Reported,
        ForcedTo32By16Tiles,
    }

    const ALL;
}

type TestBackend =
    Box<dyn for<'queue> SurfaceBackend<QueuedTarget<'queue>, vk::SurfaceFormatKHR, DeviceQueue>>;

struct TestDevice {
    dual_source: DualSourceBlending,
    render_areas: RenderAreas,
    backend: TestBackend,
    reader: Reader,
    queue: DeviceQueue,
    device: Arc<Device>,
    messenger: DebugMessenger,
}

enum AcquireOutcome {
    Ready(Box<TestDevice>),
    Failed(Box<VulkanTestFailure>),
    Panicked(Box<dyn Any + Send>),
}

enum ReleaseOutcome {
    Released,
    Panicked(Box<dyn Any + Send>),
}

enum DeviceCommand {
    Acquire {
        dual_source: DualSourceBlending,
        render_areas: RenderAreas,
        reply: mpsc::Sender<AcquireOutcome>,
        returned: mpsc::Receiver<TestDevice>,
    },
    ReleaseAndWait {
        ready: mpsc::Sender<ReleaseOutcome>,
        done: mpsc::Receiver<()>,
    },
}

impl Merge for DeviceCommand {
    type Key = ();

    fn effect(&self) -> MergeEffect<()> {
        MergeEffect::Appends
    }
}

static SHARED: OnceLock<Sender<DeviceCommand>> = OnceLock::new();

fn shared_device_actor() -> Result<&'static Sender<DeviceCommand>, VulkanTestFailure> {
    if let Some(sender) = SHARED.get() {
        return Ok(sender);
    }
    let (sender, commands) = mailbox();
    drop(
        thread::Builder::new()
            .name("draw-vulkan-test-device".to_owned())
            .spawn(move || serve_shared_device(&commands))?,
    );
    Ok(SHARED.get_or_init(|| sender))
}

fn serve_shared_device(commands: &Receiver<DeviceCommand>) {
    let mut kept: Option<TestDevice> = None;
    while let Ok(batch) = commands.take() {
        for command in batch {
            match command {
                DeviceCommand::Acquire {
                    dual_source,
                    render_areas,
                    reply,
                    returned,
                } => {
                    let outcome = match kept.take() {
                        Some(device)
                            if device.dual_source == dual_source
                                && device.render_areas == render_areas =>
                        {
                            AcquireOutcome::Ready(Box::new(device))
                        }
                        replaced => match panic::catch_unwind(AssertUnwindSafe(move || {
                            drop(replaced);
                            TestDevice::new(dual_source, render_areas)
                        })) {
                            Ok(Ok(device)) => AcquireOutcome::Ready(Box::new(device)),
                            Ok(Err(error)) => AcquireOutcome::Failed(Box::new(error)),
                            Err(payload) => AcquireOutcome::Panicked(payload),
                        },
                    };
                    match outcome {
                        AcquireOutcome::Ready(device) => {
                            if reply.send(AcquireOutcome::Ready(device)).is_ok() {
                                kept = returned.recv().ok();
                            }
                        }
                        other => drop(reply.send(other)),
                    }
                }
                DeviceCommand::ReleaseAndWait { ready, done } => {
                    match panic::catch_unwind(AssertUnwindSafe(|| {
                        drop(kept.take());
                    })) {
                        Ok(()) => {
                            if ready.send(ReleaseOutcome::Released).is_ok() {
                                match done.recv() {
                                    Ok(()) | Err(mpsc::RecvError) => {}
                                }
                            }
                        }
                        Err(payload) => drop(ready.send(ReleaseOutcome::Panicked(payload))),
                    }
                }
            }
        }
    }
}

impl TestDevice {
    fn new(
        dual_source: DualSourceBlending,
        render_areas: RenderAreas,
    ) -> Result<Self, VulkanTestFailure> {
        let dual_source_feature = match dual_source {
            DualSourceBlending::Requested => Some(DeviceFeature::DualSourceBlending),
            DualSourceBlending::Left => None,
        };
        let features = Features::new(dual_source_feature.into_iter().chain([
            DeviceFeature::SamplerYcbcrConversion,
            DeviceFeature::RobustBufferAccess,
        ]));
        let (device, queue, messenger) = match render_areas {
            RenderAreas::Reported => open_test_device(features)?,
            RenderAreas::ForcedTo32By16Tiles => {
                open_test_device_reporting_render_area_tiles::<32, 16>(features)?
            }
        };
        let mut registered = programs::program_registrations();
        lavashell_draw_vulkan::register::register(&mut registered);
        let backend = select_backend::<
            dyn for<'queue> SurfaceBackend<QueuedTarget<'queue>, vk::SurfaceFormatKHR, DeviceQueue>,
        >(&registered, &offered(Arc::clone(&device)))?
        .value;
        let reader = Reader::new(&device)?;
        Ok(Self {
            dual_source,
            render_areas,
            backend,
            reader,
            queue,
            device,
            messenger,
        })
    }

    fn paired_target(
        &mut self,
        extent: PixelExtent,
        space: OutputColorSpace,
    ) -> Result<PairedTarget, VulkanTestFailure> {
        PairedTarget::new(
            &self.device,
            &mut self.queue,
            &mut self.reader,
            extent,
            space,
        )
    }

    fn require_no_reported_errors(&self) -> Result<(), VulkanTestFailure> {
        let errors = self.messenger.errors();
        if errors.is_empty() {
            Ok(())
        } else {
            Err(VulkanTestFailure::Reported(errors))
        }
    }
}

fn on_test_device<Tested>(
    dual_source: DualSourceBlending,
    test: impl FnOnce(&mut TestDevice) -> Result<Tested, VulkanTestFailure>,
) -> Result<Tested, VulkanTestFailure> {
    on_test_device_with(dual_source, RenderAreas::Reported, test)
}

fn on_test_device_with_render_areas<Tested>(
    render_areas: RenderAreas,
    test: impl FnOnce(&mut TestDevice) -> Result<Tested, VulkanTestFailure>,
) -> Result<Tested, VulkanTestFailure> {
    on_test_device_with(DualSourceBlending::Requested, render_areas, test)
}

fn on_test_device_with<Tested>(
    dual_source: DualSourceBlending,
    render_areas: RenderAreas,
    test: impl FnOnce(&mut TestDevice) -> Result<Tested, VulkanTestFailure>,
) -> Result<Tested, VulkanTestFailure> {
    let (reply, acquired) = mpsc::channel();
    let (return_sender, returned) = mpsc::channel();
    shared_device_actor()?
        .deliver(DeviceCommand::Acquire {
            dual_source,
            render_areas,
            reply,
            returned,
        })
        .map_err(|Closed| VulkanTestFailure::SharedDeviceClosed)?;
    let mut device = match acquired
        .recv()
        .map_err(|mpsc::RecvError| VulkanTestFailure::SharedDeviceClosed)?
    {
        AcquireOutcome::Ready(device) => *device,
        AcquireOutcome::Failed(error) => return Err(*error),
        AcquireOutcome::Panicked(payload) => panic::resume_unwind(payload),
    };
    let outcome = panic::catch_unwind(AssertUnwindSafe(|| {
        let tested = test(&mut device);
        let reported = device.require_no_reported_errors();
        (tested, reported)
    }));
    match outcome {
        Ok((tested, reported)) => {
            if reported.is_ok() {
                drop(return_sender.send(device));
            } else {
                drop(panic::catch_unwind(AssertUnwindSafe(|| drop(device))));
            }
            reported?;
            tested
        }
        Err(payload) => {
            drop(panic::catch_unwind(AssertUnwindSafe(|| drop(device))));
            drop(return_sender);
            panic::resume_unwind(payload);
        }
    }
}

fn with_test_device<Tested>(
    test: impl FnOnce(&mut TestDevice) -> Result<Tested, VulkanTestFailure>,
) -> Result<Tested, VulkanTestFailure> {
    on_test_device(DualSourceBlending::Requested, test)
}

fn without_shared_test_device<Tested>(
    test: impl FnOnce() -> Result<Tested, VulkanTestFailure>,
) -> Result<Tested, VulkanTestFailure> {
    let (ready, released) = mpsc::channel();
    let (done_sender, done) = mpsc::channel();
    shared_device_actor()?
        .deliver(DeviceCommand::ReleaseAndWait { ready, done })
        .map_err(|Closed| VulkanTestFailure::SharedDeviceClosed)?;
    match released
        .recv()
        .map_err(|mpsc::RecvError| VulkanTestFailure::SharedDeviceClosed)?
    {
        ReleaseOutcome::Released => {}
        ReleaseOutcome::Panicked(payload) => panic::resume_unwind(payload),
    }
    let tested = test();
    match done_sender.send(()) {
        Ok(()) | Err(mpsc::SendError(())) => {}
    }
    tested
}

fn offered(device: Arc<Device>) -> Store {
    let mut offered = Store::default();
    offered.layer(|layer: &mut OfferedDevice| layer.offer(device));
    offered
}

fn registered() -> Store {
    let mut store = Store::default();
    lavashell_test_draw_reference::register::register(&mut store);
    lavashell_draw_vulkan::register::register(&mut store);
    store
}

fn rect(min_x: f64, min_y: f64, max_x: f64, max_y: f64) -> Result<PixelRect, DrawError> {
    PixelRect::from_edges(min_x, min_y, max_x, max_y)
}

fn rounded(edges: [f64; 4], radius: f64) -> Result<RoundedRect, DrawError> {
    let [min_x, min_y, max_x, max_y] = edges;
    Ok(RoundedRect::new(
        rect(min_x, min_y, max_x, max_y)?,
        CornerRadii::uniform(radius)?,
    ))
}

fn record(
    session: &mut FrameSession,
    extent: PixelExtent,
    build: impl FnOnce(&mut FrameDraft<'_>),
) -> FrameSceneRef<'_> {
    let mut draft = session.begin(extent);
    draft.clear(WorkingColor::from_srgb_u8(18, 22, 30, 255));
    build(&mut draft);
    draft.finish_borrowed()
}

#[derive(Clone, Copy, Debug)]
struct WorkingExcess {
    ratio: f64,
    at: (u32, u32),
}

#[derive(Clone, Copy, Debug)]
struct Parity {
    output_code_steps: u8,
    working: WorkingExcess,
}

impl Parity {
    fn assert_within_bounds(self, scene_name: &str) {
        assert!(
            self.output_code_steps <= CODE_STEP_BOUND,
            "{scene_name}: the Vulkan output lies {} code steps outside the exact and the toward-zero half-float references",
            self.output_code_steps
        );
        assert!(
            self.working.ratio <= 1.0,
            "{scene_name}: at {:?} the Vulkan working target differs from the reference by {} times the bound for the writes that reach the pixel",
            self.working.at,
            self.working.ratio
        );
    }
}

fn draw_on_target(
    backend: &mut TestBackend,
    queue: &mut DeviceQueue,
    reader: &mut Reader,
    target: &mut PairedTarget,
    scene: FrameSceneRef<'_>,
) -> Result<(ExecutionPlan, DrawnFrame), VulkanTestFailure> {
    let plan = FramePlanner::default().plan(scene)?;
    let drawn = target.draw(backend, queue, reader, &plan)?;
    Ok((plan, drawn))
}

fn draw_planned(
    test_device: &mut TestDevice,
    scene: FrameSceneRef<'_>,
    space: OutputColorSpace,
) -> Result<(ExecutionPlan, DrawnFrame), VulkanTestFailure> {
    let mut target = test_device.paired_target(scene.extent(), space)?;
    let TestDevice {
        backend,
        queue,
        reader,
        ..
    } = test_device;
    let drawn = draw_on_target(backend, queue, reader, &mut target, scene);
    target.retire(backend);
    drawn
}

fn reference_frame(
    precision: ReferencePrecision,
    scene: FrameSceneRef<'_>,
    space: OutputColorSpace,
) -> Result<DrawnFrame, VulkanTestFailure> {
    let mut target = HostTarget::new(scene.extent(), space);
    let programs = programs::reference_programs()?;
    let completed = ReferenceBackend::with_programs(precision, programs)
        .evaluate_direct_oracle(&mut target, scene)?;
    Ok(DrawnFrame {
        completed,
        output: target.output().clone(),
        working: target.working().clone(),
    })
}

fn parity_on_target(
    test_device: &mut TestDevice,
    target: &mut PairedTarget,
    scene: FrameSceneRef<'_>,
) -> Result<Parity, VulkanTestFailure> {
    let (plan, drawn) = draw_on_target(
        &mut test_device.backend,
        &mut test_device.queue,
        &mut test_device.reader,
        target,
        scene,
    )?;
    parity_of_drawn(scene, &plan, &drawn)
}

fn parity_of_drawn(
    scene: FrameSceneRef<'_>,
    plan: &ExecutionPlan,
    drawn: &DrawnFrame,
) -> Result<Parity, VulkanTestFailure> {
    let exact = reference_frame(ReferencePrecision::ExactF64, scene, PARITY_SPACE)?;
    let toward_zero = reference_frame(
        ReferencePrecision::WorkingRgba16FTowardZero,
        scene,
        PARITY_SPACE,
    )?;
    let stored = reference_frame(ReferencePrecision::WorkingRgba16F, scene, PARITY_SPACE)?;
    let writes = WriteCounts::of(plan)?;
    Ok(Parity {
        output_code_steps: code_steps_outside(&drawn.output, &exact.output, &toward_zero.output)?,
        working: working_excess(&drawn.working, &stored.working, &writes),
    })
}

fn on_target<Tested>(
    test_device: &mut TestDevice,
    extent: PixelExtent,
    test: impl FnOnce(&mut TestDevice, &mut PairedTarget) -> Result<Tested, VulkanTestFailure>,
) -> Result<Tested, VulkanTestFailure> {
    let mut target = test_device.paired_target(extent, PARITY_SPACE)?;
    let tested = test(test_device, &mut target);
    target.retire(&mut test_device.backend);
    tested
}

fn parity_on(
    test_device: &mut TestDevice,
    scene: FrameSceneRef<'_>,
) -> Result<Parity, VulkanTestFailure> {
    on_target(test_device, scene.extent(), |test_device, target| {
        parity_on_target(test_device, target, scene)
    })
}

fn parity_with_reference(scene: FrameSceneRef<'_>) -> Result<Parity, VulkanTestFailure> {
    with_test_device(|test_device| parity_on(test_device, scene))
}

fn code_steps_outside(
    drawn: &PixelBuffer,
    exact: &PixelBuffer,
    toward_zero: &PixelBuffer,
) -> Result<u8, VulkanTestFailure> {
    let mut steps = 0_u8;
    for (x, y) in drawn.extent().pixels() {
        let [drawn, exact, toward_zero] =
            [drawn, exact, toward_zero].map(|buffer| buffer.pixel_rgba8(x, y));
        for ((drawn, exact), toward_zero) in drawn?.into_iter().zip(exact?).zip(toward_zero?) {
            let (lowest, highest) = (exact.min(toward_zero), exact.max(toward_zero));
            let outside = lowest
                .saturating_sub(drawn)
                .max(drawn.saturating_sub(highest));
            steps = steps.max(outside);
        }
    }
    Ok(steps)
}

fn working_excess(
    drawn: &WorkingImage,
    reference: &WorkingImage,
    writes: &WriteCounts,
) -> WorkingExcess {
    let mut worst = WorkingExcess {
        ratio: 0.0,
        at: (0, 0),
    };
    for (x, y) in drawn.extent().pixels() {
        let (drawn, reference) = (drawn.pixel(x, y), reference.pixel(x, y));
        for (drawn, reference) in drawn.channels().into_iter().zip(reference.channels()) {
            let error = (drawn - reference).abs();
            let bound =
                WORKING_STEP_PER_WRITE * reference.abs().max(1.0) * f64::from(writes.at(x, y));
            let ratio = if error == 0.0 { 0.0 } else { error / bound };
            if ratio.is_nan() || ratio > worst.ratio {
                worst = WorkingExcess { ratio, at: (x, y) };
            }
        }
    }
    worst
}

fn max_scaled_working_error(drawn: &WorkingImage, reference: &WorkingImage) -> f64 {
    (drawn.pixels().iter().zip(reference.pixels()))
        .flat_map(|(a, b)| a.channels().into_iter().zip(b.channels()))
        .map(|(drawn, reference)| (drawn - reference).abs() / reference.abs().max(1.0))
        .fold(0.0, f64::max)
}

#[test]
fn store_selects_reference_for_a_host_target_while_a_device_is_offered()
-> Result<(), VulkanTestFailure> {
    without_shared_test_device(|| {
        let (device, _queue, _device_messages) =
            open_test_device(Features::new([DeviceFeature::RobustBufferAccess]))?;
        let selected =
            select_backend::<dyn CanvasBackend<HostTarget>>(&registered(), &offered(device))?;
        assert_eq!(
            selected.name,
            lavashell_test_draw_reference::REFERENCE_BACKEND_NAME
        );
        Ok(())
    })
}

#[test]
fn store_selects_reference_when_the_machine_does_not_offer_a_device()
-> Result<(), VulkanTestFailure> {
    let selected =
        select_backend::<dyn CanvasBackend<HostTarget>>(&registered(), &Store::default())?;
    assert_eq!(
        selected.name,
        lavashell_test_draw_reference::REFERENCE_BACKEND_NAME
    );
    Ok(())
}

#[test]
fn store_selects_vulkan_for_a_render_target_only_when_a_device_is_offered()
-> Result<(), VulkanTestFailure> {
    without_shared_test_device(|| {
        let (device, _queue, _device_messages) =
            open_test_device(Features::new([DeviceFeature::RobustBufferAccess]))?;
        let selected = select_backend::<
            dyn for<'queue> SurfaceBackend<QueuedTarget<'queue>, vk::SurfaceFormatKHR, DeviceQueue>,
        >(&registered(), &offered(device))?;
        assert_eq!(selected.name, BACKEND_NAME, "{:?}", selected.passed_over);
        Ok(())
    })?;
    let without_device = select_backend::<
        dyn for<'queue> SurfaceBackend<QueuedTarget<'queue>, vk::SurfaceFormatKHR, DeviceQueue>,
    >(&registered(), &Store::default());
    assert!(matches!(
        without_device,
        Err(SelectionError::NoneAvailable { failures }) if failures.is_empty()
    ));
    Ok(())
}

fn feature_not_enabled(failure: &DrawError) -> Option<DeviceFeature> {
    successors(Some(failure as &dyn Error), |&cause| cause.source()).find_map(|cause| {
        match cause.downcast_ref::<lavashell_vulkan::Error>() {
            Some(lavashell_vulkan::Error::FeatureNotEnabled(feature)) => Some(*feature),
            _ => None,
        }
    })
}

#[test]
fn store_refuses_vulkan_for_a_render_target_on_a_device_without_robust_buffer_access()
-> Result<(), VulkanTestFailure> {
    without_shared_test_device(|| {
        let (device, _queue, _device_messages) = open_test_device(Features::default())?;
        let selected = select_backend::<
            dyn for<'queue> SurfaceBackend<QueuedTarget<'queue>, vk::SurfaceFormatKHR, DeviceQueue>,
        >(&registered(), &offered(device));
        assert!(matches!(
            selected,
            Err(SelectionError::NoneAvailable { failures }) if failures
                .iter()
                .map(|failure| (failure.name, feature_not_enabled(&failure.error)))
                .eq([(BACKEND_NAME, Some(DeviceFeature::RobustBufferAccess))])
        ));
        Ok(())
    })
}
