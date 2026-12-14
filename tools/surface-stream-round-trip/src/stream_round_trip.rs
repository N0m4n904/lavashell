// SPDX-License-Identifier: GPL-3.0-only
use crate::error::NativeMethodError;
use crate::pane::{Pane, pane_app};
use lavashell_actor::{Receiver, Sender, mailbox};
use lavashell_aosp::{
    AospHost, AospStreams, BufferSizes, HardwareBufferMemory, HostConfiguration, HostDisplay,
    HostScreen, MotionEvent, NativeWindow, StreamFormat, SurfaceStream,
};
use lavashell_core::platform::AnimationSpeed;
use lavashell_core::prelude::*;
use lavashell_renderer::{DrawFailure, DrawFailures, Latch, Painter, Stream};
use lavashell_renderer_vulkan::ForeignImporter;
use lavashell_vulkan::{ForeignFormat, ForeignMemory};
use ndk::hardware_buffer::{HardwareBuffer, HardwareBufferRef, HardwareBufferUsage};
use ndk::media::image_reader::{AcquireResult, Image, ImageFormat, ImageReader};
use rustix::event::{PollFd, PollFlags, poll};
use rustix::io::Errno;
use std::os::fd::{AsFd, BorrowedFd, OwnedFd};
use std::sync::mpsc;
use std::thread::{self, JoinHandle};

pub struct StreamRoundTrip {
    run: Run,
    target: TargetReader,
    stream: StreamId,
    pane: PaneLengths,
    arrived: mpsc::Receiver<()>,
    wakes: u32,
    image: Option<StreamImage>,
}

#[derive(Clone, Copy)]
struct PaneLengths {
    width: i32,
    height: i32,
}

impl PaneLengths {
    const fn middle_column(self) -> i32 {
        self.width / 2
    }

    const fn center(self) -> TargetPixel {
        TargetPixel {
            x: self.middle_column(),
            y: self.height / 2,
        }
    }

    const fn centers_of_halves(self) -> [TargetPixel; 2] {
        let middle = self.middle_column();
        let y = self.height / 2;
        [
            TargetPixel { x: middle / 2, y },
            TargetPixel {
                x: middle + (self.width - middle) / 2,
                y,
            },
        ]
    }
}

#[derive(Clone, Copy, Debug)]
pub struct TargetPixel {
    pub x: i32,
    pub y: i32,
}

#[derive(Clone, Copy)]
pub struct ShownColor {
    pub red: u8,
    pub green: u8,
    pub blue: u8,
    pub alpha: u8,
}

pub struct DetachedRender {
    pub shown: ShownColor,
    pub found_by_second_detach: bool,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Detachment {
    Detached,
    NotAttached,
}

impl StreamRoundTrip {
    pub fn new(
        sizes: BufferSizes,
        format: StreamFormat,
        display: HostDisplay,
        configuration: HostConfiguration,
        animation_speed: AnimationSpeed,
    ) -> Result<Self, NativeMethodError> {
        let (width, height) = sizes.default_lengths();
        let (target, target_events) = TargetReader::new(width, height)?;
        let window = (target.reader.window()).map_err(NativeMethodError::CreateTarget)?;
        let size = Size::from_px(width.px(), height.px(), display.density);
        let (host, screen) = AospHost::new(display, configuration, animation_speed);
        let run = Run::start(host, screen, size, target_events)?;
        run.screen.surface_created(NativeWindow::new(window));
        run.show(Pane::Empty);
        target
            .read_shown_pane(|_| Ok(()))?
            .into_read_leaving_out_only(&[])?;
        let (notify, arrived) = mpsc::channel();
        let stream = run_on_streams(&run.host, move |streams, _| {
            (attach_stream(streams, sizes, format, notify)).map_err(NativeMethodError::SetUp)
        })?;
        Ok(Self {
            run,
            target,
            stream,
            pane: PaneLengths { width, height },
            arrived,
            wakes: 0,
            image: None,
        })
    }

    pub fn producer_window(&self) -> Result<ndk::native_window::NativeWindow, NativeMethodError> {
        self.on_stream(|stream| Ok(stream.source().native_window().clone()))
    }

    pub fn resize(&self, sizes: BufferSizes) -> Result<(), NativeMethodError> {
        self.on_stream(move |stream| {
            (stream.source_mut().resize(sizes)).map_err(NativeMethodError::Resize)
        })
    }

