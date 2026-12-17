// SPDX-License-Identifier: GPL-3.0-only
use super::TestError;
use super::motion::{down, finger, hovering, mouse};
use super::simulated::{
    AospHost, AospReports, AospStreams, DisplaySurface, FrameTimeline, HostMessage, HostScreen,
    HostState, HostWindow, NativeWindow, SIDE, ScreenMessage,
};
use crate::host::added_screens::AddedScreens;
use crate::host::window_timing::WindowTiming;
use crate::host::{AospError, AospHostError};
use crate::input::{MotionEvent, MouseAction};
use crate::layout_size::LayoutSize;
use crate::native_window::Presentation;
use crate::output::HostDisplay;
use crate::scroll_factors::ScrollFactors;
use crate::settings::HostConfiguration;
use crate::theme_fonts::ThemedFamilies;
use icu_locale_core::langid;
use lavashell_actor::{
    Merge, MergeEffect, Receiver, Sender, SteppedClock, SystemClock, lock_ignoring_poison, mailbox,
};
use lavashell_core::FlagSet;
use lavashell_core::animation::PlaybackRate;
use lavashell_core::frame::{FrameDemand, FrameTimer, PresentationFlags};
use lavashell_core::local::{HostLocal, LocalKey, LocalReport};
use lavashell_core::output::{MonitorInfo, OutputRequest};
use lavashell_core::platform::{
    ANIMATION_SPEED, AnimationSpeed, COLOR_SCHEME, ColorScheme, DOUBLE_PRESS, FONT_ROLES,
    FontRoles, GestureThresholds, LAYOUT_DIRECTION, LOCALES, LONG_PRESS, LayoutDirection,
    SCROLL_PHYSICS, SLOP, SYSTEM_PALETTES, ScrollPhysics,
};
use lavashell_core::preferences::{MOTION, MotionPreference, TEXT_SCALING, TextScaling};
use lavashell_core::prelude::{Density, Dp, DpExt, FrameTime, PixelScale, Point, PxExt, Size};
use lavashell_core::surface::SurfaceId;
use lavashell_core::ui::{PointerKind, TouchId};
use lavashell_core::units::{DpPerSecond, Positive};
use lavashell_core::view::{Cursor, TouchSample};
use lavashell_core::window::{Edges, WindowActivation, WindowCapabilities, WindowState};
use lavashell_ids::IdsExhausted;
use lavashell_platform::{
    AccessibilityEvent, CreateRefusal, DeviceEvent, DisplayFrameTiming, InputRequest, OutputEvent,
    OutputId, PlatformEvent, PlatformLinks, PlatformRequest, PointerDevice, Reports, Role,
    StreamTask, SurfaceAppearance, SurfaceAttachment, SurfaceControl, SurfaceEvent, SurfaceRequest,
    SurfaceSpec, TimingEvent, WatchEvent, WatchRequest, WindowPlacement, WindowRole,
};
use lavashell_renderer_vulkan::{SwapchainImageAccess, VulkanWindow};
use lavashell_test_fixtures::{
    FrameFailure, ReportReading, Reported, input_time_at_millis, issued_surface_id, read_report,
    system_palettes,
};
use std::collections::BTreeSet;
use std::fmt;
use std::sync::{Arc, Mutex, mpsc};
use std::time::Duration;

mod accessibility;
mod display_frames;
pub(super) mod drags;
mod first_frames;
mod font_roles;
mod frame_timing;
mod host_display;
mod keyboard;
mod layout_size;
mod presentation_timing;
mod screens;
mod scroll_wheel;
mod text_input;
mod watches;

const MAIN_SCREEN: OutputId = OutputId(0);
const MOUSE: PointerDevice = PointerDevice(MAIN_SCREEN.0);

fn first_surface() -> Result<SurfaceId, IdsExhausted> {
    issued_surface_id(1)
}

fn second_surface() -> Result<SurfaceId, IdsExhausted> {
    issued_surface_id(2)
}

const REFRESH: Duration = Duration::from_millis(16);
const HOST_ANIMATION_SPEED: AnimationSpeed = AnimationSpeed::Off;
const GESTURES: GestureThresholds = GestureThresholds {
    slop: Dp::new(8.0),
    long_press: Duration::from_millis(400),
    double_press: Duration::from_millis(300),
};

const HOST_SCROLL_PHYSICS: ScrollPhysics = lavashell_core::constant!(ScrollPhysics::new(
    DpPerSecond::new(40.0),
    DpPerSecond::new(6000.0),
    0.02
));

const HOST_SCROLL_FACTORS: ScrollFactors = ScrollFactors {
    horizontal_pixels: lavashell_core::constant!(Positive::try_new(48.0)),
    vertical_pixels: lavashell_core::constant!(Positive::try_new(64.0)),
};

#[derive(Debug, PartialEq)]
enum Sent {
    Surface(SurfaceId, SurfaceEvent),
    CreateRefused(SurfaceId, CreateRefusal),
    Output(OutputEvent),
    Local(LocalKey),
    Device(DeviceEvent),
    Watch(WatchEvent),
    Accessibility(AccessibilityEvent),
    WatchesEnded,
    DisplayReady(SurfaceId),
    DisplayReadyAt(SurfaceId, DisplayFrameTiming),
    Presented {
        surface: SurfaceId,
        sequence: u64,
        time: Option<Duration>,
        refresh: Option<Duration>,
        flags: PresentationFlags,
    },
    TimedBy(SurfaceId, FrameTimer),
    Attach(SurfaceId, SwapchainImageAccess),
    Presenting(Option<Duration>),
    Detach(SurfaceId),
    Unexpected,
}

