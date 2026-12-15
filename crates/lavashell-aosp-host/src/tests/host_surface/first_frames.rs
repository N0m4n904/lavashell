// SPDX-License-Identifier: GPL-3.0-only
use super::{HOST_ANIMATION_SPEED, configuration, display, window};
use crate::display_frame_requests::{
    DisplayFrameRequests, NextFrameCallback, RequestedDisplayFrames, display_frame_requests,
};
use crate::host::{AospError, AospHostError};
use crate::settings::HostConfiguration;
use crate::tests::simulated::{
    AospBackend, AospHost, AospStreams, DisplayFrameDelivery, DisplaySurface, HostLink, HostScreen,
    NativeWindow, SIDE,
};
use crate::tests::{TestError, warnings};
use lavashell_core::geometry::ScaledViewport;
use lavashell_core::platform::ColorScheme;
use lavashell_core::prelude::{Color, Density, DpExt, Modifier};
use lavashell_core::reactive::State;
use lavashell_core::scene::tree::SceneSnapshot;
use lavashell_core::surface::{SurfaceId, SurfaceState};
use lavashell_draw::PathData;
use lavashell_error_chain::next_step::{NamesNextStep, NextStep};
use lavashell_platform::{
    Attach, AttachError, Backend, Capability, CommitOutcome, Connection, Drawn, FrameOutcome,
    HostFacts, Platform, PlatformLinks, PresentFrame, Reattach, RendererBackend, RendererSetup,
    RendererStart, Reports, StreamTask, SurfaceContents, SurfaceControl, SurfaceRenderer,
};
use lavashell_renderer_vulkan::VulkanWindow;
use lavashell_runtime::view_messages::{self, MessageSender};
use lavashell_runtime::window::Window;
use lavashell_runtime::{App, RunError, SetupError};
use lavashell_store::Store;
use rustix::io::Errno;
use std::collections::{BTreeMap, BTreeSet};
use std::convert::Infallible;
use std::panic;
use std::sync::mpsc;
use std::thread;
use std::time::Duration;

const BACKGROUND: Color = Color::WHITE;

struct DrawnInto {
    control: NativeWindow,
    viewport: ScaledViewport,
}

struct DrawingBackend(mpsc::Sender<DrawnInto>);

impl Backend for DrawingBackend {
    type Surface = VulkanWindow;
    type Streams = AospStreams;

    fn shows_scene(&self) -> bool {
        false
    }
}

impl RendererBackend<NativeWindow> for DrawingBackend {
    type Renderer = DrawingRenderer;
    type StartError = Infallible;

    fn start(&self, _: &RendererSetup, _: RendererStart) -> Result<DrawingRenderer, Infallible> {
        Ok(DrawingRenderer {
            drawn_into: self.0.clone(),
            attached: BTreeMap::new(),
        })
    }

    fn start_error_is_device_lost(&self, error: &Infallible) -> bool {
        match *error {}
    }
}

struct AttachedWindow {
    window: NativeWindow,
    drawn_at: Option<ScaledViewport>,
}

struct DrawingRenderer {
    drawn_into: mpsc::Sender<DrawnInto>,
    attached: BTreeMap<SurfaceId, AttachedWindow>,
}

#[derive(Debug, thiserror::Error)]
enum DrawingError {
    #[error("the surface {0:?} has no window attached")]
    NoWindow(SurfaceId),
    #[error("the surface {0:?} was attached while it had a window")]
    AttachedTwice(SurfaceId),
}

impl NamesNextStep for DrawingError {
    fn next_step(&self) -> NextStep {
        NextStep::ReportTheFailure
    }
}

impl DrawingRenderer {
    fn attached(&self, surface: SurfaceId) -> Result<&AttachedWindow, DrawingError> {
        (self.attached.get(&surface)).ok_or(DrawingError::NoWindow(surface))
    }
}

impl SurfaceRenderer<NativeWindow, VulkanWindow, AospStreams> for DrawingRenderer {
    type Error = DrawingError;
    type DrawError = DrawingError;
    type CommitError = DrawingError;
    type CarriedStreams = ();

    fn attach(
        &mut self,
        attach: Attach<NativeWindow, VulkanWindow>,
    ) -> Result<(), Box<AttachError<DrawingError, NativeWindow, VulkanWindow>>> {
        if self.attached.contains_key(&attach.surface) {
            let error = DrawingError::AttachedTwice(attach.surface);
            return Err(AttachError::boxed(error, attach));
        }
        let attached = AttachedWindow {
            window: attach.control,
            drawn_at: None,
        };
        drop(self.attached.insert(attach.surface, attached));
        Ok(())
    }

