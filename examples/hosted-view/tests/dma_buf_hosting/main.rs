// SPDX-License-Identifier: GPL-3.0-only
#![forbid(unsafe_code)]

mod timing_and_placement;
mod vulkan_backend;

use ash::vk;
use lavashell_core::geometry::{Axis, Color, FinitePoint, Point, Size};
use lavashell_core::prelude::{Density, constant};
use lavashell_core::scene::tree::{Change, Content, Node, Packet, SceneNodeId};
use lavashell_core::ui::{Modifier, PointerButton};
use lavashell_core::units::Dp;
use lavashell_core::view::{InputEvent, InputTime};
use lavashell_draw::{WorkingColor, WorkingImage};
use lavashell_hosting::{ConnectError, GuestDetached, HostedProcess, HostedProcessReport};
use lavashell_hosting_protocol::{
    AttachedInput, AttachedOutput, AttachmentIndex, ColorEncoding, FixedRate, FormatModifier,
    FrameReader, FrameSequence, FrameWriter, GuestDevice, GuestHello, GuestList, GuestMessage,
    GuestToHost, HandedBuffer, HandedSurface, HelloReader, HostMessage, HostToGuest, ListFlow,
    ListPull, NonZeroDuration, Present, PresentTiming, Primaries, RecolorSurface, RefreshConfig,
    RefreshSetting, RefreshTarget, RgbFormat, SceneElement, SceneHead, SceneRevision, SendProgress,
    SocketReader, SocketWriter, SupportedFormat, SupportedFormats, SurfaceAccess, SurfaceAlpha,
    SurfaceAnswer, SurfaceColor, SurfaceFormat, SurfaceId, SurfaceOutcome, SurfacePixels,
    SurfacePlacement, SurfaceRefusal, SurfaceRequest, SurfaceSize, Transfer, UpdateBase,
    YcbcrEncoding, YcbcrFormat, YcbcrModel, YcbcrRange,
};
use lavashell_platform::{DeviceEvent, InputSerial, PointerDevice, PressState};
use lavashell_runtime::window::Window;
use lavashell_runtime::{App, RunError, SetupError, run};
use lavashell_test_fixtures::child_test::{
    ChildTestError, RunningChildTest, running_as_child, spawn_in_child,
};
use lavashell_test_fixtures::{DOUBLE_PRESS, issued_surface_id};
use lavashell_test_platform::{
    AppWakes, FrameInterval, HostScript, RecordedFrames, ScriptedSetup, TestPlatform, app_wakes,
};
use lavashell_test_vulkan::{DmaBufGpuWriter, DmaBufWriteError, write_linear_dma_buf};
use lavashell_vulkan::DRM_FORMAT_MOD_LINEAR;
use rustix::event::{PollFd, PollFlags, poll};
use std::cell::RefCell;
use std::io;
use std::num::{NonZeroU8, NonZeroU32};
use std::os::fd::{AsFd, BorrowedFd, OwnedFd};
use std::os::unix::net::UnixStream;
use std::process::Stdio;
use std::rc::Rc;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;
use vulkan_backend::{
    TriggerDeviceLoss, VulkanTestBackend, vulkan_registered_store,
    vulkan_registered_store_with_loss,
};

const APP_ID: &str = "test.dma_buf_hosting";
const HOST_SIZE: Size = Size::new(Dp::new(240.0), Dp::new(180.0));
const PADDING: Dp = Dp::new(20.0);
const GRAFT_SIZE: Size = Size::new(Dp::new(200.0), Dp::new(100.0));
const SIXTY_HERTZ: FrameInterval = constant!(FrameInterval::per_second(60));
const POINTER: PointerDevice = PointerDevice(1);
const NEUTRAL: Color = Color::rgb(0x0080_8080);