impl Merge for Sent {
    type Key = ();

    fn effect(&self) -> MergeEffect<()> {
        MergeEffect::Appends
    }
}

#[derive(Clone, Default)]
struct KeptReports(Arc<Mutex<Vec<LocalReport>>>);

impl KeptReports {
    fn keep(&self, report: LocalReport) -> Sent {
        let key = report.key();
        lock_ignoring_poison(&self.0).push(report);
        Sent::Local(key)
    }

    fn take(&self) -> Vec<LocalReport> {
        std::mem::take(&mut *lock_ignoring_poison(&self.0))
    }
}

fn values_of<T: Clone + PartialEq + fmt::Debug + Send + 'static>(
    reports: &[LocalReport],
    local: &'static HostLocal<T>,
) -> Result<Vec<ReportReading<T>>, FrameFailure> {
    let readings = (reports.iter())
        .map(|report| read_report(report, local))
        .collect::<Result<Vec<_>, _>>()?;
    Ok(readings
        .into_iter()
        .filter(|read| *read != Reported::OtherLocal)
        .collect())
}

fn key_of<T: Clone + PartialEq + fmt::Debug + Send + 'static>(
    local: &'static HostLocal<T>,
) -> LocalKey {
    LocalReport::withdrawn(local).key()
}

fn reported_once<T>(value: T) -> [Reported<T>; 1] {
    [Reported::Value(value)]
}

fn reports() -> (AospReports, Receiver<Sent>, KeptReports) {
    let (sender, sent) = mailbox();
    let kept = KeptReports::default();
    (reports_sent_to(&sender, &kept), sent, kept)
}

fn reports_sent_to(sender: &Sender<Sent>, kept: &KeptReports) -> AospReports {
    let kept = kept.clone();
    Reports {
        view: sender.outlet(move |event: PlatformEvent| match event {
            PlatformEvent::Surface(surface, event) => Sent::Surface(surface, event),
            PlatformEvent::CreateRefused(surface, refusal) => Sent::CreateRefused(surface, refusal),
            PlatformEvent::Output(event) => Sent::Output(event),
            PlatformEvent::Local(report) => kept.keep(report),
            PlatformEvent::Device(event) => Sent::Device(event),
            PlatformEvent::Watch(event) => Sent::Watch(event),
            PlatformEvent::Accessibility(event) => Sent::Accessibility(event),
            _ => Sent::Unexpected,
        }),
        scheduler: sender.outlet(|event: TimingEvent| match event {
            TimingEvent::DisplayReady(surface) => Sent::DisplayReady(surface),
            TimingEvent::DisplayReadyAt { surface, timing } => {
                Sent::DisplayReadyAt(surface, timing)
            }
            TimingEvent::Presented {
                surface,
                frame,
                time,
                refresh,
                flags,
            } => Sent::Presented {
                surface,
                sequence: frame.sequence,
                time,
                refresh,
                flags,
            },
            TimingEvent::TimedBy { surface, timer } => Sent::TimedBy(surface, timer),
            TimingEvent::Discarded { .. } => Sent::Unexpected,
        }),
        renderer: sender.outlet(
            |attachment: SurfaceAttachment<NativeWindow, VulkanWindow>| match attachment {
                SurfaceAttachment::Attach(attach) => {
                    Sent::Attach(attach.surface, attach.window.swapchain_image_access())
                }
                SurfaceAttachment::Control { message, .. } => match message {},
                SurfaceAttachment::Detach(surface) => Sent::Detach(surface),
            },
        ),
        streams: sender.outlet(|_: StreamTask<AospStreams>| Sent::Unexpected),
        clock: Arc::new(SystemClock::start()),
    }
}

struct Host {
    state: HostState,
    added: AddedScreens,
    requests: Sender<PlatformRequest>,
    received: Receiver<PlatformRequest>,
    reports: AospReports,
    sent: Receiver<Sent>,
}

impl Host {
    fn new(display: HostDisplay) -> Self {
        let (sender, sent) = mailbox();
        let reports = reports_sent_to(&sender, &KeptReports::default());
        let (requests, received) = mailbox();
        let added = AddedScreens::new(display);
        let timing = WindowTiming {
            presentation: Presentation::AtFrameTime,
            reports_presentation: false,
            display_frames: None,
        };
        let mut state = HostState::new(timing, added.clone(), Arc::default(), move |message| {
            if matches!(message, HostMessage::WatchesEnded)
                && sender.deliver(Sent::WatchesEnded).is_err()
            {
                log::debug!("the ended test did not read the end of the watches");
            }
        });
        state.screens.admit_added(&reports);
        Self {
            state,
            added,
            requests,
            received,
            reports,
            sent,
        }
    }

    fn sent(&self) -> Result<Vec<Sent>, TestError> {
        Ok(self.sent.take_arrived()?)
    }

    fn next_sent(&self) -> Result<Vec<Sent>, TestError> {
        Ok(self.sent.take()?)
    }

    fn handle(&mut self, message: HostMessage) -> Result<(), AospError> {
        let _requests_open_while_the_host_lives =
            self.state.handle(message, &self.received, &self.reports)?;
        Ok(())
    }

    fn request(&mut self, request: PlatformRequest) -> Result<(), AospError> {
        let _received_by_this_host = self.requests.deliver(request);
        self.handle(HostMessage::Requests)
    }

