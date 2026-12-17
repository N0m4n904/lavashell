// SPDX-License-Identifier: GPL-3.0-only

use crate::clipboard::ClipboardTransfers;
use crate::drag::Drags;
use crate::drive::threads::drive;
use crate::frame_report::FrameReport;
use crate::hosted_views::HostedViews;
use crate::keyed_windows::KeyedWindows;
use crate::layer_surface::LayerSurface;
use crate::layers::Layer;
use crate::observers::Observers;
use crate::platform_facts::{self, FactsInbox};
use crate::renderer_choices::RendererChoices;
use crate::run::{RunError, RuntimeSetup, SurfaceSetup};
use crate::run_end::RunEnd;
use crate::surface_records::SurfaceRecords;
use crate::test_error::TestError;
use crate::test_renderer::TestBackend;
use crate::view_actions::ActionQueue;
use crate::view_messages::{self, ViewMessages};
use crate::watches::Watches;
use crate::window::Window;
use lavashell_actor::{Closed, SystemClock};
use lavashell_core::frame::{FrameTime, ThreadCpuClockError};
use lavashell_core::geometry::{Point, Size, Viewport};
use lavashell_core::output::OutputRequest;
use lavashell_core::preferences::PreferenceOverrides;
use lavashell_core::prelude::{Modifier, NodeId, TextFieldOptions};
use lavashell_core::reactive::State;
use lavashell_core::scene::TextStyle;
use lavashell_core::surface::{SurfaceId, SurfaceState};
use lavashell_core::ui::Ui;
use lavashell_core::units::{Density, Dp, DpExt};
use lavashell_core::view::frame_into;
use lavashell_core::view::{InputEvent, TextMeasurer, View};
use lavashell_ids::IdsExhausted;
use lavashell_platform::{
    Attach, Capability, CommitOutcome, Connection, CreateRefusal, HostFacts, OutputId, Platform,
    PlatformEvent, PlatformLinks, PlatformRequest, PresentFrame, RendererSetup, SurfaceAlpha,
    SurfaceAttachment, SurfaceControl, SurfaceEvent, SurfaceRequest, SurfaceSpec, TimingEvent,
};
use lavashell_renderer::{
    DamageMode, FrameTiming, PacketCaching, SystemFonts, create_unregistered_fonts,
};
use lavashell_test_fixtures::{FrameFailure, RecordedScene, WithoutFailures, issued_surface_id};
use lavashell_test_platform_stand_ins::NoControl;
use std::cell::Cell;
use std::collections::{BTreeSet, VecDeque};
use std::convert::{self, Infallible};
use std::rc::Rc;
use std::sync::{Arc, mpsc};
use std::time::Duration;

pub(crate) struct PresentingAtFrameTime(mpsc::Sender<Option<Duration>>);

impl PresentingAtFrameTime {
    pub(crate) fn new(presentations: mpsc::Sender<Option<Duration>>) -> Self {
        Self(presentations)
    }
}

impl SurfaceControl for PresentingAtFrameTime {
    type Error = Infallible;
    type Message = ();

    fn receive(&mut self, (): ()) {}

    fn presentation_time(&self, frame: &FrameTime) -> Option<Duration> {
        Some(frame.presentation)
    }

    fn prepare(&mut self, frame: &PresentFrame) -> Result<(), Infallible> {
        let _test_reads_the_presentation_time = self.0.send(frame.present_at);
        Ok(())
    }
}

#[derive(Debug, PartialEq)]
pub(crate) enum ReceivedState {
    Presented(SurfaceState),
    Committed(SurfaceState),
}

pub(crate) struct ReceivingState(mpsc::Sender<ReceivedState>);

impl ReceivingState {
    pub(crate) fn new(states: mpsc::Sender<ReceivedState>) -> Self {
        Self(states)
    }
}

impl SurfaceControl for ReceivingState {
    type Error = Infallible;
    type Message = ();

    fn receive(&mut self, (): ()) {}

    fn prepare(&mut self, frame: &PresentFrame) -> Result<(), Infallible> {
        let _test_reads_the_state = self.0.send(ReceivedState::Presented(frame.state.clone()));
        Ok(())
    }

    fn commit_state(&mut self, state: &SurfaceState) -> Result<CommitOutcome, Infallible> {
        let _test_reads_the_state = self.0.send(ReceivedState::Committed(state.clone()));
        Ok(CommitOutcome::Committed)
    }
}

pub(crate) struct MeasuringRenderCpu(mpsc::Sender<Result<Duration, ThreadCpuClockError>>);

impl MeasuringRenderCpu {
    pub(crate) fn new(measurements: mpsc::Sender<Result<Duration, ThreadCpuClockError>>) -> Self {
        Self(measurements)
    }
}