    fn into_reattachments(self) -> Vec<Reattach<NativeWindow, VulkanWindow>> {
        Vec::new()
    }

    fn take_streams(&mut self) {}

    fn adopt_streams(&mut self, (): ()) {}

    fn retire(&mut self, surface: SurfaceId) -> Option<NativeWindow> {
        (self.attached.remove(&surface)).map(|attached| attached.window)
    }

    fn control_mut(&mut self, surface: SurfaceId) -> Option<&mut NativeWindow> {
        (self.attached.get_mut(&surface)).map(|attached| &mut attached.window)
    }

    fn set_outline(&mut self, surface: SurfaceId, _: Option<PathData>) -> Result<(), DrawingError> {
        self.attached(surface).map(|_drawn_without_an_outline| ())
    }

    fn run_on_streams(&mut self, _: StreamTask<AospStreams>) {}

    fn scene_deadline(&self) -> Option<Duration> {
        None
    }

    fn advance_scene(&mut self, _: ScaledViewport, _: Duration) -> Result<(), DrawingError> {
        Ok(())
    }

    fn draw(
        &mut self,
        surface: SurfaceId,
        frame: PresentFrame<'_>,
        _: &SceneSnapshot,
    ) -> Result<Drawn, DrawingError> {
        let attached = (self.attached.get_mut(&surface)).ok_or(DrawingError::NoWindow(surface))?;
        attached.drawn_at = Some(frame.scaled_viewport);
        let Ok(()) = attached.window.prepare(&frame);
        attached.window.before_present(&frame);
        let drawn = DrawnInto {
            control: attached.window.clone(),
            viewport: frame.scaled_viewport,
        };
        let _test_reads_no_more_frames = self.drawn_into.send(drawn);
        Ok(Drawn::unmeasured(FrameOutcome::Shown))
    }

    fn contents(
        &self,
        surface: SurfaceId,
        scaled_viewport: ScaledViewport,
    ) -> Result<SurfaceContents, DrawingError> {
        Ok(
            if self.attached(surface)?.drawn_at == Some(scaled_viewport) {
                SurfaceContents::Current
            } else {
                SurfaceContents::Outdated
            },
        )
    }

    fn commit_state(
        &mut self,
        surface: SurfaceId,
        _: &SurfaceState,
    ) -> Result<CommitOutcome, DrawingError> {
        self.attached(surface)
            .map(|_committed_without_a_control| CommitOutcome::Committed)
    }

    fn device_lost(&self) -> bool {
        false
    }

    fn has_finished_a_frame(&self) -> bool {
        false
    }
}

struct DrawnAosp {
    link: HostLink,
    display_frames: DisplayFrameRequests,
}

struct DrawnSetup {
    link: HostLink,
    drawn_into: mpsc::Sender<DrawnInto>,
    display_frames: DisplayFrameRequests,
}

impl Platform for DrawnAosp {
    type Setup = DrawnSetup;
    type Error = AospError;
    type Backend = DrawingBackend;
    type Control = NativeWindow;

    fn connect(
        DrawnSetup {
            link,
            drawn_into,
            display_frames,
        }: DrawnSetup,
    ) -> Result<Connection<Self>, AospError> {
        Ok(Connection {
            host: HostFacts {
                outputs: vec![link.main_screen()],
                reports_presentation: false,
            },
            clock: link.start_clock()?,
            backend: Some(DrawingBackend(drawn_into)),
            platform: Self {
                link,
                display_frames,
            },
        })
    }

    fn capabilities(&self) -> BTreeSet<Capability> {
        BTreeSet::new()
    }

    fn frame_work_hints(&self) -> Option<std::sync::Arc<dyn lavashell_platform::FrameWorkHints>> {
        None
    }

    fn serve(self, links: PlatformLinks<NativeWindow, DrawingBackend>) -> Result<(), AospError> {
        let PlatformLinks { reports, requests } = links;
        let Reports {
            view,
            scheduler,
            renderer,
            streams,
            clock,
        } = reports;
        let reports: Reports<NativeWindow, AospBackend> = Reports {
            view,
            scheduler,
            renderer,
            streams,
            clock,
        };
        (self.link).serve(
            PlatformLinks { reports, requests },
            Some(self.display_frames),
        )
    }
}