    fn execute(&mut self, request: SurfaceRequest) -> Result<(), AospError> {
        self.request(PlatformRequest::Surface(request))
    }

    fn watch(&mut self, request: WatchRequest) -> Result<(), AospError> {
        self.request(PlatformRequest::Watch(request))
    }

    fn add_screen(&mut self, display: HostDisplay) -> Result<OutputId, TestError> {
        let output = (self.added.add(display)).map_err(AospHostError::NumberScreen)?;
        self.handle(HostMessage::ScreensAdded)?;
        Ok(output)
    }

    fn on_screen(&mut self, output: OutputId, message: ScreenMessage) -> Result<(), AospError> {
        self.handle(HostMessage::Screen(output, message))
    }

    fn on_main_screen(&mut self, message: ScreenMessage) -> Result<(), AospError> {
        self.on_screen(MAIN_SCREEN, message)
    }

    fn created(&mut self, window: NativeWindow) -> Result<(), AospError> {
        let window = HostWindow::display_timed(window);
        self.on_main_screen(ScreenMessage::SurfaceCreated(window))
    }

    fn changed(&mut self) -> Result<(), AospError> {
        self.on_main_screen(ScreenMessage::SurfaceChanged)
    }

    fn set_layout_size(&mut self, size: Option<LayoutSize>) -> Result<(), AospError> {
        self.on_main_screen(ScreenMessage::LayoutSize(size))
    }

    fn display_changed(&mut self, display: HostDisplay) -> Result<(), AospError> {
        self.on_main_screen(ScreenMessage::DisplayChanged(display))
    }

    fn destroyed(&mut self) -> Result<mpsc::Receiver<()>, AospError> {
        let (retired, waiter) = mpsc::sync_channel(1);
        self.on_main_screen(ScreenMessage::SurfaceDestroyed(retired))?;
        Ok(waiter)
    }

    fn frame(&mut self) -> Result<(), AospError> {
        self.handle(HostMessage::TimelineFrame {
            clock: SteppedClock::default(),
            at: REFRESH,
        })
    }

    fn motion(&mut self, event: MotionEvent) -> Result<(), AospError> {
        self.motion_on(MAIN_SCREEN, event)
    }

    fn motion_on(&mut self, output: OutputId, event: MotionEvent) -> Result<(), AospError> {
        self.handle(HostMessage::Motion(output, event))
    }

    fn destroy_returned(self, waiter: &mpsc::Receiver<()>) -> bool {
        drop(self);
        waiter.recv().is_ok()
    }
}

fn take_until(sent: &Receiver<Sent>, last: &Sent) -> Result<Vec<Sent>, TestError> {
    let mut taken = Vec::new();
    while !taken.contains(last) {
        taken.extend(sent.take()?);
    }
    Ok(taken)
}

fn create(surface: SurfaceId) -> SurfaceRequest {
    create_as(surface, window_role(WindowPlacement::Windowed))
}

fn create_on(surface: SurfaceId, output: OutputId) -> SurfaceRequest {
    let placement = WindowPlacement::Fullscreen {
        output: Some(output),
    };
    create_as(surface, window_role(placement))
}

fn window_role(placement: WindowPlacement) -> Role {
    Role::Window(WindowRole {
        title: "app".to_owned(),
        app_id: "test.app".to_owned(),
        min_size: None,
        placement,
        draws_decorations: false,
    })
}

fn create_as(surface: SurfaceId, role: Role) -> SurfaceRequest {
    let appearance = SurfaceAppearance {
        transparent: false,
        output: OutputRequest::default(),
        hdr_metadata: None,
        background_blur: false,
    };
    let spec = SurfaceSpec {
        size: Size::new(320.dp(), 240.dp()),
        appearance,
        role,
    };
    SurfaceRequest::Create {
        surface,
        spec: Box::new(spec),
    }
}

fn window(display: &DisplaySurface) -> NativeWindow {
    NativeWindow::new(display.window())
}

fn display(density: Density) -> HostDisplay {
    HostDisplay {
        width: SIDE.px(),
        height: SIDE.px(),
        density,
        refresh: Some(REFRESH),
    }
}

fn two_pixels_per_dp() -> Result<Density, TestError> {
    Ok(Density::from_ratio(2.0, 1.0)?)
}

fn added(side: i32) -> Vec<Sent> {
    added_on(MAIN_SCREEN, square(side), REFRESH)
}

fn added_on(output: OutputId, size: Size, refresh: Duration) -> Vec<Sent> {
    let mut reported = vec![Sent::Output(OutputEvent::Added(output))];
    reported.extend(updated_on(output, size, refresh));
    reported
}

fn updated(side: i32) -> [Sent; 2] {
    updated_on(MAIN_SCREEN, square(side), REFRESH)
}

fn updated_on(output: OutputId, size: Size, refresh: Duration) -> [Sent; 2] {
    let monitor = MonitorInfo {
        name: None,
        description: None,
        size,
        physical_size: None,
    };
    [
        Sent::Output(OutputEvent::Updated(output, monitor)),
        Sent::Output(OutputEvent::Refresh(output, Some(refresh))),
    ]
}

fn square(side: i32) -> Size {
    Size::new(side.dp(), side.dp())
}

fn displayed(display: HostDisplay) -> Result<Host, TestError> {
    let host = Host::new(display);
    let _output_reported = host.sent()?;
    Ok(host)
}

fn timeline_host(start: Duration) -> Result<(AospHost, HostScreen, FrameTimeline), AospHostError> {
    AospHost::with_frame_timeline(
        display(Density::ONE),
        configuration(ColorScheme::Light),
        HOST_ANIMATION_SPEED,
        start,
    )
}