    pub fn read_buffer_format(
        &self,
        buffer: HardwareBufferRef,
    ) -> Result<ForeignFormat, NativeMethodError> {
        let buffer = SentBuffer(buffer);
        run_on_streams(&self.run.host, move |streams, _| {
            read_format(streams.foreign_importer(), buffer.get())
        })
    }

    pub fn drawn_size(&self) -> Result<Option<PixelSize>, NativeMethodError> {
        self.on_stream(|stream| Ok(stream.drawn_size()))
    }

    pub fn report_motion(&self, event: MotionEvent) {
        self.run.screen.motion(event);
    }

    pub fn wakes(&self) -> u32 {
        self.wakes
    }

    pub fn await_wake(&mut self) -> Result<(), NativeMethodError> {
        (self.arrived.recv()).map_err(NativeMethodError::AwaitNotification)?;
        self.wakes = self.wakes.saturating_add(1);
        Ok(())
    }

    pub fn close(self) -> Result<u32, NativeMethodError> {
        let Self {
            run,
            target,
            arrived,
            ..
        } = self;
        drop(run);
        target.finish()?;
        Ok(arrived.iter().fold(0, |count, ()| count.saturating_add(1)))
    }

    pub fn latch(&mut self) -> Result<(), NativeMethodError> {
        loop {
            let stream = self.stream.clone();
            let latched = move |streams: &mut AospStreams, painter: &Painter| {
                latch_once(streams, painter, &stream)
            };
            let (latch, producer_fence) = run_on_streams(&self.run.host, latched)?;
            match latch {
                Latch::Frame(image) => {
                    self.image = Some(image);
                    return Ok(());
                }
                Latch::Rejected(rejection) => {
                    return Err(NativeMethodError::FrameRejected(rejection));
                }
                Latch::Unchanged => {}
            }
            match producer_fence {
                Some(fence) => wait_until_signalled(fence.as_fd())?,
                None => self.await_wake()?,
            }
        }
    }

    pub fn render(&mut self) -> Result<ShownColor, NativeMethodError> {
        self.render_whole()?.into_read_leaving_out_only(&[])
    }

    fn render_whole(&mut self) -> Result<ShownPane<ShownColor>, NativeMethodError> {
        let image = (self.image.clone()).ok_or(NativeMethodError::NothingLatched)?;
        self.show(Pane::Whole(image));
        let center = self.pane.center();
        self.target
            .read_shown_pane(|frame| read_pixel(frame, center))
    }

    pub fn render_grouped(&mut self, opacity: f64) -> Result<[ShownColor; 2], NativeMethodError> {
        let image = (self.image.clone()).ok_or(NativeMethodError::NothingLatched)?;
        self.show(Pane::Grouped {
            image,
            opacity,
            shift: self.pane.middle_column().px(),
        });
        let [left, right] = self.pane.centers_of_halves();
        self.target
            .read_shown_pane(|frame| Ok([read_pixel(frame, left)?, read_pixel(frame, right)?]))?
            .into_read_leaving_out_only(&[])
    }

    pub fn detach_and_render(&mut self) -> Result<DetachedRender, NativeMethodError> {
        if self.detach_stream()? == Detachment::NotAttached {
            return Err(NativeMethodError::DetachUnattached);
        }
        self.clear_pane()?;
        let shown =
            (self.render_whole()?).into_read_leaving_out_only(&[DrawFailure::StreamUnbound])?;
        let found_by_second_detach = self.detach_stream()? == Detachment::Detached;
        Ok(DetachedRender {
            shown,
            found_by_second_detach,
        })
    }

    fn detach_stream(&self) -> Result<Detachment, NativeMethodError> {
        let stream = self.stream.clone();
        run_on_streams(&self.run.host, move |streams, _| {
            Ok((streams.detach(&stream))
                .map_or(Detachment::NotAttached, |_dropped_with_its_reader| {
                    Detachment::Detached
                }))
        })
    }

    fn clear_pane(&mut self) -> Result<(), NativeMethodError> {
        self.show(Pane::Empty);
        (self.target.read_shown_pane(|_| Ok(()))?).into_read_leaving_out_only(&[])
    }

    fn show(&self, pane: Pane) {
        self.run.show(pane);
    }