impl SurfaceControl for MeasuringRenderCpu {
    type Error = Infallible;
    type Message = ();

    fn receive(&mut self, (): ()) {}

    fn measured(&mut self, render_cpu: Result<Duration, ThreadCpuClockError>) {
        let _test_reads_the_measurement = self.0.send(render_cpu);
    }
}

pub(crate) fn attachment<C: SurfaceControl>(
    surface: SurfaceId,
    control: C,
) -> SurfaceAttachment<C, ()> {
    SurfaceAttachment::Attach(Box::new(Attach {
        surface,
        window: (),
        alpha: SurfaceAlpha::Opaque,
        output: OutputRequest::default(),
        hdr_metadata: None,
        control,
    }))
}

pub(crate) fn renderer_setup() -> RendererSetup {
    RendererSetup {
        fonts: create_unregistered_fonts(lavashell_renderer::SystemFonts::default()),
        text: RendererChoices::new().text,
        frame_timing: FrameTiming::Off,
        damage: DamageMode::Tracked,
        packet_caching: PacketCaching::Enabled,
        cache_store: None,
        cache_writers: lavashell_platform::CacheOutlets::default(),
        exported_surfaces: None,
        gpu_progress: None,
    }
}

pub(crate) fn closed_hosted_views() -> HostedViews {
    let (hosted, queue) = HostedViews::new();
    queue.close();
    hosted
}

pub(crate) fn runtime_setup(surfaces: Vec<SurfaceSetup>) -> RuntimeSetup {
    let watches = Watches::default();
    let (hosted, exported_surfaces) = HostedViews::new();
    RuntimeSetup {
        platform: lavashell_test_fixtures::facts(),
        surfaces,
        keyed_windows: KeyedWindows::default(),
        layers_per_output: None,
        session_lock: None,
        renderer: RendererChoices::new(),
        run_end: RunEnd::default(),
        preference_overrides: PreferenceOverrides::default(),
        input_filter: None,
        observers: Observers::default(),
        clipboard: ClipboardTransfers::new(&watches),
        action_queue: ActionQueue::new(&watches),
        messages: ViewMessages::default(),
        facts: FactsInbox::default(),
        drags: Drags::new(&watches),
        hosted,
        exported_surfaces: Some(exported_surfaces),
        watches,
    }
}

pub(crate) fn end_on_marker(setup: &mut RuntimeSetup) {
    let marked = Rc::new(Cell::new(false));
    let observed = Rc::clone(&marked);
    setup.observers.frame_report = Some(Box::new(move |_: FrameReport| observed.set(true)));
    setup.run_end.exit_when(move || marked.get());
}

pub(crate) fn host(outputs: impl IntoIterator<Item = OutputId>) -> HostFacts {
    HostFacts {
        outputs: outputs.into_iter().collect(),
        reports_presentation: true,
    }
}

pub(crate) fn surface_requests(requests: &[PlatformRequest]) -> Vec<SurfaceRequest> {
    (requests.iter())
        .filter_map(|request| match request {
            PlatformRequest::Surface(request) => Some(request.clone()),
            _ => None,
        })
        .collect()
}

pub(crate) fn created(requests: &[PlatformRequest]) -> Vec<(SurfaceId, SurfaceSpec)> {
    (surface_requests(requests).into_iter())
        .filter_map(|request| match request {
            SurfaceRequest::Create { surface, spec, .. } => Some((surface, *spec)),
            SurfaceRequest::Destroy(_)
            | SurfaceRequest::DetachWindow(_)
            | SurfaceRequest::Release(_) => None,
        })
        .collect()
}

pub(crate) fn empty_view() -> View {
    View::new(lavashell_test_fixtures::facts(), |_| {})
}

pub(crate) fn popover(shown: &State<bool>, compose: impl FnMut(&mut Ui) + 'static) -> SurfaceSetup {
    let shown = shown.clone();
    let surface = LayerSurface::new("popover").shown_when(move || shown.get());
    SurfaceSetup::Panel(Layer::new(surface, compose))
}

pub(crate) fn window(title: &str) -> SurfaceSetup {
    let window = Window::new(title, "test.app").size(100.dp(), 100.dp());
    SurfaceSetup::Window(window, Box::new(empty_view()))
}

pub(crate) struct Metrics;

impl TextMeasurer for Metrics {
    fn measure(&mut self, value: &str, _: &TextStyle<Dp>, width: Dp) -> Size {
        let natural: Dp = value.chars().map(|_| 10.dp()).sum();
        Size::new(natural.min(width), 20.dp())
    }
}