fn configuration(color_scheme: ColorScheme) -> HostConfiguration {
    HostConfiguration {
        scroll_physics: Some(HOST_SCROLL_PHYSICS),
        scroll_factors: Ok(HOST_SCROLL_FACTORS),
        color_scheme,
        locales: vec![langid!("en")],
        text_scaling: Some(TextScaling::default()),
        layout_direction: Some(LayoutDirection::RightToLeft),
        gestures: Some(GESTURES),
        system_palettes: system_palettes(),
        themed_families: ThemedFamilies::default(),
    }
}

fn configured_locals() -> Vec<Sent> {
    [
        key_of(&COLOR_SCHEME),
        key_of(&LOCALES),
        key_of(&TEXT_SCALING),
        key_of(&LAYOUT_DIRECTION),
        key_of(&SLOP),
        key_of(&LONG_PRESS),
        key_of(&DOUBLE_PRESS),
        key_of(&SCROLL_PHYSICS),
        key_of(&SYSTEM_PALETTES),
        key_of(&FONT_ROLES),
    ]
    .map(Sent::Local)
    .into()
}

fn animation_locals() -> [Sent; 2] {
    [key_of(&MOTION), key_of(&ANIMATION_SPEED)].map(Sent::Local)
}

fn started(configured: impl IntoIterator<Item = Sent>) -> Vec<Sent> {
    let mut reported = added(SIDE);
    reported.extend(configured);
    reported.extend(animation_locals());
    reported
}

fn host_with(configuration: HostConfiguration) -> Result<(AospHost, HostScreen), AospHostError> {
    let (host, screen, _timeline) = AospHost::with_frame_timeline(
        display(Density::ONE),
        configuration,
        HOST_ANIMATION_SPEED,
        REFRESH,
    )?;
    Ok((host, screen))
}

struct Served {
    sent: Vec<Sent>,
    locals: Vec<LocalReport>,
}

fn served(
    host: AospHost,
    requested: impl IntoIterator<Item = PlatformRequest>,
) -> Result<Served, TestError> {
    let (requests, received) = mailbox();
    for request in requested {
        requests.deliver(request)?;
    }
    drop(requests);
    let (reports, sent, kept) = reports();
    host.serve(|link| {
        link.serve(
            PlatformLinks {
                reports,
                requests: received,
            },
            None,
        )
    })??;
    Ok(Served {
        sent: sent.take_arrived()?,
        locals: kept.take(),
    })
}

fn configured(surface: SurfaceId, width: i32, height: i32) -> Sent {
    let display_filling = WindowState {
        activation: WindowActivation::Active,
        maximized: false,
        fullscreen: false,
        tiled: Edges::all(),
        suspended: false,
        capabilities: WindowCapabilities::default(),
    };
    let configured = SurfaceEvent::Configured {
        width: Some(width.dp()),
        height: Some(height.dp()),
        token: None,
        window: Some(display_filling),
    };
    Sent::Surface(surface, configured)
}

fn laid_out(surface: SurfaceId, scale: PixelScale, width: i32, height: i32) -> [Sent; 2] {
    let scaled = Sent::Surface(surface, SurfaceEvent::ScaleChanged(scale));
    [scaled, configured(surface, width, height)]
}

fn showing(
    surface: SurfaceId,
    density: Density,
    layout: impl IntoIterator<Item = Sent>,
) -> Vec<Sent> {
    showing_on(MAIN_SCREEN, surface, density, layout)
}

fn showing_on(
    output: OutputId,
    surface: SurfaceId,
    density: Density,
    layout: impl IntoIterator<Item = Sent>,
) -> Vec<Sent> {
    let attached = [
        Sent::Attach(surface, SwapchainImageAccess::SampledSrgb),
        Sent::Surface(surface, SurfaceEvent::DensityChanged(density)),
    ];
    let entered_and_timed = [
        Sent::Output(OutputEvent::Entered(output, surface)),
        Sent::TimedBy(surface, FrameTimer::Display),
    ];
    (attached.into_iter().chain(layout).chain(entered_and_timed)).collect()
}

fn touched(x: f64, y: f64) -> TouchSample {
    touched_on_seat(0, x, y)
}

fn touched_on_seat(seat: i64, x: f64, y: f64) -> TouchSample {
    TouchSample {
        id: TouchId { seat, point: 0 },
        at: Point::new(x.dp(), y.dp()),
        kind: PointerKind::Finger,
        time: input_time_at_millis(0),
    }
}

fn touch_down(sample: TouchSample) -> Result<Sent, IdsExhausted> {
    Ok(Sent::Device(DeviceEvent::TouchDown {
        surface: first_surface()?,
        sample,
    }))
}

fn shown() -> Result<Host, TestError> {
    let mut host = displayed(display(Density::ONE))?;
    host.created(window(&DisplaySurface::new(SIDE, SIDE)))?;
    host.execute(create(first_surface()?))?;
    let _attached_and_configured = host.sent()?;
    Ok(host)
}

#[test]
fn a_surface_requested_before_the_host_surface_is_shown_with_it() -> Result<(), TestError> {
    let mut host = displayed(display(Density::ONE))?;
    host.execute(create(first_surface()?))?;
    host.frame()?;
    assert_eq!(host.sent()?, []);
    host.created(window(&DisplaySurface::new(SIDE, SIDE / 2)))?;
    host.frame()?;
    let square = laid_out(first_surface()?, PixelScale::SQUARE, SIDE, SIDE / 2);
    let mut shown = showing(first_surface()?, Density::ONE, square);
    shown.push(Sent::DisplayReady(first_surface()?));
    assert_eq!(host.sent()?, shown);
    Ok(())
}