    fn on_stream<T, F>(&self, task: F) -> Result<T, NativeMethodError>
    where
        T: Send + 'static,
        F: FnOnce(&mut Stream<SurfaceStream>) -> Result<T, NativeMethodError> + Send + 'static,
    {
        let stream = self.stream.clone();
        run_on_streams(&self.run.host, move |streams, _| {
            task((streams.stream(&stream)).map_err(NativeMethodError::FindStream)?)
        })
    }
}

fn run_on_streams<T, F>(host: &AospHost, task: F) -> Result<T, NativeMethodError>
where
    T: Send + 'static,
    F: FnOnce(&mut AospStreams, &Painter) -> Result<T, NativeMethodError> + Send + 'static,
{
    (lavashell_aosp::run_on_streams(host, task)).map_err(NativeMethodError::RunEnded)?
}

fn read_format(
    importer: &ForeignImporter,
    buffer: &HardwareBuffer,
) -> Result<ForeignFormat, NativeMethodError> {
    let description = buffer.describe();
    let size = PixelSize::new(description.width, description.height);
    let memory = HardwareBufferMemory::read(importer, buffer, size)
        .map_err(NativeMethodError::BufferFormat)?
        .ok_or(NativeMethodError::UnimportableBuffer)?;
    Ok(memory.description().format)
}

fn attach_stream(
    streams: &mut AospStreams,
    sizes: BufferSizes,
    format: StreamFormat,
    notify: mpsc::Sender<()>,
) -> Result<StreamId, lavashell_aosp::Error> {
    let mut stream = SurfaceStream::new(sizes, format)?;
    stream.on_frame(move || {
        let _closed_round_trip_counts_no_wakes = notify.send(());
    });
    Ok(streams.attach(stream))
}

fn latch_once(
    streams: &mut AospStreams,
    painter: &Painter,
    stream: &StreamId,
) -> Result<(Latch, Option<OwnedFd>), NativeMethodError> {
    let latch = (streams.latch(painter, stream)).map_err(NativeMethodError::Latch)?;
    let attached = (streams.stream(stream)).map_err(NativeMethodError::FindStream)?;
    let fence = (attached.source().producer_fence())
        .map(|fence| fence.try_clone_to_owned())
        .transpose()
        .map_err(NativeMethodError::CopyProducerFence)?;
    Ok((latch, fence))
}

struct SentBuffer(HardwareBufferRef);

impl SentBuffer {
    fn get(&self) -> &HardwareBuffer {
        &self.0
    }
}

// SAFETY: The buffer has to cross to the thread of the streams, because the Vulkan device that reads its format lives
// only there and `lavashell_aosp::run_on_streams` runs its task there. Reading the format needs the AHardwareBuffer itself,
// so no copy of its description can take its place. The safe form was tried first. The task closure does not compile
// without this wrapper, because `HardwareBufferRef` is not `Send`. The ndk type lacks `Send` only because it contains
// a raw pointer. AOSP counts the references of an AHardwareBuffer atomically, so a reference may be released on any
// thread. The task only reads the properties of the buffer, which AOSP and Vulkan allow from any thread.
unsafe impl Send for SentBuffer {}

enum TargetEvent {
    PaneShown(DrawFailures),
    RunEnded(Result<(), NativeMethodError>),
}

struct Run {
    host: AospHost,
    screen: HostScreen,
    serving: Option<Serving>,
}

struct Serving {
    requested: Sender<Pane>,
    thread: JoinHandle<()>,
}

fn serve_pane(
    host: AospHost,
    size: Size,
    requested: Receiver<Pane>,
    events: mpsc::Sender<TargetEvent>,
) -> Result<(), NativeMethodError> {
    let delivered = move |left_out| {
        let _closed_target_awaits_no_pane = events.send(TargetEvent::PaneShown(left_out));
    };
    host.serve(|link| {
        let app = pane_app(size, requested, delivered).map_err(NativeMethodError::AddWindow)?;
        lavashell::run(app, link).map_err(NativeMethodError::Run)
    })
    .map_err(NativeMethodError::Serve)?
}

impl Run {
    fn start(
        host: AospHost,
        screen: HostScreen,
        size: Size,
        target_events: mpsc::Sender<TargetEvent>,
    ) -> Result<Self, NativeMethodError> {
        let (requested, panes) = mailbox();
        let served = host.clone();
        let thread = (thread::Builder::new().name("round trip".to_owned()))
            .spawn(move || {
                let outcome = serve_pane(served, size, panes, target_events.clone());
                let _round_trip_left = target_events.send(TargetEvent::RunEnded(outcome));
            })
            .map_err(NativeMethodError::SpawnRun)?;
        Ok(Self {
            host,
            screen,
            serving: Some(Serving { requested, thread }),
        })
    }