#[derive(Debug, thiserror::Error)]
enum FirstFrameError {
    #[error("the app of the test could not add a window")]
    Setup(#[from] SetupError),
    #[error("the host of the test failed")]
    Host(#[from] AospHostError),
    #[error("the run of the test failed")]
    Run(#[from] RunError<DrawnAosp>),
    #[error("the app did not receive the background sent to it")]
    Message(#[from] view_messages::Error),
    #[error("the run ended before it drew into the awaited window")]
    NotDrawn,
    #[error("the warnings of the run could not be recorded")]
    Warnings(#[from] TestError),
    #[error("the run of the test never started")]
    NotRun,
    #[error("the host of the test does not draw at the frames of a display")]
    NoDisplayFrames,
    #[error("the stand-in display of the test cannot create the requests for its frames")]
    CreateRequestEvent(#[source] Errno),
    #[error("the stand-in display of the test cannot read the event that wakes it")]
    ReadRequestEvent(#[source] Errno),
    #[error("a frame was drawn without requesting the display frame after it, which {0:?}")]
    NoDisplayFrameRequested(NextFrameCallback),
}

struct StandInDisplay {
    requested: RequestedDisplayFrames,
    delivery: DisplayFrameDelivery,
}

impl StandInDisplay {
    fn deliver_requested_frame(&mut self) -> Result<(), FirstFrameError> {
        match (self.requested.take_woken()).map_err(FirstFrameError::ReadRequestEvent)? {
            NextFrameCallback::Post => {
                self.delivery.deliver(self.requested.take_due(), None);
                Ok(())
            }
            unrequested @ (NextFrameCallback::AlreadyPosted | NextFrameCallback::Unneeded) => {
                Err(FirstFrameError::NoDisplayFrameRequested(unrequested))
            }
        }
    }
}

struct PhoneActivity {
    host: AospHost,
    screen: HostScreen,
    background: MessageSender<Color>,
    drawn_into: mpsc::Receiver<DrawnInto>,
    display: StandInDisplay,
}

impl PhoneActivity {
    fn configuration() -> HostConfiguration {
        configuration(ColorScheme::Light)
    }

    fn report_unchanged_settings(&self) -> Result<(), FirstFrameError> {
        self.screen.display_changed(display(Density::ONE));
        self.host.configuration_changed(Self::configuration());
        self.host.animation_speed_changed(HOST_ANIMATION_SPEED);
        Ok(self.background.send(BACKGROUND)?)
    }

    fn launch_cold(&mut self, surface: &DisplaySurface) -> Result<(), FirstFrameError> {
        self.screen.surface_created(window(surface));
        self.report_unchanged_settings()?;
        self.screen.surface_changed();
        self.await_frame_drawn_into(surface)
    }

    fn launch_hot(&mut self, surface: &DisplaySurface) -> Result<(), FirstFrameError> {
        self.report_unchanged_settings()?;
        self.screen.surface_created(window(surface));
        self.report_unchanged_settings()?;
        self.screen.surface_changed();
        self.await_frame_drawn_into(surface)
    }

    fn resize(&self, surface: &DisplaySurface, width: i32, height: i32) {
        surface.resize(width, height);
        self.screen.surface_changed();
    }

    fn await_frame_drawn_into(&mut self, surface: &DisplaySurface) -> Result<(), FirstFrameError> {
        let awaited = surface.window();
        self.await_drawn(|drawn| drawn.control.window == awaited)
    }

    fn await_frame_drawn_at_its_size(
        &mut self,
        surface: &DisplaySurface,
    ) -> Result<(), FirstFrameError> {
        let awaited = surface.window();
        let size = window(surface).size().map_err(TestError::from)?;
        self.await_drawn(|drawn| {
            drawn.control.window == awaited
                && drawn.viewport.buffer_size().is_ok_and(|at| at == size)
        })
    }

    fn await_drawn(&mut self, awaited: impl Fn(&DrawnInto) -> bool) -> Result<(), FirstFrameError> {
        for drawn in &self.drawn_into {
            self.display.deliver_requested_frame()?;
            if awaited(&drawn) {
                return Ok(());
            }
        }
        Err(FirstFrameError::NotDrawn)
    }
}

fn run_phone(
    before_run: impl FnOnce(&PhoneActivity),
    activity: impl FnOnce(&mut PhoneActivity) -> Result<(), FirstFrameError> + Send + 'static,
) -> Result<(), FirstFrameError> {
    let (host, screen) = AospHost::new(
        display(Density::ONE),
        PhoneActivity::configuration(),
        HOST_ANIMATION_SPEED,
    );
    let mut app = App::new();
    let shown = State::new(BACKGROUND);
    let changed = shown.clone();
    let background = app.on_message(move |color: Color| changed.set(color));
    let phone = Window::new("phone", "test.phone").size(SIDE.dp(), SIDE.dp());
    app.window(phone, move |ui| {
        ui.spacer(
            SIDE.dp(),
            SIDE.dp(),
            Modifier::new().background(shown.get()),
        );
    })?;
    let (drawn_into, drawn) = mpsc::channel();
    let (display_frames, requested) =
        display_frame_requests().map_err(FirstFrameError::CreateRequestEvent)?;
    let activity_host = host.clone();
    let (ran, activity_thread) = host.serve(|link| {
        let delivery = (link.display_frame_delivery()).ok_or(FirstFrameError::NoDisplayFrames)?;
        let mut phone_activity = PhoneActivity {
            host: activity_host,
            screen,
            background,
            drawn_into: drawn,
            display: StandInDisplay {
                requested,
                delivery,
            },
        };
        before_run(&phone_activity);
        let activity_thread = thread::spawn(move || activity(&mut phone_activity));
        let setup = DrawnSetup {
            link,
            drawn_into,
            display_frames,
        };
        let ran =
            lavashell_runtime::run::<DrawnAosp>(app, Store::default(), |_no_painter_reads_it| {
                setup
            });
        Ok::<_, FirstFrameError>((ran, activity_thread))
    })??;
    let launched = activity_thread
        .join()
        .unwrap_or_else(|panicked| panic::resume_unwind(panicked));
    ran?;
    launched
}

fn warnings_of_phone_run(
    before_run: impl FnOnce(&PhoneActivity),
    activity: impl FnOnce(&mut PhoneActivity) -> Result<(), FirstFrameError> + Send + 'static,
) -> Result<Vec<String>, FirstFrameError> {
    let mut ran = None;
    let warned = warnings(|| {
        ran = Some(run_phone(before_run, activity));
        Ok(())
    })?;
    ran.ok_or(FirstFrameError::NotRun)??;
    Ok(warned)
}

fn nothing_before_the_run(_activity: &PhoneActivity) {}

#[test]
fn a_static_view_is_drawn_into_the_window_of_a_cold_launch_without_a_display_frame()
-> Result<(), FirstFrameError> {
    let warned = warnings_of_phone_run(nothing_before_the_run, |activity| {
        activity.launch_cold(&DisplaySurface::new(SIDE, SIDE))
    })?;
    assert_eq!(warned, Vec::<String>::new());
    Ok(())
}

#[test]
fn a_static_view_is_drawn_into_the_new_window_of_a_hot_launch_after_the_last_one_was_destroyed()
-> Result<(), FirstFrameError> {
    let warned = warnings_of_phone_run(nothing_before_the_run, |activity| {
        activity.launch_cold(&DisplaySurface::new(SIDE, SIDE))?;
        activity.screen.surface_destroyed();
        activity.launch_hot(&DisplaySurface::new(SIDE, SIDE))
    })?;
    assert_eq!(warned, Vec::<String>::new());
    Ok(())
}

#[test]
fn a_window_shown_before_it_changes_is_drawn_at_its_changed_size_after_the_display_frame_its_first_frame_requested()
-> Result<(), FirstFrameError> {
    let surface = DisplaySurface::new(SIDE, SIDE);
    let created = window(&surface);
    let warned = warnings_of_phone_run(
        move |activity| activity.screen.surface_created(created),
        move |activity| {
            activity.await_frame_drawn_into(&surface)?;
            activity.resize(&surface, SIDE, SIDE / 2);
            activity.await_frame_drawn_at_its_size(&surface)
        },
    )?;
    assert_eq!(warned, Vec::<String>::new());
    Ok(())
}

#[test]
fn a_resumed_window_is_drawn_at_its_changed_size_after_the_display_frame_its_first_frame_requested()
-> Result<(), FirstFrameError> {
    let warned = warnings_of_phone_run(nothing_before_the_run, |activity| {
        activity.launch_cold(&DisplaySurface::new(SIDE, SIDE))?;
        activity.screen.surface_destroyed();
        let resumed = DisplaySurface::new(SIDE, SIDE);
        activity.screen.surface_created(window(&resumed));
        activity.await_frame_drawn_into(&resumed)?;
        activity.resize(&resumed, SIDE, SIDE / 2);
        activity.await_frame_drawn_at_its_size(&resumed)
    })?;
    assert_eq!(warned, Vec::<String>::new());
    Ok(())
}