#[test]
fn a_surface_requested_while_the_host_surface_exists_is_shown_at_once() -> Result<(), TestError> {
    let mut host = displayed(display(Density::ONE))?;
    host.created(window(&DisplaySurface::new(SIDE, SIDE)))?;
    assert_eq!(host.sent()?, []);
    host.execute(create(first_surface()?))?;
    let square = laid_out(first_surface()?, PixelScale::SQUARE, SIDE, SIDE);
    assert_eq!(
        host.sent()?,
        showing(first_surface()?, Density::ONE, square)
    );
    Ok(())
}

#[test]
fn a_surface_that_is_not_a_window_is_configured_without_a_window_state() -> Result<(), TestError> {
    let mut host = displayed(display(Density::ONE))?;
    host.created(window(&DisplaySurface::new(SIDE, SIDE)))?;
    let lock = Role::Lock {
        output: OutputId(0),
    };
    host.execute(create_as(first_surface()?, lock))?;
    let configured = SurfaceEvent::Configured {
        width: Some(SIDE.dp()),
        height: Some(SIDE.dp()),
        token: None,
        window: None,
    };
    let square = [
        Sent::Surface(
            first_surface()?,
            SurfaceEvent::ScaleChanged(PixelScale::SQUARE),
        ),
        Sent::Surface(first_surface()?, configured),
    ];
    assert_eq!(
        host.sent()?,
        showing(first_surface()?, Density::ONE, square)
    );
    Ok(())
}

#[test]
fn a_destroy_returns_at_once_while_no_surface_is_shown() -> Result<(), TestError> {
    let mut idle = displayed(display(Density::ONE))?;
    idle.created(window(&DisplaySurface::new(SIDE, SIDE)))?;
    let waiter = idle.destroyed()?;
    assert!(idle.destroy_returned(&waiter));

    let mut requested = displayed(display(Density::ONE))?;
    requested.execute(create(first_surface()?))?;
    let waiter = requested.destroyed()?;
    assert_eq!(requested.sent()?, []);
    assert!(requested.destroy_returned(&waiter));
    Ok(())
}

#[test]
fn destroying_a_shown_surface_reports_the_lost_window_and_returns_after_the_release()
-> Result<(), TestError> {
    let mut unreleased = shown()?;
    let waiter = unreleased.destroyed()?;
    unreleased.execute(SurfaceRequest::DetachWindow(first_surface()?))?;
    assert!(!unreleased.destroy_returned(&waiter));

    let mut host = shown()?;
    let waiter = host.destroyed()?;
    host.frame()?;
    host.execute(SurfaceRequest::DetachWindow(first_surface()?))?;
    host.execute(SurfaceRequest::Release(first_surface()?))?;
    let lost = [
        Sent::Surface(first_surface()?, SurfaceEvent::WindowLost),
        Sent::Detach(first_surface()?),
    ];
    assert_eq!(host.sent()?, lost);
    assert!(host.destroy_returned(&waiter));
    Ok(())
}

#[test]
fn a_window_created_after_destroying_the_surface_shows_the_same_surface_again()
-> Result<(), TestError> {
    let mut host = shown()?;
    let _returned_after_the_release = host.destroyed()?;
    host.execute(SurfaceRequest::DetachWindow(first_surface()?))?;
    host.execute(SurfaceRequest::Release(first_surface()?))?;
    host.created(window(&DisplaySurface::new(SIDE, SIDE)))?;
    let mut sent = vec![
        Sent::Surface(first_surface()?, SurfaceEvent::WindowLost),
        Sent::Detach(first_surface()?),
    ];
    let square = laid_out(first_surface()?, PixelScale::SQUARE, SIDE, SIDE);
    sent.extend(showing(first_surface()?, Density::ONE, square));
    assert_eq!(host.sent()?, sent);
    Ok(())
}

#[test]
fn a_surface_released_while_its_window_is_lost_stays_open_for_the_next_window()
-> Result<(), TestError> {
    let mut host = shown()?;
    let waiter = host.destroyed()?;
    host.execute(SurfaceRequest::DetachWindow(first_surface()?))?;
    host.execute(SurfaceRequest::Release(first_surface()?))?;
    host.created(window(&DisplaySurface::new(SIDE, SIDE)))?;
    let _lost_and_shown_again = host.sent()?;
    host.request(PlatformRequest::FrameDemand(
        first_surface()?,
        FrameDemand::Wanted,
    ))?;
    host.execute(SurfaceRequest::Destroy(first_surface()?))?;
    assert_eq!(host.sent()?, [Sent::Detach(first_surface()?)]);
    host.execute(SurfaceRequest::Release(first_surface()?))?;
    let second = host.execute(SurfaceRequest::Release(first_surface()?));
    assert!(matches!(
        second,
        Err(AospError::UnknownSurface(unknown)) if unknown == first_surface()?
    ));
    assert!(host.destroy_returned(&waiter));
    Ok(())
}