#[derive(Debug, thiserror::Error)]
enum TestError {
    #[error(transparent)]
    Io(#[from] io::Error),
    #[error(transparent)]
    Setup(#[from] SetupError),
    #[error(transparent)]
    RunVulkan(#[from] RunError<TestPlatform<VulkanTestBackend>>),
    #[error(transparent)]
    Platform(#[from] lavashell_test_platform::Error),
    #[error(transparent)]
    Decode(#[from] lavashell_draw_image::ImageFileError),
    #[error(transparent)]
    Connect(#[from] ConnectError),
    #[error(transparent)]
    ChildTest(#[from] ChildTestError),
    #[error(transparent)]
    Handshake(#[from] lavashell_hosting_protocol::HandshakeError),
    #[error(transparent)]
    SendHello(#[from] lavashell_hosting_protocol::SocketSendError),
    #[error(transparent)]
    ReadMessage(#[from] lavashell_hosting_protocol::SocketReadError),
    #[error(transparent)]
    WriteMessage(#[from] lavashell_hosting_protocol::SocketWriteError),
    #[error(transparent)]
    SceneBase(#[from] lavashell_hosting_protocol::BaseNotFinished<SceneRevision>),
    #[error(transparent)]
    Surfaces(#[from] lavashell_ids::IdsExhausted),
    #[error(transparent)]
    DmaBufWrite(#[from] DmaBufWriteError),
    #[error(transparent)]
    Errno(#[from] rustix::io::Errno),
    #[error(transparent)]
    InvalidSize(#[from] lavashell_core::units::NumberError),
    #[error(transparent)]
    Packet(#[from] lavashell_core::retained::UnbalancedRestore),
    #[error(transparent)]
    DuplicateFormat(#[from] lavashell_hosting_protocol::FormatListedTwice),
    #[error(transparent)]
    IntConversion(#[from] std::num::TryFromIntError),
    #[error("the host closed the socket before sending the expected message")]
    HostClosedEarly,
    #[error("the host refused or mis-answered a surface request unexpectedly")]
    UnexpectedSurfaceAnswer,
    #[error("test helper received zero for a non-zero field")]
    ZeroTestValue,
    #[error("the host reported a surface presentation before the surface was eligible")]
    UnexpectedSurfacePresented,
}

type TestResult = Result<(), TestError>;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum DetachCause {
    UnknownSurface,
    DuplicateSurface,
    InvalidBuffer,
    BufferInUse,
    IncompatibleColor,
    Other,
}

impl DetachCause {
    fn of(cause: &GuestDetached) -> Self {
        match cause {
            GuestDetached::UnknownSurface(_) => Self::UnknownSurface,
            GuestDetached::DuplicateSurface(_) => Self::DuplicateSurface,
            GuestDetached::InvalidBuffer { .. } => Self::InvalidBuffer,
            GuestDetached::BufferInUse { .. } => Self::BufferInUse,
            GuestDetached::IncompatibleColor(_) => Self::IncompatibleColor,
            _ => Self::Other,
        }
    }
}

#[derive(Clone, Default)]
struct Detaches(Rc<RefCell<Vec<DetachCause>>>);

impl Detaches {
    fn causes(&self) -> Vec<DetachCause> {
        self.0.borrow().clone()
    }
}

struct Host {
    app: App,
    wakes: AppWakes,
}

struct RawGuest {
    reader: SocketReader<HostToGuest>,
    writer: SocketWriter<GuestToHost>,
    flow: ListFlow<SceneHead, std::vec::IntoIter<SceneElement>>,
}

struct HandedDmaBufs {
    modifier: u64,
    buffers: Vec<(HandedBuffer, OwnedFd)>,
}

fn spawn_guest() -> Result<(RunningChildTest, UnixStream), TestError> {
    let (host_end, guest_end) = UnixStream::pair()?;
    let guest = spawn_in_child(|command| command.stdin(Stdio::from(OwnedFd::from(guest_end))))?;
    Ok((guest, host_end))
}

fn host_app(socket: UnixStream) -> Result<(Host, Detaches), TestError> {
    let (waking, wakes) = app_wakes();
    let detaches = Detaches::default();
    let recording = detaches.clone();
    let mut app = App::new().facts(lavashell_test_fixtures::facts());
    let process =
        HostedProcess::connect(&app.hosted_views(), socket, move |report| match report {
            HostedProcessReport::SceneArrived(_)
            | HostedProcessReport::AccessibilityArrived(_)
            | HostedProcessReport::SurfaceUpdated(_) => waking.wake(),
            HostedProcessReport::Detached(cause) => {
                recording.0.borrow_mut().push(DetachCause::of(cause));
                waking.end();
            }
        })?;
    let window = Window::new("dma-buf", APP_ID).size(HOST_SIZE.width, HOST_SIZE.height);
    app.window(window, move |ui| {
        let root = Modifier::new()
            .size(HOST_SIZE.width, HOST_SIZE.height)
            .background(NEUTRAL)
            .padding(PADDING);
        ui.layout(Axis::Vertical, root, |ui| {
            process.graft(ui, GRAFT_SIZE, Modifier::new());
        });
    })?;
    Ok((Host { app, wakes }, detaches))
}

fn click(script: HostScript, at: Point, nth: u32) -> Result<HostScript, TestError> {
    let button = |state| DeviceEvent::Button {
        pointer: POINTER,
        button: PointerButton::Primary,
        state,
        at,
        time: InputTime(DOUBLE_PRESS.saturating_mul(2 * nth)),
        serial: InputSerial(u64::from(nth)),
    };
    Ok(script
        .report(DeviceEvent::PointerEnter {
            pointer: POINTER,
            surface: issued_surface_id(0)?,
            at,
        })
        .report(button(PressState::Pressed))
        .report(button(PressState::Released)))
}

fn play_vulkan(app: App, script: HostScript) -> Result<RecordedFrames, TestError> {
    play_vulkan_with_store(app, script, vulkan_registered_store())
}

fn play_vulkan_with_store(
    app: App,
    script: HostScript,
    store: lavashell_store::Store,
) -> Result<RecordedFrames, TestError> {
    let (ran, frames) = script.serve(|host| {
        run::<TestPlatform<VulkanTestBackend>>(app, store, |registered| ScriptedSetup {
            host,
            registered,
        })
    });
    ran?;
    Ok(frames?)
}

fn socket_from_stdin() -> io::Result<UnixStream> {
    Ok(UnixStream::from(io::stdin().as_fd().try_clone_to_owned()?))
}

fn connect_raw_guest() -> Result<RawGuest, TestError> {
    let socket = socket_from_stdin()?;
    let mut output = AttachedOutput::new(socket.try_clone()?);
    GuestHello::CURRENT.write_to(&mut FrameWriter::new(&mut output))?;
    assert_eq!(output.send()?, SendProgress::AllSent);
    let input = AttachedInput::<HostToGuest>::new(socket.try_clone()?);
    let mut hello = HelloReader::new(FrameReader::new(input));
    let agreed = hello.read_host_answer(GuestHello::CURRENT)?;
    let mut reader = SocketReader::new(hello.into_frames(), agreed);
    let writer = SocketWriter::new(FrameWriter::new(output), agreed);
    let mut flow = ListFlow::scene();
    loop {
        let attached = reader.read()?.ok_or(TestError::HostClosedEarly)?;
        if let HostMessage::Pull(ListPull {
            list: GuestList::Scene,
            count,
        }) = attached.read
        {
            flow.pull(count);
            break;
        }
    }
    Ok(RawGuest {
        reader,
        writer,
        flow,
    })
}

fn non_zero_u32(value: u32) -> Result<NonZeroU32, TestError> {
    NonZeroU32::new(value).ok_or(TestError::ZeroTestValue)
}

fn non_zero_u8(value: u8) -> Result<NonZeroU8, TestError> {
    NonZeroU8::new(value).ok_or(TestError::ZeroTestValue)
}

fn surface_size(width: u32, height: u32) -> Result<SurfaceSize, TestError> {
    Ok(SurfaceSize {
        width: non_zero_u32(width)?,
        height: non_zero_u32(height)?,
    })
}

fn rgb_pixels(format: RgbFormat) -> SurfacePixels {
    SurfacePixels::Rgb {
        format,
        alpha: SurfaceAlpha::Premultiplied,
    }
}

fn rgb_color(transfer: Transfer) -> SurfaceColor {
    SurfaceColor {
        primaries: Primaries::Srgb,
        transfer,
        encoding: ColorEncoding::Rgb(SurfaceAlpha::Premultiplied),
    }
}

impl RawGuest {
    fn send(&mut self, message: GuestMessage, fds: &[BorrowedFd<'_>]) -> TestResult {
        assert_eq!(
            self.writer.write_message(message, fds)?,
            SendProgress::AllSent
        );
        Ok(())
    }

    fn wait_for_surface_answer(
        &mut self,
        surface: SurfaceId,
    ) -> Result<(SurfaceOutcome, Vec<OwnedFd>), TestError> {
        loop {
            let attached = self.reader.read()?.ok_or(TestError::HostClosedEarly)?;
            if let HostMessage::Surface(SurfaceAnswer {
                surface: answered,
                outcome,
            }) = attached.read
                && answered == surface
            {
                return Ok((outcome, attached.attachments));
            }
        }
    }

    fn wait_for_surface_lost(&mut self, surface: SurfaceId) -> TestResult {
        loop {
            let attached = self.reader.read()?.ok_or(TestError::HostClosedEarly)?;
            if matches!(attached.read, HostMessage::SurfaceLost(lost) if lost == surface) {
                return Ok(());
            }
        }
    }

    fn request_handed_buffers(
        &mut self,
        request: SurfaceRequest,
    ) -> Result<HandedDmaBufs, TestError> {
        let surface = request.surface;
        self.send(GuestMessage::RequestSurface(request), &[])?;
        let (outcome, fds) = self.wait_for_surface_answer(surface)?;
        let SurfaceOutcome::Handed(HandedSurface::Buffers { modifier, buffers }) = outcome else {
            return Err(TestError::UnexpectedSurfaceAnswer);
        };
        let paired: Vec<_> = buffers.as_slice().iter().cloned().zip(fds).collect();
        Ok(HandedDmaBufs {
            modifier: modifier.0,
            buffers: paired,
        })
    }

    fn send_scene(&mut self, revision: u64, elements: Vec<SceneElement>) -> TestResult {
        self.flow.replace(
            SceneHead {
                revision: SceneRevision(revision),
                base: UpdateBase::Empty,
            },
            elements.into_iter(),
        )?;
        assert_eq!(
            self.writer.write_list(&mut self.flow)?,
            SendProgress::AllSent
        );
        Ok(())
    }

    fn wait_for_click(&mut self) -> TestResult {
        loop {
            let attached = self.reader.read()?.ok_or(TestError::HostClosedEarly)?;
            if let HostMessage::Input(forwarded) = attached.read
                && matches!(forwarded.event, InputEvent::Release(_))
            {
                return Ok(());
            }
        }
    }

    fn wait_for_released(
        &mut self,
        surface: SurfaceId,
        buffer: u8,
    ) -> Result<Option<OwnedFd>, TestError> {
        loop {
            let mut attached = self.reader.read()?.ok_or(TestError::HostClosedEarly)?;
            if let HostMessage::Released(released) = attached.read
                && released.surface == surface
                && released.buffer == buffer
            {
                return Ok(attached.attachments.pop());
            }
        }
    }

    fn wait_until_closed(&mut self) -> TestResult {
        while self.reader.read()?.is_some() {}
        Ok(())
    }
}

fn insert_leaf_and_show(
    leaf_id: u64,
    index: u32,
    surface: SurfaceId,
    x: f64,
    y: f64,
) -> Result<Vec<SceneElement>, TestError> {
    let leaf = SceneNodeId(leaf_id);
    let empty = Packet::new(Arc::from([]))?;
    let origin = FinitePoint::try_new(Point::new(Dp::new(x), Dp::new(y)))?;
    Ok(vec![
        SceneElement::Change(Change::Insert {
            parent: None,
            index,
            id: leaf,
            node: Node::Leaf(Content::Packet(empty)),
        }),
        SceneElement::ShowSurface(SurfacePlacement {
            leaf,
            surface,
            origin,
        }),
    ])
}

fn wait_for_sync_fd(fd: &OwnedFd) -> TestResult {
    let mut watched = [PollFd::new(fd, PollFlags::IN)];
    let ready = poll(&mut watched, None)?;
    assert!(ready >= 1);
    assert!(watched[0].revents().contains(PollFlags::IN));
    Ok(())
}

fn pixel_rgb(image: &WorkingImage, x: u32, y: u32) -> [f64; 3] {
    image.pixel(x, y).color_channels()
}

fn near_color(image: &WorkingImage, x: u32, y: u32, expected: WorkingColor) -> bool {
    let actual = pixel_rgb(image, x, y);
    let target = expected.rgb().channels();
    (0..3).all(|channel| (actual[channel] - target[channel]).abs() < 0.03)
}

fn is_red(image: &WorkingImage, x: u32, y: u32) -> bool {
    near_color(image, x, y, WorkingColor::from_srgb_u8(255, 0, 0, 255))
}

fn is_green(image: &WorkingImage, x: u32, y: u32) -> bool {
    near_color(image, x, y, WorkingColor::from_srgb_u8(0, 255, 0, 255))
}

fn is_blue(image: &WorkingImage, x: u32, y: u32) -> bool {
    near_color(image, x, y, WorkingColor::from_srgb_u8(0, 0, 255, 255))
}

fn is_cyan(image: &WorkingImage, x: u32, y: u32) -> bool {
    near_color(image, x, y, WorkingColor::from_srgb_u8(0, 255, 255, 255))
}

fn is_magenta(image: &WorkingImage, x: u32, y: u32) -> bool {
    near_color(image, x, y, WorkingColor::from_srgb_u8(255, 0, 255, 255))
}

fn is_yellow(image: &WorkingImage, x: u32, y: u32) -> bool {
    near_color(image, x, y, WorkingColor::from_srgb_u8(255, 255, 0, 255))
}

fn is_neutral(image: &WorkingImage, x: u32, y: u32) -> bool {
    near_color(
        image,
        x,
        y,
        WorkingColor::from_srgb_u8(0x80, 0x80, 0x80, 255),
    )
}

fn shows_broken_box(image: &WorkingImage) -> bool {
    let dark = |x, y| pixel_rgb(image, x, y).iter().all(|&channel| channel < 0.05);
    let has_amber = (20..56_u32).any(|y| {
        (184..220_u32).any(|x| {
            let [red, green, blue] = pixel_rgb(image, x, y);
            red > green + 0.2 && green > blue + 0.2
        })
    });
    dark(70, 70) && dark(170, 70) && has_amber
}

fn fill_solid_texel(
    handed: &(HandedBuffer, OwnedFd),
    width: u32,
    height: u32,
    texel: &[u8],
) -> TestResult {
    let plane = handed.0.planes.as_slice()[0];
    let width_usize = usize::try_from(width)?;
    let height_usize = usize::try_from(height)?;
    let scanline: Vec<u8> = texel
        .iter()
        .copied()
        .cycle()
        .take(width_usize * texel.len())
        .collect();
    let image_rows: Vec<&[u8]> = vec![scanline.as_slice(); height_usize];
    write_linear_dma_buf(&handed.1, plane.offset, plane.row_stride.get(), &image_rows)?;
    Ok(())
}

fn run_cpu_linear_guest() -> TestResult {
    let mut guest = connect_raw_guest()?;
    let restrictive = SupportedFormats::try_new([SupportedFormat {
        format: SurfaceFormat::Rgb(RgbFormat::Rgb10A2),
        modifiers: vec![FormatModifier(u64::MAX - 1)],
    }])?;
    guest.send(
        GuestMessage::Device(GuestDevice {
            render_node: None,
            formats: restrictive,
        }),
        &[],
    )?;
    let surface = SurfaceId(1);
    let handed = guest.request_handed_buffers(SurfaceRequest {
        surface,
        size: surface_size(40, 30)?,
        pixels: rgb_pixels(RgbFormat::Rgba8),
        primaries: Primaries::Srgb,
        transfer: Transfer::Srgb,
        access: SurfaceAccess::Cpu,
        buffers: non_zero_u8(2)?,
        refresh: RefreshConfig::Variable,
    })?;
    assert_eq!(handed.modifier, DRM_FORMAT_MOD_LINEAR);
    assert_eq!(handed.buffers.len(), 2);

    fill_solid_texel(&handed.buffers[0], 40, 30, &[255, 0, 0, 255])?;
    guest.send(
        GuestMessage::Present(Present {
            surface,
            buffer: 0,
            ready: None,
            timing: PresentTiming::Now,
        }),
        &[],
    )?;
    guest.send_scene(1, insert_leaf_and_show(1, 0, surface, -10.0, 5.0)?)?;

    guest.wait_for_click()?;
    fill_solid_texel(&handed.buffers[1], 40, 30, &[0, 0, 255, 255])?;
    guest.send(
        GuestMessage::Present(Present {
            surface,
            buffer: 1,
            ready: None,
            timing: PresentTiming::Now,
        }),
        &[],
    )?;
    if let Some(release_fd) = guest.wait_for_released(surface, 0)? {
        wait_for_sync_fd(&release_fd)?;
    }

    guest.wait_for_click()?;
    fill_solid_texel(&handed.buffers[0], 40, 30, &[0, 255, 0, 255])?;
    guest.send(
        GuestMessage::Present(Present {
            surface,
            buffer: 0,
            ready: None,
            timing: PresentTiming::Now,
        }),
        &[],
    )?;
    guest.wait_until_closed()
}

#[test]
fn cpu_linear_dma_buf_surface_shows_unscaled_clipped_pixels_and_reuses_released_buffers()
-> TestResult {
    if running_as_child() {
        return run_cpu_linear_guest();
    }
    let (guest, socket) = spawn_guest()?;
    let (host, detaches) = host_app(socket)?;
    let pad = 40_u32;
    let in_surface = (pad + 5, pad + 15);
    let right_of_unscaled_surface = (pad + 25, pad + 15);
    let left_of_graft = (pad - 5, pad + 15);
    let poke = Point::new(PADDING + Dp::new(50.0), PADDING + Dp::new(50.0));
    let density_2x = Density::from_ratio(2.0, 1.0)?;
    let script = HostScript::new(density_2x).record_until_shown(
        APP_ID,
        &host.wakes,
        SIXTY_HERTZ,
        move |frame| {
            is_red(frame, in_surface.0, in_surface.1)
                && is_neutral(
                    frame,
                    right_of_unscaled_surface.0,
                    right_of_unscaled_surface.1,
                )
                && is_neutral(frame, left_of_graft.0, left_of_graft.1)
        },
    );
    let script = click(script, poke, 1)?.record_until_shown(
        APP_ID,
        &host.wakes,
        SIXTY_HERTZ,
        move |frame| is_blue(frame, in_surface.0, in_surface.1),
    );
    let script = click(script, poke, 2)?.record_until_shown(
        APP_ID,
        &host.wakes,
        SIXTY_HERTZ,
        move |frame| is_green(frame, in_surface.0, in_surface.1),
    );
    let frames = play_vulkan(host.app, script)?;
    assert!(frames.of_window(APP_ID).next().is_some());
    assert_eq!(detaches.causes(), Vec::<DetachCause>::new());
    Ok(guest.finish()?)
}

fn send_device_modifiers(
    guest: &mut RawGuest,
    render_node: Option<u64>,
    format: SurfaceFormat,
    modifiers: Vec<FormatModifier>,
) -> TestResult {
    let formats = SupportedFormats::try_new([SupportedFormat { format, modifiers }])?;
    guest.send(
        GuestMessage::Device(GuestDevice {
            render_node,
            formats,
        }),
        &[],
    )
}

fn present_gpu_buffer(
    guest: &mut RawGuest,
    gpu_writer: &mut DmaBufGpuWriter,
    surface: SurfaceId,
    buffer: u8,
    handed: &HandedDmaBufs,
    color: [f32; 4],
    next_attachment: &mut u64,
) -> TestResult {
    let target = &handed.buffers[usize::from(buffer)];
    let planes: Vec<(u64, u32)> = target
        .0
        .planes
        .as_slice()
        .iter()
        .map(|plane| (plane.offset, plane.row_stride.get()))
        .collect();
    let acquire = gpu_writer.clear_and_export_fence(
        &target.1,
        vk::Format::R8G8B8A8_UNORM,
        vk::Extent2D {
            width: 32,
            height: 32,
        },
        handed.modifier,
        &planes,
        color,
    )?;
    let (ready, fds): (Option<AttachmentIndex>, Vec<BorrowedFd<'_>>) = match &acquire {
        Some(fd) => {
            let index = AttachmentIndex(*next_attachment);
            *next_attachment += 1;
            (Some(index), vec![fd.as_fd()])
        }
        None => (None, Vec::new()),
    };
    guest.send(
        GuestMessage::Present(Present {
            surface,
            buffer,
            ready,
            timing: PresentTiming::Now,
        }),
        &fds,
    )
}

fn run_gpu_vulkan_guest() -> TestResult {
    let mut guest = connect_raw_guest()?;
    let mut gpu_writer = DmaBufGpuWriter::new()?;

    let pre_device = guest.request_handed_buffers(SurfaceRequest {
        surface: SurfaceId(89),
        size: surface_size(16, 16)?,
        pixels: rgb_pixels(RgbFormat::Rgba8),
        primaries: Primaries::Srgb,
        transfer: Transfer::Srgb,
        access: SurfaceAccess::Gpu,
        buffers: non_zero_u8(1)?,
        refresh: RefreshConfig::Variable,
    })?;
    assert_eq!(pre_device.modifier, DRM_FORMAT_MOD_LINEAR);
    guest.send(GuestMessage::DestroySurface(SurfaceId(89)), &[])?;

    let render_node = gpu_writer.render_node_id()?;
    let modifiers: Vec<FormatModifier> = gpu_writer
        .supported_modifiers(
            vk::Format::R8G8B8A8_UNORM,
            vk::Extent2D {
                width: 32,
                height: 32,
            },
        )?
        .into_iter()
        .map(FormatModifier)
        .collect();
    assert_ne!(modifiers, Vec::new());
    send_device_modifiers(
        &mut guest,
        render_node,
        SurfaceFormat::Rgb(RgbFormat::Rgba8),
        modifiers.clone(),
    )?;
    expect_surface_refusal(
        &mut guest,
        SurfaceRequest {
            surface: SurfaceId(90),
            size: surface_size(16, 16)?,
            pixels: rgb_pixels(RgbFormat::Rgb10A2),
            primaries: Primaries::Srgb,
            transfer: Transfer::Srgb,
            access: SurfaceAccess::Gpu,
            buffers: non_zero_u8(1)?,
            refresh: RefreshConfig::Variable,
        },
        SurfaceRefusal::UnsupportedFormat,
    )?;

    let surface = SurfaceId(2);
    let handed = guest.request_handed_buffers(SurfaceRequest {
        surface,
        size: surface_size(32, 32)?,
        pixels: rgb_pixels(RgbFormat::Rgba8),
        primaries: Primaries::Srgb,
        transfer: Transfer::Srgb,
        access: SurfaceAccess::Gpu,
        buffers: non_zero_u8(2)?,
        refresh: RefreshConfig::Variable,
    })?;
    assert!(modifiers.contains(&FormatModifier(handed.modifier)));
    assert_eq!(handed.buffers.len(), 2);

    let mut next_attachment = 0_u64;
    present_gpu_buffer(
        &mut guest,
        &mut gpu_writer,
        surface,
        0,
        &handed,
        [0.0, 1.0, 1.0, 1.0],
        &mut next_attachment,
    )?;
    guest.send_scene(1, insert_leaf_and_show(1, 0, surface, 0.0, 0.0)?)?;

    guest.wait_for_click()?;
    present_gpu_buffer(
        &mut guest,
        &mut gpu_writer,
        surface,
        1,
        &handed,
        [1.0, 0.0, 1.0, 1.0],
        &mut next_attachment,
    )?;

    let release_fd = guest
        .wait_for_released(surface, 0)?
        .ok_or(TestError::UnexpectedSurfaceAnswer)?;
    wait_for_sync_fd(&release_fd)?;
    assert!(
        gpu_writer.validation_errors().is_empty(),
        "guest validation errors: {:?}",
        gpu_writer.validation_errors()
    );
    guest.wait_until_closed()
}

#[test]
fn gpu_vulkan_dma_buf_surface_presents_between_separate_vulkan_devices_with_real_sync_fences()
-> TestResult {
    if running_as_child() {
        return run_gpu_vulkan_guest();
    }
    let (guest, socket) = spawn_guest()?;
    let (host, detaches) = host_app(socket)?;
    let pad = 20_u32;
    let sample = (pad + 16, pad + 16);
    let poke = Point::new(PADDING + Dp::new(50.0), PADDING + Dp::new(50.0));
    let script = HostScript::new(Density::ONE).record_until_shown(
        APP_ID,
        &host.wakes,
        SIXTY_HERTZ,
        move |frame| is_cyan(frame, sample.0, sample.1),
    );
    let script = click(script, poke, 1)?.record_until_shown(
        APP_ID,
        &host.wakes,
        SIXTY_HERTZ,
        move |frame| is_magenta(frame, sample.0, sample.1),
    );
    let frames = play_vulkan(host.app, script)?;
    assert!(frames.of_window(APP_ID).next().is_some());
    assert_eq!(detaches.causes(), Vec::<DetachCause>::new());
    Ok(guest.finish()?)
}

fn run_device_replacement_guest() -> TestResult {
    let mut guest = connect_raw_guest()?;
    let surface = SurfaceId(50);
    let handed = guest.request_handed_buffers(SurfaceRequest {
        surface,
        size: surface_size(24, 24)?,
        pixels: rgb_pixels(RgbFormat::Rgba8),
        primaries: Primaries::Srgb,
        transfer: Transfer::Srgb,
        access: SurfaceAccess::Cpu,
        buffers: non_zero_u8(1)?,
        refresh: RefreshConfig::Variable,
    })?;
    fill_solid_texel(&handed.buffers[0], 24, 24, &[255, 0, 0, 255])?;
    guest.send(
        GuestMessage::Present(Present {
            surface,
            buffer: 0,
            ready: None,
            timing: PresentTiming::Now,
        }),
        &[],
    )?;
    guest.send_scene(1, insert_leaf_and_show(1, 0, surface, 0.0, 0.0)?)?;

    guest.wait_for_surface_lost(surface)?;

    let recreated = guest.request_handed_buffers(SurfaceRequest {
        surface,
        size: surface_size(24, 24)?,
        pixels: rgb_pixels(RgbFormat::Rgba8),
        primaries: Primaries::Srgb,
        transfer: Transfer::Srgb,
        access: SurfaceAccess::Cpu,
        buffers: non_zero_u8(1)?,
        refresh: RefreshConfig::Variable,
    })?;
    fill_solid_texel(&recreated.buffers[0], 24, 24, &[0, 255, 0, 255])?;
    guest.send(
        GuestMessage::Present(Present {
            surface,
            buffer: 0,
            ready: None,
            timing: PresentTiming::Now,
        }),
        &[],
    )?;
    guest.send_scene(2, insert_leaf_and_show(1, 0, surface, 0.0, 0.0)?)?;
    guest.wait_until_closed()
}

#[test]
fn host_gpu_device_replacement_reports_surface_lost_without_detaching_and_allows_recreation()
-> TestResult {
    if running_as_child() {
        return run_device_replacement_guest();
    }
    let (guest, socket) = spawn_guest()?;
    let (host, detaches) = host_app(socket)?;
    let (loss_tx, loss_rx) = lavashell_actor::mailbox();
    let loss_tx = Mutex::new(Some(loss_tx));
    let pad = 20_u32;
    let sample = (pad + 12, pad + 12);
    let poke = Point::new(PADDING + Dp::new(50.0), PADDING + Dp::new(50.0));
    let script = HostScript::new(Density::ONE).record_until_shown(
        APP_ID,
        &host.wakes,
        SIXTY_HERTZ,
        move |frame| {
            if is_red(frame, sample.0, sample.1) {
                if let Some(tx) = loss_tx
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .take()
                {
                    assert_eq!(tx.deliver(TriggerDeviceLoss), Ok(()));
                }
                true
            } else {
                false
            }
        },
    );
    let script = click(script, poke, 1)?.record_until_shown(
        APP_ID,
        &host.wakes,
        SIXTY_HERTZ,
        move |frame| is_green(frame, sample.0, sample.1),
    );
    let frames = play_vulkan_with_store(
        host.app,
        script,
        vulkan_registered_store_with_loss(Some(loss_rx)),
    )?;
    assert!(frames.of_window(APP_ID).next().is_some());
    assert_eq!(detaches.causes(), Vec::<DetachCause>::new());
    Ok(guest.finish()?)
}

fn run_rgb10a2_rgbaf16_recolor_guest() -> TestResult {
    let mut guest = connect_raw_guest()?;
    let s10 = SurfaceId(10);
    let s16 = SurfaceId(11);
    let handed_10 = guest.request_handed_buffers(SurfaceRequest {
        surface: s10,
        size: surface_size(24, 24)?,
        pixels: rgb_pixels(RgbFormat::Rgb10A2),
        primaries: Primaries::Srgb,
        transfer: Transfer::Srgb,
        access: SurfaceAccess::Cpu,
        buffers: non_zero_u8(1)?,
        refresh: RefreshConfig::Variable,
    })?;
    let handed_16 = guest.request_handed_buffers(SurfaceRequest {
        surface: s16,
        size: surface_size(24, 24)?,
        pixels: rgb_pixels(RgbFormat::RgbaF16),
        primaries: Primaries::Srgb,
        transfer: Transfer::Linear,
        access: SurfaceAccess::Cpu,
        buffers: non_zero_u8(1)?,
        refresh: RefreshConfig::Variable,
    })?;

    let yellow_10: u32 = 1023 | (1023 << 10) | (3 << 30);
    fill_solid_texel(&handed_10.buffers[0], 24, 24, &yellow_10.to_le_bytes())?;

    let half_red: [u16; 4] = [0x3800, 0x0000, 0x0000, 0x3C00];
    let mut f16_pixel = [0_u8; 8];
    for (index, bits) in half_red.into_iter().enumerate() {
        f16_pixel[index * 2..index * 2 + 2].copy_from_slice(&bits.to_le_bytes());
    }
    fill_solid_texel(&handed_16.buffers[0], 24, 24, &f16_pixel)?;

    for surface in [s10, s16] {
        guest.send(
            GuestMessage::Present(Present {
                surface,
                buffer: 0,
                ready: None,
                timing: PresentTiming::Now,
            }),
            &[],
        )?;
    }
    let mut elements = insert_leaf_and_show(1, 0, s10, 0.0, 0.0)?;
    elements.extend(insert_leaf_and_show(2, 1, s16, 30.0, 0.0)?);
    guest.send_scene(1, elements)?;

    guest.wait_for_click()?;
    guest.send(
        GuestMessage::RecolorSurface(RecolorSurface {
            surface: s16,
            color: rgb_color(Transfer::Srgb),
        }),
        &[],
    )?;

    loop {
        let attached = guest.reader.read()?.ok_or(TestError::HostClosedEarly)?;
        if matches!(attached.read, HostMessage::Released(_)) {
            return Err(TestError::UnexpectedSurfaceAnswer);
        }
        if let HostMessage::Input(forwarded) = attached.read
            && matches!(forwarded.event, InputEvent::Release(_))
        {
            break;
        }
    }
    guest.send(GuestMessage::DestroySurface(s16), &[])?;
    guest.wait_until_closed()
}

#[test]
fn rgb10a2_rgbaf16_recolor_without_release_and_destroy_surface() -> TestResult {
    if running_as_child() {
        return run_rgb10a2_rgbaf16_recolor_guest();
    }
    let (guest, socket) = spawn_guest()?;
    let (host, detaches) = host_app(socket)?;
    let pad = 20_u32;
    let p10 = (pad + 12, pad + 12);
    let p16 = (pad + 42, pad + 12);
    let poke = Point::new(PADDING + Dp::new(80.0), PADDING + Dp::new(50.0));
    let linear_half_red = WorkingColor::from_srgb_u8(188, 0, 0, 255);
    let srgb_half_red = WorkingColor::from_srgb_u8(128, 0, 0, 255);
    let script = HostScript::new(Density::ONE).record_until_shown(
        APP_ID,
        &host.wakes,
        SIXTY_HERTZ,
        move |frame| {
            is_yellow(frame, p10.0, p10.1) && near_color(frame, p16.0, p16.1, linear_half_red)
        },
    );
    let script = click(script, poke, 1)?.record_until_shown(
        APP_ID,
        &host.wakes,
        SIXTY_HERTZ,
        move |frame| near_color(frame, p16.0, p16.1, srgb_half_red),
    );
    let script = click(script, poke, 2)?.record_until_shown(
        APP_ID,
        &host.wakes,
        SIXTY_HERTZ,
        move |frame| is_neutral(frame, p16.0, p16.1),
    );
    let frames = play_vulkan(host.app, script)?;
    assert!(frames.of_window(APP_ID).next().is_some());
    assert_eq!(detaches.causes(), Vec::<DetachCause>::new());
    Ok(guest.finish()?)
}

fn wait_for_surface_due(
    guest: &mut RawGuest,
    surface: SurfaceId,
) -> Result<FrameSequence, TestError> {
    loop {
        let attached = guest.reader.read()?.ok_or(TestError::HostClosedEarly)?;
        if let HostMessage::FrameDue(due) = attached.read
            && due.target == RefreshTarget::Surface(surface)
        {
            return Ok(due.sequence);
        }
    }
}

fn wait_for_surface_presented(
    guest: &mut RawGuest,
    surface: SurfaceId,
    expected: FrameSequence,
) -> TestResult {
    loop {
        let attached = guest.reader.read()?.ok_or(TestError::HostClosedEarly)?;
        if let HostMessage::Presented(presented) = attached.read
            && presented.target == RefreshTarget::Surface(surface)
            && presented.sequence == Some(expected)
        {
            return Ok(());
        }
    }
}

fn expect_surface_refusal(
    guest: &mut RawGuest,
    request: SurfaceRequest,
    expected: SurfaceRefusal,
) -> TestResult {
    let surface = request.surface;
    guest.send(GuestMessage::RequestSurface(request), &[])?;
    let (outcome, fds) = guest.wait_for_surface_answer(surface)?;
    assert_eq!(outcome, SurfaceOutcome::Refused(expected));
    assert!(fds.is_empty());
    Ok(())
}

fn verify_surface_refusals(guest: &mut RawGuest) -> TestResult {
    expect_surface_refusal(
        guest,
        SurfaceRequest {
            surface: SurfaceId(20),
            size: surface_size(u32::MAX, u32::MAX)?,
            pixels: rgb_pixels(RgbFormat::Rgba8),
            primaries: Primaries::Srgb,
            transfer: Transfer::Srgb,
            access: SurfaceAccess::Cpu,
            buffers: non_zero_u8(1)?,
            refresh: RefreshConfig::Variable,
        },
        SurfaceRefusal::LargerThanDevice,
    )?;
    expect_surface_refusal(
        guest,
        SurfaceRequest {
            surface: SurfaceId(21),
            size: surface_size(16, 16)?,
            pixels: SurfacePixels::Ycbcr {
                format: YcbcrFormat::Nv12,
                encoding: YcbcrEncoding {
                    model: YcbcrModel::Bt709,
                    range: YcbcrRange::Narrow,
                },
            },
            primaries: Primaries::Srgb,
            transfer: Transfer::Srgb,
            access: SurfaceAccess::Cpu,
            buffers: non_zero_u8(1)?,
            refresh: RefreshConfig::Variable,
        },
        SurfaceRefusal::UnsupportedFormat,
    )?;
    send_device_modifiers(
        guest,
        None,
        SurfaceFormat::Rgb(RgbFormat::Rgba8),
        vec![FormatModifier(u64::MAX - 1)],
    )?;
    expect_surface_refusal(
        guest,
        SurfaceRequest {
            surface: SurfaceId(23),
            size: surface_size(16, 16)?,
            pixels: rgb_pixels(RgbFormat::Rgba8),
            primaries: Primaries::Srgb,
            transfer: Transfer::Srgb,
            access: SurfaceAccess::Gpu,
            buffers: non_zero_u8(1)?,
            refresh: RefreshConfig::Variable,
        },
        SurfaceRefusal::UnsupportedFormat,
    )?;
    send_device_modifiers(
        guest,
        None,
        SurfaceFormat::Rgb(RgbFormat::Rgba8),
        vec![FormatModifier(DRM_FORMAT_MOD_LINEAR)],
    )
}

fn verify_paced_surface_present(guest: &mut RawGuest) -> TestResult {
    let paced = SurfaceId(22);
    let handed = guest.request_handed_buffers(SurfaceRequest {
        surface: paced,
        size: surface_size(16, 16)?,
        pixels: rgb_pixels(RgbFormat::Rgba8),
        primaries: Primaries::Srgb,
        transfer: Transfer::Srgb,
        access: SurfaceAccess::Cpu,
        buffers: non_zero_u8(2)?,
        refresh: RefreshConfig::Variable,
    })?;
    let interval = NonZeroDuration::new(Duration::from_millis(16))
        .ok_or(TestError::UnexpectedSurfaceAnswer)?;
    guest.send(
        GuestMessage::SetRefresh(RefreshSetting {
            target: RefreshTarget::Surface(paced),
            refresh: RefreshConfig::Fixed(FixedRate::Interval(interval)),
        }),
        &[],
    )?;
    guest.send_scene(1, insert_leaf_and_show(1, 0, paced, 0.0, 0.0)?)?;
    let due_sequence = wait_for_surface_due(guest, paced)?;
    guest.send(
        GuestMessage::SetRefresh(RefreshSetting {
            target: RefreshTarget::Surface(paced),
            refresh: RefreshConfig::Variable,
        }),
        &[],
    )?;
    fill_solid_texel(&handed.buffers[0], 16, 16, &[0, 255, 0, 255])?;
    guest.send(
        GuestMessage::Present(Present {
            surface: paced,
            buffer: 0,
            ready: None,
            timing: PresentTiming::Due(due_sequence),
        }),
        &[],
    )?;
    wait_for_surface_presented(guest, paced, due_sequence)?;
    fill_solid_texel(&handed.buffers[1], 16, 16, &[0, 0, 255, 255])?;
    guest.send(
        GuestMessage::Present(Present {
            surface: paced,
            buffer: 1,
            ready: None,
            timing: PresentTiming::Now,
        }),
        &[],
    )
}

fn run_refusals_and_paced_surface_guest() -> TestResult {
    let mut guest = connect_raw_guest()?;
    verify_surface_refusals(&mut guest)?;
    verify_paced_surface_present(&mut guest)?;
    guest.wait_until_closed()
}

#[test]
fn surface_refusals_do_not_detach_and_per_surface_refresh_nudges_and_reports_presented()
-> TestResult {
    if running_as_child() {
        return run_refusals_and_paced_surface_guest();
    }
    let (guest, socket) = spawn_guest()?;
    let (host, detaches) = host_app(socket)?;
    let pad = 20_u32;
    let sample = (pad + 8, pad + 8);
    let script = HostScript::new(Density::ONE).record_until_shown(
        APP_ID,
        &host.wakes,
        SIXTY_HERTZ,
        move |frame| is_blue(frame, sample.0, sample.1),
    );
    let frames = play_vulkan(host.app, script)?;
    assert!(frames.of_window(APP_ID).next().is_some());
    assert_eq!(detaches.causes(), Vec::<DetachCause>::new());
    Ok(guest.finish()?)
}

fn verify_detach_on_fault(
    expected: DetachCause,
    run_guest: impl FnOnce() -> TestResult,
) -> TestResult {
    if running_as_child() {
        return run_guest();
    }
    let (guest, socket) = spawn_guest()?;
    let (host, detaches) = host_app(socket)?;
    let script = HostScript::new(Density::ONE).record_until_shown(
        APP_ID,
        &host.wakes,
        SIXTY_HERTZ,
        shows_broken_box,
    );
    let frames = play_vulkan(host.app, script)?;
    assert!(frames.of_window(APP_ID).next().is_some());
    assert_eq!(detaches.causes(), vec![expected]);
    Ok(guest.finish()?)
}

#[test]
fn invalid_buffer_index_detaches_the_guest() -> TestResult {
    verify_detach_on_fault(DetachCause::InvalidBuffer, || {
        let mut guest = connect_raw_guest()?;
        let surface = SurfaceId(30);
        let handed = guest.request_handed_buffers(SurfaceRequest {
            surface,
            size: surface_size(16, 16)?,
            pixels: rgb_pixels(RgbFormat::Rgba8),
            primaries: Primaries::Srgb,
            transfer: Transfer::Srgb,
            access: SurfaceAccess::Cpu,
            buffers: non_zero_u8(1)?,
            refresh: RefreshConfig::Variable,
        })?;
        assert_eq!(handed.buffers.len(), 1);
        guest.send(
            GuestMessage::Present(Present {
                surface,
                buffer: 5,
                ready: None,
                timing: PresentTiming::Now,
            }),
            &[],
        )?;
        guest.wait_until_closed()
    })
}

#[test]
fn presenting_an_in_use_buffer_detaches_the_guest() -> TestResult {
    verify_detach_on_fault(DetachCause::BufferInUse, || {
        let mut guest = connect_raw_guest()?;
        let surface = SurfaceId(31);
        let handed = guest.request_handed_buffers(SurfaceRequest {
            surface,
            size: surface_size(16, 16)?,
            pixels: rgb_pixels(RgbFormat::Rgba8),
            primaries: Primaries::Srgb,
            transfer: Transfer::Srgb,
            access: SurfaceAccess::Cpu,
            buffers: non_zero_u8(2)?,
            refresh: RefreshConfig::Variable,
        })?;
        assert_eq!(handed.buffers.len(), 2);
        let present = Present {
            surface,
            buffer: 0,
            ready: None,
            timing: PresentTiming::Now,
        };
        guest.send(GuestMessage::Present(present), &[])?;
        guest.send(GuestMessage::Present(present), &[])?;
        guest.wait_until_closed()
    })
}

#[test]
fn duplicate_surface_request_detaches_the_guest() -> TestResult {
    verify_detach_on_fault(DetachCause::DuplicateSurface, || {
        let mut guest = connect_raw_guest()?;
        let request = SurfaceRequest {
            surface: SurfaceId(32),
            size: surface_size(16, 16)?,
            pixels: rgb_pixels(RgbFormat::Rgba8),
            primaries: Primaries::Srgb,
            transfer: Transfer::Srgb,
            access: SurfaceAccess::Cpu,
            buffers: non_zero_u8(1)?,
            refresh: RefreshConfig::Variable,
        };
        guest.send(GuestMessage::RequestSurface(request), &[])?;
        guest.send(GuestMessage::RequestSurface(request), &[])?;
        guest.wait_until_closed()
    })
}

#[test]
fn showing_an_unknown_surface_detaches_the_guest() -> TestResult {
    verify_detach_on_fault(DetachCause::UnknownSurface, || {
        let mut guest = connect_raw_guest()?;
        guest.send_scene(1, insert_leaf_and_show(1, 0, SurfaceId(99), 0.0, 0.0)?)?;
        guest.wait_until_closed()
    })
}

#[test]
fn recoloring_with_incompatible_color_encoding_detaches_the_guest() -> TestResult {
    verify_detach_on_fault(DetachCause::IncompatibleColor, || {
        let mut guest = connect_raw_guest()?;
        let surface = SurfaceId(33);
        let handed = guest.request_handed_buffers(SurfaceRequest {
            surface,
            size: surface_size(16, 16)?,
            pixels: rgb_pixels(RgbFormat::Rgba8),
            primaries: Primaries::Srgb,
            transfer: Transfer::Srgb,
            access: SurfaceAccess::Cpu,
            buffers: non_zero_u8(1)?,
            refresh: RefreshConfig::Variable,
        })?;
        assert_eq!(handed.buffers.len(), 1);
        guest.send(
            GuestMessage::RecolorSurface(RecolorSurface {
                surface,
                color: SurfaceColor {
                    primaries: Primaries::Srgb,
                    transfer: Transfer::Srgb,
                    encoding: ColorEncoding::Ycbcr(YcbcrEncoding {
                        model: YcbcrModel::Bt709,
                        range: YcbcrRange::Narrow,
                    }),
                },
            }),
            &[],
        )?;
        guest.wait_until_closed()
    })
}