pub(crate) const FIELD_VIEWPORT: Viewport =
    Viewport::new(Size::new(Dp::new(220.0), Dp::new(100.0)), Density::ONE);

pub(crate) struct FieldView {
    pub(crate) view: View,
    pub(crate) scene: RecordedScene,
    pub(crate) value: State<String>,
}

pub(crate) fn field_view(modifier: Modifier) -> Result<FieldView, FrameFailure> {
    let value = State::new("abc def".to_string());
    let shown = value.clone();
    let mut view = View::new(lavashell_test_fixtures::facts(), move |ui| {
        let shown = shown.clone();
        ui.text_area(
            shown.get(),
            TextFieldOptions::default(),
            modifier
                .clone()
                .accessible_name("field")
                .size(140.dp(), 60.dp()),
            move |text| shown.set(text),
        );
    });
    let mut scene = RecordedScene::default();
    (frame_into(&mut view, FIELD_VIEWPORT, &mut Metrics, &mut scene)).without_failures()?;
    Ok(FieldView { view, scene, value })
}

pub(crate) fn field_id(view: &View) -> Result<NodeId, TestError> {
    (view.accessibility().nodes.values())
        .find(|node| node.name.as_deref() == Some("field"))
        .map(|node| node.id)
        .ok_or(TestError::Missing("the field"))
}

pub(crate) struct OpenSurface {
    pub(crate) watches: Watches,
    pub(crate) records: SurfaceRecords,
    pub(crate) surface: SurfaceId,
}

pub(crate) fn open_empty_surface() -> Result<OpenSurface, TestError> {
    let watches = Watches::default();
    let mut records = SurfaceRecords::new(&PreferenceOverrides::default(), closed_hosted_views());
    let size = Size::new(100.dp(), 50.dp());
    let surface = records.open(empty_view(), size, Density::ONE, None)?;
    Ok(OpenSurface {
        watches,
        records,
        surface,
    })
}

pub(crate) fn focus_field(view: &mut View) {
    view.input(InputEvent::Press(Point::new(11.dp(), 5.dp())));
    view.input(InputEvent::Release(Point::new(11.dp(), 5.dp())));
}

pub(crate) fn closed(surface: SurfaceId) -> PlatformEvent {
    PlatformEvent::Surface(surface, SurfaceEvent::Closed)
}

pub(crate) fn refused(surface: SurfaceId, output: OutputId) -> PlatformEvent {
    PlatformEvent::CreateRefused(surface, CreateRefusal::UnknownOutput(output))
}