#[test]
fn a_surface_closed_while_its_window_is_lost_ends_with_the_release() -> Result<(), TestError> {
    let mut host = shown()?;
    let waiter = host.destroyed()?;
    host.execute(SurfaceRequest::DetachWindow(first_surface()?))?;
    host.execute(SurfaceRequest::Destroy(first_surface()?))?;
    host.execute(SurfaceRequest::Release(first_surface()?))?;
    let second = host.execute(SurfaceRequest::Release(first_surface()?));
    assert!(matches!(
        second,
        Err(AospError::UnknownSurface(unknown)) if unknown == first_surface()?
    ));
    assert!(host.destroy_returned(&waiter));
    Ok(())
}

#[test]
fn a_destroy_while_the_surface_closes_returns_after_its_release() -> Result<(), TestError> {
    let mut unreleased = shown()?;
    unreleased.execute(SurfaceRequest::Destroy(first_surface()?))?;
    let waiter = unreleased.destroyed()?;
    assert!(!unreleased.destroy_returned(&waiter));

    let mut host = shown()?;
    host.execute(SurfaceRequest::Destroy(first_surface()?))?;
    let waiter = host.destroyed()?;
    host.execute(SurfaceRequest::Release(first_surface()?))?;
    assert_eq!(host.sent()?, [Sent::Detach(first_surface()?)]);
    assert!(host.destroy_returned(&waiter));
    Ok(())
}

#[test]
fn a_surface_created_again_while_the_host_surface_lives_is_shown_again() -> Result<(), TestError> {
    let mut host = shown()?;
    host.execute(SurfaceRequest::Destroy(first_surface()?))?;
    host.execute(SurfaceRequest::Release(first_surface()?))?;
    let again = issued_surface_id(2)?;
    host.execute(create(again))?;
    let mut shown = vec![Sent::Detach(first_surface()?)];
    let square = laid_out(again, PixelScale::SQUARE, SIDE, SIDE);
    shown.extend(showing(again, Density::ONE, square));
    assert_eq!(host.sent()?, shown);
    Ok(())
}

#[test]
fn a_motion_produces_device_events_only_on_a_shown_surface() -> Result<(), TestError> {
    let corner = || MotionEvent::touch(0, down(0, finger(0, 0.0, 0.0)));
    let mut idle = displayed(display(Density::ONE))?;
    idle.created(window(&DisplaySurface::new(SIDE, SIDE)))?;
    idle.motion(corner())?;
    assert_eq!(idle.sent()?, []);

    let mut requested = displayed(display(Density::ONE))?;
    requested.execute(create(first_surface()?))?;
    requested.motion(corner())?;
    assert_eq!(requested.sent()?, []);

    let mut host = shown()?;
    host.motion(corner())?;
    let sent = host.sent()?;
    assert!(matches!(
        sent.as_slice(),
        [Sent::Device(DeviceEvent::TouchDown { surface, .. })] if *surface == first_surface()?
    ));
    Ok(())
}

#[test]
fn a_cursor_request_for_a_mouse_over_the_surface_lets_the_run_go_on() -> Result<(), TestError> {
    let mut host = shown()?;
    host.motion(mouse(MouseAction::Move(hovering(10.0, 10.0))))?;
    let cursor = InputRequest::SetCursor(MOUSE, Cursor::Pointer);
    host.request(PlatformRequest::Input(cursor))?;
    host.frame()?;
    let entered = DeviceEvent::PointerEnter {
        pointer: MOUSE,
        surface: first_surface()?,
        at: Point::new(10.dp(), 10.dp()),
    };
    assert_eq!(
        host.sent()?,
        [Sent::Device(entered), Sent::DisplayReady(first_surface()?)]
    );
    Ok(())
}

#[test]
fn a_second_surface_is_refused_as_the_screen_already_shows_the_first() -> Result<(), TestError> {
    let mut host = shown()?;
    host.execute(create(second_surface()?))?;
    let refusal = CreateRefusal::OutputOccupied {
        output: MAIN_SCREEN,
        shown: first_surface()?,
    };
    assert_eq!(
        host.sent()?,
        [Sent::CreateRefused(second_surface()?, refusal)]
    );
    host.execute(SurfaceRequest::Destroy(first_surface()?))?;
    assert_eq!(host.sent()?, [Sent::Detach(first_surface()?)]);
    Ok(())
}

#[test]
fn requests_for_a_refused_surface_sent_before_its_refusal_arrived_leave_the_first_shown()
-> Result<(), TestError> {
    let mut host = shown()?;
    host.execute(create(second_surface()?))?;
    let _refused = host.sent()?;
    host.request(PlatformRequest::FrameDemand(
        second_surface()?,
        FrameDemand::Wanted,
    ))?;
    host.execute(SurfaceRequest::DetachWindow(second_surface()?))?;
    host.execute(SurfaceRequest::Release(second_surface()?))?;
    host.execute(SurfaceRequest::Destroy(second_surface()?))?;
    host.frame()?;
    assert_eq!(host.sent()?, [Sent::DisplayReady(first_surface()?)]);
    Ok(())
}

#[test]
fn a_refused_surface_is_unknown_once_its_destroy_arrived() -> Result<(), TestError> {
    let mut host = shown()?;
    host.execute(create(second_surface()?))?;
    host.execute(SurfaceRequest::Destroy(second_surface()?))?;
    assert!(matches!(
        host.execute(SurfaceRequest::Release(second_surface()?)),
        Err(AospError::UnknownSurface(unknown)) if unknown == second_surface()?
    ));
    Ok(())
}

#[test]
fn a_second_host_surface_fails() -> Result<(), TestError> {
    let mut host = shown()?;
    assert!(matches!(
        host.created(window(&DisplaySurface::new(SIDE, SIDE))),
        Err(AospError::SecondWindow(MAIN_SCREEN))
    ));
    Ok(())
}