    fn show(&self, pane: Pane) {
        if let Some(serving) = &self.serving {
            let _ended_run_fails_the_next_read = serving.requested.deliver(pane);
        }
    }
}

impl Drop for Run {
    fn drop(&mut self) {
        self.screen.surface_destroyed();
        if let Some(Serving { requested, thread }) = self.serving.take() {
            drop(requested);
            let _panic_fails_the_test_without_a_result = thread.join();
        }
    }
}

struct ShownPane<T> {
    read: T,
    left_out: DrawFailures,
}

impl<T> ShownPane<T> {
    fn into_read_leaving_out_only(self, expected: &[DrawFailure]) -> Result<T, NativeMethodError> {
        if (self.left_out.iter()).all(|(failure, _)| expected.contains(&failure)) {
            Ok(self.read)
        } else {
            Err(NativeMethodError::PaneDrawsLeftOut(self.left_out))
        }
    }
}

struct TargetReader {
    reader: ImageReader,
    events: mpsc::Receiver<TargetEvent>,
}

impl TargetReader {
    fn new(
        width: i32,
        height: i32,
    ) -> Result<(Self, mpsc::Sender<TargetEvent>), NativeMethodError> {
        let usage = HardwareBufferUsage::CPU_READ_OFTEN | HardwareBufferUsage::GPU_COLOR_OUTPUT;
        let held_while_skipping_to_the_latest = 2;
        let reader = ImageReader::new_with_usage(
            width,
            height,
            ImageFormat::RGBA_8888,
            usage,
            held_while_skipping_to_the_latest,
        )
        .map_err(NativeMethodError::CreateTarget)?;
        let (target_events, events) = mpsc::channel();
        Ok((Self { reader, events }, target_events))
    }

    fn read_shown_pane<T>(
        &self,
        read: impl FnOnce(&Image) -> Result<T, NativeMethodError>,
    ) -> Result<ShownPane<T>, NativeMethodError> {
        let left_out = match (self.events.recv()).map_err(NativeMethodError::AwaitNotification)? {
            TargetEvent::PaneShown(left_out) => left_out,
            TargetEvent::RunEnded(outcome) => {
                outcome?;
                return Err(NativeMethodError::RunEndedEarly);
            }
        };
        let acquired =
            (self.reader.acquire_latest_image()).map_err(NativeMethodError::ReadTarget)?;
        let AcquireResult::Image(frame) = acquired else {
            return Err(NativeMethodError::NoTargetFrame);
        };
        Ok(ShownPane {
            read: read(&frame)?,
            left_out,
        })
    }

    fn finish(self) -> Result<(), NativeMethodError> {
        let Self { reader, events } = self;
        drop(reader);
        for event in events {
            if let TargetEvent::RunEnded(outcome) = event {
                return outcome;
            }
        }
        Ok(())
    }
}

fn wait_until_signalled(fence: BorrowedFd<'_>) -> Result<(), NativeMethodError> {
    let mut fences = [PollFd::new(&fence, PollFlags::IN)];
    loop {
        match poll(&mut fences, None) {
            Ok(0) | Err(Errno::INTR) => {}
            Ok(_) => return Ok(()),
            Err(error) => return Err(NativeMethodError::WaitForProducer(error)),
        }
    }
}

fn read_pixel(frame: &Image, at: TargetPixel) -> Result<ShownColor, NativeMethodError> {
    let row = (frame.plane_row_stride(0)).map_err(NativeMethodError::ReadTarget)?;
    let step = (frame.plane_pixel_stride(0)).map_err(NativeMethodError::ReadTarget)?;
    let data = frame.plane_data(0).map_err(NativeMethodError::ReadTarget)?;
    let [Ok(x), Ok(y), Ok(row), Ok(step)] = [at.x, at.y, row, step].map(usize::try_from) else {
        return Err(NativeMethodError::PixelOutside(at));
    };
    let start = (y.checked_mul(row))
        .and_then(|row_start| row_start.checked_add(x.checked_mul(step)?))
        .ok_or(NativeMethodError::PixelOutside(at))?;
    let Some(&[red, green, blue, alpha, ..]) = data.get(start..) else {
        return Err(NativeMethodError::PixelOutside(at));
    };
    Ok(ShownColor {
        red,
        green,
        blue,
        alpha,
    })
}