#[derive(Debug, thiserror::Error)]
pub(crate) enum StandInError {
    #[error("the host cannot be reached")]
    Unreachable,
    #[error("the platform failed while it served")]
    Failed,
    #[error("the runtime ended its requests before the request that the script awaited")]
    RequestsEnded,
    #[error("the runtime does not receive from the platform anymore")]
    LinkClosed(#[from] Closed),
    #[error("the test does not receive the requests of the platform anymore")]
    LogClosed(#[from] mpsc::SendError<Vec<PlatformRequest>>),
    #[error("the views do not receive the messages of the script anymore")]
    MessageRefused(#[from] view_messages::Error),
    #[error("the views do not receive the platform facts of the script anymore")]
    FactsRefused(#[from] platform_facts::Error),
    #[error("the surface ids ran out")]
    SurfaceIds(#[from] IdsExhausted),
}

type Script = Box<dyn FnOnce(Wire) -> Result<(), StandInError> + Send>;

type RequestLog = mpsc::Sender<Vec<PlatformRequest>>;

pub(crate) enum Scenario {
    Unreachable,
    Scripted {
        backend: Option<TestBackend>,
        host: HostFacts,
        offered: BTreeSet<Capability>,
        script: Script,
        log: RequestLog,
    },
}

pub(crate) struct StandIn {
    offered: BTreeSet<Capability>,
    script: Script,
    log: RequestLog,
}

impl Platform for StandIn {
    type Setup = Scenario;
    type Error = StandInError;
    type Backend = TestBackend;
    type Control = NoControl;

    fn connect(scenario: Scenario) -> Result<Connection<Self>, StandInError> {
        match scenario {
            Scenario::Scripted {
                backend,
                host,
                offered,
                script,
                log,
            } => Ok(Connection {
                platform: Self {
                    offered,
                    script,
                    log,
                },
                backend,
                host,
                clock: Arc::new(SystemClock::start()),
            }),
            Scenario::Unreachable => Err(StandInError::Unreachable),
        }
    }

    fn capabilities(&self) -> BTreeSet<Capability> {
        self.offered.clone()
    }

    fn frame_work_hints(&self) -> Option<Arc<dyn lavashell_platform::FrameWorkHints>> {
        None
    }

    fn serve(self, links: PlatformLinks<NoControl, TestBackend>) -> Result<(), StandInError> {
        (self.script)(Wire::new(links, self.log))
    }
}

pub(crate) struct Wire {
    links: PlatformLinks<NoControl, TestBackend>,
    waiting: VecDeque<PlatformRequest>,
    taken: Vec<PlatformRequest>,
    log: RequestLog,
}

impl Wire {
    fn new(links: PlatformLinks<NoControl, TestBackend>, log: RequestLog) -> Self {
        Self {
            links,
            waiting: VecDeque::new(),
            taken: Vec::new(),
            log,
        }
    }

    pub(crate) fn event(&self, event: PlatformEvent) -> Result<(), StandInError> {
        self.links
            .reports
            .view
            .push(event)
            .map_err(StandInError::from)
    }

    pub(crate) fn timing(&self, event: TimingEvent) -> Result<(), StandInError> {
        self.links
            .reports
            .scheduler
            .push(event)
            .map_err(StandInError::from)
    }

    pub(crate) fn attach(&self, surface: SurfaceId) -> Result<(), StandInError> {
        self.links
            .reports
            .renderer
            .push(attachment(surface, NoControl))
            .map_err(StandInError::from)
    }

    pub(crate) fn detach(&self, surface: SurfaceId) -> Result<(), StandInError> {
        let detach = SurfaceAttachment::Detach(surface);
        self.links
            .reports
            .renderer
            .push(detach)
            .map_err(StandInError::from)
    }

    pub(crate) fn end_marker(&self) -> Result<(), StandInError> {
        self.timing(TimingEvent::Discarded {
            surface: issued_surface_id(0)?,
            frame: FrameTime::default(),
        })
    }

    pub(crate) fn await_surface_request(
        &mut self,
        wanted: &SurfaceRequest,
    ) -> Result<(), StandInError> {
        self.await_request(
            |request| matches!(request, PlatformRequest::Surface(surface) if surface == wanted),
        )
    }

    pub(crate) fn await_create(&mut self, wanted: SurfaceId) -> Result<(), StandInError> {
        self.await_request(|request| {
            matches!(
                request,
                PlatformRequest::Surface(SurfaceRequest::Create { surface, .. }) if *surface == wanted
            )
        })
    }

    fn await_request(
        &mut self,
        wanted: impl Fn(&PlatformRequest) -> bool,
    ) -> Result<(), StandInError> {
        loop {
            let request = self.next_request().ok_or(StandInError::RequestsEnded)?;
            if wanted(request) {
                return Ok(());
            }
        }
    }

    pub(crate) fn finish(mut self) -> Result<(), StandInError> {
        while self.next_request().is_some() {}
        self.log.send(self.taken)?;
        Ok(())
    }

    fn next_request(&mut self) -> Option<&PlatformRequest> {
        if self.waiting.is_empty() {
            self.waiting.extend(self.links.requests.take().ok()?);
        }
        let request = self.waiting.pop_front()?;
        self.taken.push(request);
        self.taken.last()
    }
}

pub(crate) type Outcome = Result<(), RunError<StandIn>>;

pub(crate) struct Run {
    pub(crate) outcome: Outcome,
    requests: mpsc::Receiver<Vec<PlatformRequest>>,
}

impl Run {
    pub(crate) fn requests(self) -> Result<Vec<PlatformRequest>, TestError> {
        self.outcome?;
        Ok(self.requests.recv()?)
    }
}

pub(crate) fn run_scripted(
    host: HostFacts,
    offered: impl IntoIterator<Item = Capability>,
    setup: RuntimeSetup,
    script: impl FnOnce(Wire) -> Result<(), StandInError> + Send + 'static,
) -> Run {
    run_scripted_on(Some(TestBackend::default()), host, offered, setup, script)
}

pub(crate) fn run_scripted_on(
    backend: Option<TestBackend>,
    host: HostFacts,
    offered: impl IntoIterator<Item = Capability>,
    setup: RuntimeSetup,
    script: impl FnOnce(Wire) -> Result<(), StandInError> + Send + 'static,
) -> Run {
    let (log, requests) = mpsc::channel();
    let scenario = Scenario::Scripted {
        backend,
        host,
        offered: offered.into_iter().collect(),
        script: Box::new(script),
        log,
    };
    Run {
        outcome: drive::<StandIn>(setup, SystemFonts::default(), scenario, convert::identity),
        requests,
    }
}

pub(crate) fn run_unreachable(setup: RuntimeSetup) -> Outcome {
    drive::<StandIn>(
        setup,
        SystemFonts::default(),
        Scenario::Unreachable,
        convert::identity,
    )
}