#[test]
fn a_destroy_or_a_release_of_another_surface_fails() -> Result<(), TestError> {
    let mut idle = displayed(display(Density::ONE))?;
    assert!(matches!(
        idle.execute(SurfaceRequest::Destroy(first_surface()?)),
        Err(AospError::UnknownSurface(unknown)) if unknown == first_surface()?
    ));

    let mut host = shown()?;
    assert!(matches!(
        host.execute(SurfaceRequest::Destroy(issued_surface_id(2)?)),
        Err(AospError::UnknownSurface(unknown)) if unknown == second_surface()?
    ));
    assert!(matches!(
        host.execute(SurfaceRequest::Release(issued_surface_id(2)?)),
        Err(AospError::UnknownSurface(unknown)) if unknown == second_surface()?
    ));
    assert_eq!(host.sent()?, []);
    Ok(())
}

#[test]
fn a_run_inside_serve_reports_the_host_and_ends_with_its_requests() -> Result<(), TestError> {
    let (host, screen, timeline) = timeline_host(REFRESH)?;
    screen.surface_created(window(&DisplaySurface::new(SIDE, SIDE)));
    timeline.frame(2 * REFRESH);
    let (requests, received) = mailbox();
    requests.deliver(PlatformRequest::Surface(create(first_surface()?)))?;
    drop(requests);
    let (reports, sent, _kept) = reports();
    host.clone().serve(|link| {
        link.serve(
            PlatformLinks {
                reports,
                requests: received,
            },
            None,
        )
    })??;
    let mut reported = started(configured_locals());
    let square = laid_out(first_surface()?, PixelScale::SQUARE, SIDE, SIDE);
    reported.extend(showing(first_surface()?, Density::ONE, square));
    assert_eq!(sent.take_arrived()?, reported);
    assert!(matches!(
        host.serve(|_link| ()),
        Err(AospHostError::HostAlreadyServed)
    ));
    Ok(())
}

#[test]
fn the_run_reads_a_frame_time_once_it_handles_that_frame() -> Result<(), TestError> {
    let start = Duration::from_millis(2000);
    let at = Duration::from_millis(2033);
    let (host, _main, timeline) = timeline_host(start)?;
    timeline.frame(at);
    let (requests, received) = mailbox();
    drop(requests);
    let (reports, _sent, _kept) = reports();
    let times = host.serve(|link| {
        let clock = link.start_clock()?;
        let before = clock.now();
        let served = link.serve(
            PlatformLinks {
                reports,
                requests: received,
            },
            None,
        );
        served.map(|()| (before, clock.now()))
    })??;
    assert_eq!(times, (start, at));
    Ok(())
}

#[test]
fn a_frame_timeline_cannot_start_at_zero() {
    assert!(matches!(
        timeline_host(Duration::ZERO),
        Err(AospHostError::TimelineStartsAtZero)
    ));
}

#[test]
fn the_start_reports_each_value_of_the_configuration_and_the_animation_speed()
-> Result<(), TestError> {
    let (host, _main) = host_with(configuration(ColorScheme::Light))?;
    let Served { sent, locals } = served(host, [])?;
    assert_eq!(sent, started(configured_locals()));
    assert_eq!(
        values_of(&locals, &COLOR_SCHEME)?,
        reported_once(ColorScheme::Light)
    );
    assert_eq!(
        values_of(&locals, &LOCALES)?,
        reported_once(vec![langid!("en")])
    );
    assert_eq!(
        values_of(&locals, &TEXT_SCALING)?,
        reported_once(TextScaling::default())
    );
    let direction = values_of(&locals, &LAYOUT_DIRECTION)?;
    assert_eq!(direction, reported_once(LayoutDirection::RightToLeft));
    assert_eq!(
        values_of(&locals, &SLOP)?,
        reported_once(Some(GESTURES.slop))
    );
    assert_eq!(
        values_of(&locals, &LONG_PRESS)?,
        reported_once(GESTURES.long_press)
    );
    assert_eq!(
        values_of(&locals, &DOUBLE_PRESS)?,
        reported_once(GESTURES.double_press)
    );
    let physics = values_of(&locals, &SCROLL_PHYSICS)?;
    assert_eq!(physics, reported_once(HOST_SCROLL_PHYSICS));
    let palettes = values_of(&locals, &SYSTEM_PALETTES)?;
    assert_eq!(palettes, reported_once(Some(system_palettes())));
    let font_roles = values_of(&locals, &FONT_ROLES)?;
    assert_eq!(font_roles, reported_once(FontRoles::default()));
    assert_eq!(
        values_of(&locals, &MOTION)?,
        reported_once(MotionPreference::Reduced)
    );
    let speed = values_of(&locals, &ANIMATION_SPEED)?;
    assert_eq!(speed, reported_once(HOST_ANIMATION_SPEED));
    Ok(())
}

#[test]
fn a_configuration_change_reaches_the_runtime_as_reports() -> Result<(), TestError> {
    let (started_with, changed_to) = (ColorScheme::Light, ColorScheme::Dark);
    let (host, _main) = host_with(configuration(started_with))?;
    host.configuration_changed(configuration(changed_to));
    let mut reported = started(configured_locals());
    reported.extend(configured_locals());
    let Served { sent, locals } = served(host, [])?;
    assert_eq!(sent, reported);
    let schemes = [started_with, changed_to].map(Reported::Value);
    assert_eq!(values_of(&locals, &COLOR_SCHEME)?, schemes);
    Ok(())
}

#[test]
fn a_configuration_without_a_text_scaling_reports_every_other_local() -> Result<(), TestError> {
    let (host, _main) = host_with(HostConfiguration {
        text_scaling: None,
        ..configuration(ColorScheme::Light)
    })?;
    let reported = started(
        (configured_locals().into_iter())
            .filter(|sent| *sent != Sent::Local(key_of(&TEXT_SCALING))),
    );
    assert_eq!(served(host, [])?.sent, reported);
    Ok(())
}

#[test]
fn a_configuration_without_gestures_reports_every_other_local() -> Result<(), TestError> {
    let (host, _main) = host_with(HostConfiguration {
        gestures: None,
        ..configuration(ColorScheme::Light)
    })?;
    let gestures = [key_of(&SLOP), key_of(&LONG_PRESS), key_of(&DOUBLE_PRESS)].map(Sent::Local);
    let reported =
        started((configured_locals().into_iter()).filter(|sent| !gestures.contains(sent)));
    assert_eq!(served(host, [])?.sent, reported);
    Ok(())
}

#[test]
fn a_configuration_without_scroll_physics_reports_every_other_local() -> Result<(), TestError> {
    let (host, _main) = host_with(HostConfiguration {
        scroll_physics: None,
        ..configuration(ColorScheme::Light)
    })?;
    let physics = Sent::Local(key_of(&SCROLL_PHYSICS));
    let reported = started((configured_locals().into_iter()).filter(|sent| *sent != physics));
    assert_eq!(served(host, [])?.sent, reported);
    Ok(())
}

#[test]
fn an_animation_speed_change_during_a_run_reports_the_speed_and_the_motion() -> Result<(), TestError>
{
    let (host, _main) = host_with(configuration(ColorScheme::Dark))?;
    let speed = AnimationSpeed::Rate(PlaybackRate::ONE);
    host.animation_speed_changed(speed);
    let mut reported = started(configured_locals());
    reported.extend(animation_locals());
    let Served { sent, locals } = served(host, [])?;
    assert_eq!(sent, reported);
    let reduced_while_off = Reported::Value(MotionPreference::Reduced);
    let full_at_a_rate = Reported::Value(MotionPreference::Full);
    let motions = [reduced_while_off, full_at_a_rate];
    assert_eq!(values_of(&locals, &MOTION)?, motions);
    let speeds = [HOST_ANIMATION_SPEED, speed].map(Reported::Value);
    assert_eq!(values_of(&locals, &ANIMATION_SPEED)?, speeds);
    let schemes = [Reported::Value(ColorScheme::Dark)];
    assert_eq!(values_of(&locals, &COLOR_SCHEME)?, schemes);
    Ok(())
}

#[test]
fn a_display_frame_requested_by_the_shown_surface_makes_it_ready() -> Result<(), TestError> {
    let mut host = shown()?;
    host.handle(HostMessage::DisplayFrame {
        requested: BTreeSet::from([first_surface()?]),
        timing: None,
    })?;
    assert_eq!(host.sent()?, [Sent::DisplayReady(first_surface()?)]);
    Ok(())
}

#[test]
fn a_failure_sent_to_the_host_ends_its_messages() -> Result<(), TestError> {
    let mut host = shown()?;
    assert!(matches!(
        host.handle(HostMessage::Failed(AospError::SecondWindow(MAIN_SCREEN))),
        Err(AospError::SecondWindow(MAIN_SCREEN))
    ));
    Ok(())
}

fn presentation_of_the_attached_window(presentation: Presentation) -> Result<Vec<Sent>, TestError> {
    let (mut reports, _sent, _kept) = reports();
    let (attached, presentations) = mailbox();
    let frame = FrameTime {
        presentation: REFRESH,
        ..FrameTime::default()
    };
    reports.renderer =
        attached.outlet(
            move |attachment: SurfaceAttachment<NativeWindow, _>| match attachment {
                SurfaceAttachment::Attach(attach) => {
                    Sent::Presenting(attach.control.presentation_time(&frame))
                }
                SurfaceAttachment::Control { message, .. } => match message {},
                SurfaceAttachment::Detach(surface) => Sent::Detach(surface),
            },
        );
    let (requests, received) = mailbox();
    let added = AddedScreens::new(display(Density::ONE));
    let timing = WindowTiming {
        presentation,
        reports_presentation: presentation == Presentation::AtOnce,
        display_frames: None,
    };
    let mut state = HostState::new(timing, added, Arc::default(), drop);
    state.screens.admit_added(&reports);
    let window = HostWindow::display_timed(window(&DisplaySurface::new(SIDE, SIDE)));
    let created = HostMessage::Screen(MAIN_SCREEN, ScreenMessage::SurfaceCreated(window));
    let _requests_open = state.handle(created, &received, &reports)?;
    requests.deliver(PlatformRequest::Surface(create(first_surface()?)))?;
    let _requests_open = state.handle(HostMessage::Requests, &received, &reports)?;
    Ok(presentations.take_arrived()?)
}

#[test]
fn the_attached_window_presents_at_frame_times_only_on_a_frame_timeline() -> Result<(), TestError> {
    assert_eq!(
        presentation_of_the_attached_window(Presentation::AtFrameTime)?,
        [Sent::Presenting(Some(REFRESH))]
    );
    assert_eq!(
        presentation_of_the_attached_window(Presentation::AtOnce)?,
        [Sent::Presenting(None)]
    );
    Ok(())
}
