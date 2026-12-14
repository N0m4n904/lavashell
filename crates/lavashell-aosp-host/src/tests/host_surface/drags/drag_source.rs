// SPDX-License-Identifier: GPL-3.0-only
use super::super::super::motion::{holding, mouse};
use super::super::{create_on, display, first_surface, second_surface, window};
use super::{
    ControlCall, DragReport, Dragging, HostWindow, RecordedControl, serve_drags, write_all,
};
use crate::clip::ClipOffer;
use crate::drag::{DragHandling, DragInput, DragStartId, DragStartOutcome};
use crate::input::MouseAction;
use crate::tests::TestError;
use crate::tests::clipboard::text_formats;
use crate::tests::simulated::{DisplaySurface, SIDE};
use lavashell_core::FlagSet;
use lavashell_core::prelude::Density;
use lavashell_core::surface::SurfaceId;
use lavashell_core::transfer::{Cancellation, DragAction, DragActions, TextFormat};
use lavashell_core::ui::PointerButton;
use lavashell_platform::{
    DragDevice, DragRefusal, DragSourceEvent, DragSourceId, DragSourceRequest, FormatId,
    PlatformRequest, PointerDevice, PressState,
};
use lavashell_test_fixtures::child_test;
use lavashell_test_fixtures::input_time_at_millis;
use rustix::process::{Resource, Rlimit, getrlimit, setrlimit};
use std::fs::File;
use std::io::{self, Write};
use std::ops::Deref;
use std::os::fd::{AsRawFd, OwnedFd};
use std::sync::mpsc::{self, Receiver};

const MAIN_SCREEN_MOUSE: PointerDevice = PointerDevice(0);
const MAIN_SCREEN_DRAGS: DragDevice = DragDevice(0);
const DRAG: DragSourceId = DragSourceId(1);
const NEWER_DRAG: DragSourceId = DragSourceId(2);

fn utf8_text() -> FormatId {
    FormatId(TextFormat::Utf8.mime_type().to_owned())
}

fn copy_or_move() -> DragActions {
    DragActions::new(DragAction::ALL)
}

fn start(
    drag: DragSourceId,
    formats: Vec<FormatId>,
    actions: DragActions,
) -> Result<DragSourceRequest, TestError> {
    Ok(DragSourceRequest::Start {
        drag,
        pointer: MAIN_SCREEN_MOUSE,
        surface: first_surface()?,
        formats,
        actions,
    })
}

fn start_text_from(
    drag: DragSourceId,
    pointer: PointerDevice,
    surface: SurfaceId,
) -> DragSourceRequest {
    DragSourceRequest::Start {
        drag,
        pointer,
        surface,
        formats: text_formats(),
        actions: copy_or_move(),
    }
}

fn start_id(drag: DragSourceId) -> DragStartId {
    DragStartId::of(drag)
}

fn start_call(drag: DragSourceId, text: &str) -> ControlCall {
    ControlCall::StartDrag(start_id(drag), text.to_owned())
}

fn dragged_text() -> ClipOffer {
    ClipOffer {
        text: true,
        stream_types: Vec::new(),
    }
}

fn start_text(drag: DragSourceId) -> Result<DragSourceRequest, TestError> {
    start(drag, text_formats(), copy_or_move())
}

fn sent_pipe(report: Option<DragReport>, sent: DragSourceId) -> Result<OwnedFd, TestError> {
    match report {
        Some(DragReport::Source(DragSourceEvent::Send {
            drag,
            format,
            pipe: Ok(pipe),
            local: None,
        })) if drag == sent && format == utf8_text() => Ok(OwnedFd::from(pipe)),
        other => Err(TestError::UnexpectedDrags(other.into_iter().collect())),
    }
}

fn blocking_writer(pipe: OwnedFd) -> Result<File, TestError> {
    rustix::io::ioctl_fionbio(&pipe, false).map_err(TestError::SetPipeBlocking)?;
    Ok(File::from(pipe))
}

struct ControlledDrags<'test, 'run> {
    dragging: &'test Dragging<'run>,
    calls: &'test Receiver<ControlCall>,
}

impl<'run> Deref for ControlledDrags<'_, 'run> {
    type Target = Dragging<'run>;

    fn deref(&self) -> &Dragging<'run> {
        self.dragging
    }
}

fn serve_controlled_drags(
    window_state: HostWindow,
    test: impl FnOnce(&ControlledDrags<'_, '_>) -> Result<(), TestError>,
) -> Result<Vec<ControlCall>, TestError> {
    let (control, calls) = mpsc::channel();
    serve_drags(window_state, |dragging| {
        dragging.screen.attach_drags(RecordedControl(control));
        dragging.wait_for_host()?;
        test(&ControlledDrags {
            dragging,
            calls: &calls,
        })
    })?;
    Ok(calls.iter().collect())
}

impl ControlledDrags<'_, '_> {
    fn next_call(&self) -> Result<ControlCall, TestError> {
        self.calls.recv().map_err(TestError::NoDragControlCall)
    }

    fn start_dragging(&self, text: &str) -> Result<(), TestError> {
        self.press_mouse()?;
        write_all(self.send_pipe(DRAG)?, text.as_bytes())?;
        assert_eq!(self.next_call()?, start_call(DRAG, text));
        self.report_started(DRAG)?;
        self.start_system_drag()
    }

    fn report_started(&self, drag: DragSourceId) -> Result<(), TestError> {
        self.screen
            .drag_started(start_id(drag), DragStartOutcome::Started);
        assert!(
            matches!(
                self.next(1)?.as_slice(),
                [DragReport::Source(DragSourceEvent::Started(
                    started,
                    Ok(MAIN_SCREEN_DRAGS)
                ))] if *started == drag
            ),
            "the started drag is reported on the drag device of the screen"
        );
        Ok(())
    }

    fn start_system_drag(&self) -> Result<(), TestError> {
        assert_eq!(
            self.input(DragInput::Started(dragged_text()))?,
            DragHandling::Handled
        );
        assert!(self.arrived()?.is_empty());
        Ok(())
    }

    fn report_late_start(
        &self,
        drag: DragSourceId,
        outcome: DragStartOutcome,
    ) -> Result<(), TestError> {
        self.screen.drag_started(start_id(drag), outcome);
        self.wait_for_host()?;
        assert!(
            self.arrived()?.is_empty(),
            "a late start report of a superseded drag reports nothing"
        );
        Ok(())
    }

    fn supersede_with(&self, newer: DragSourceId) -> Result<OwnedFd, TestError> {
        self.request_from_source(start_text(newer)?)?;
        let mut reports = self.next(2)?.into_iter();
        assert!(matches!(
            reports.next(),
            Some(DragReport::Source(DragSourceEvent::Cancelled(
                DRAG,
                Cancellation::SourceCancelled
            )))
        ));
        let pipe = sent_pipe(reports.next(), newer)?;
        assert_eq!(self.next_call()?, ControlCall::CancelDrag);
        Ok(pipe)
    }

    fn refusal_of_start(
        &self,
        drag: DragSourceId,
        outcome: DragStartOutcome,
    ) -> Result<DragRefusal, TestError> {
        write_all(self.send_pipe(drag)?, b"not started")?;
        assert_eq!(self.next_call()?, start_call(drag, "not started"));
        self.screen.drag_started(start_id(drag), outcome);
        let mut reports = self.next(1)?;
        match (reports.pop(), reports.is_empty()) {
            (Some(DragReport::Source(DragSourceEvent::Started(refused, Err(refusal)))), true)
                if refused == drag =>
            {
                Ok(refusal)
            }
            (last, _) => Err(TestError::UnexpectedDrags(
                reports.into_iter().chain(last).collect(),
            )),
        }
    }
}

impl Dragging<'_> {
    fn refusal_of(&self, request: DragSourceRequest) -> Result<DragRefusal, TestError> {
        self.refusal_of_drag(DRAG, request)
    }

    fn refusal_of_drag(
        &self,
        drag: DragSourceId,
        request: DragSourceRequest,
    ) -> Result<DragRefusal, TestError> {
        self.request_from_source(request)?;
        let mut reports = self.next(1)?;
        match (reports.pop(), reports.is_empty()) {
            (Some(DragReport::Source(DragSourceEvent::Started(refused, Err(refusal)))), true)
                if refused == drag =>
            {
                Ok(refusal)
            }
            (last, _) => Err(TestError::UnexpectedDrags(
                reports.into_iter().chain(last).collect(),
            )),
        }
    }

    fn send_pipe(&self, drag: DragSourceId) -> Result<OwnedFd, TestError> {
        self.request_from_source(start_text(drag)?)?;
        let mut reports = self.next(1)?;
        let sent = reports.pop();
        if !reports.is_empty() {
            return Err(TestError::UnexpectedDrags(reports));
        }
        sent_pipe(sent, drag)
    }
}

#[test]
fn a_drag_without_an_attached_drag_control_is_refused_as_unavailable() -> Result<(), TestError> {
    serve_drags(HostWindow::Created, |dragging| {
        dragging.press_mouse()?;
        assert_eq!(
            dragging.refusal_of(start_text(DRAG)?)?,
            DragRefusal::Unavailable
        );
        Ok(())
    })
}

#[test]
fn a_drag_from_a_surface_that_is_not_shown_is_refused_as_closed_before_a_missing_drag_control()
-> Result<(), TestError> {
    serve_drags(HostWindow::Absent, |dragging| {
        dragging.press_mouse()?;
        assert_eq!(
            dragging.refusal_of(start_text(DRAG)?)?,
            DragRefusal::SurfaceClosed
        );
        Ok(())
    })
}

#[test]
fn a_drag_from_a_surface_that_is_not_shown_is_refused_as_closed() -> Result<(), TestError> {
    let remaining = serve_controlled_drags(HostWindow::Absent, |dragging| {
        dragging.press_mouse()?;
        assert_eq!(
            dragging.refusal_of(start_text(DRAG)?)?,
            DragRefusal::SurfaceClosed
        );
        Ok(())
    })?;
    assert_eq!(remaining, []);
    Ok(())
}

#[test]
fn a_drag_while_the_mouse_is_not_held_is_refused_without_a_press() -> Result<(), TestError> {
    let remaining = serve_controlled_drags(HostWindow::Created, |dragging| {
        assert_eq!(
            dragging.refusal_of(start_text(DRAG)?)?,
            DragRefusal::NoPress
        );
        dragging.press_mouse()?;
        dragging.release_mouse()?;
        assert_eq!(
            dragging.refusal_of(start_text(DRAG)?)?,
            DragRefusal::NoPress
        );
        Ok(())
    })?;
    assert_eq!(remaining, []);
    Ok(())
}

#[test]
fn a_drag_without_a_text_format_is_refused_without_a_host_format() -> Result<(), TestError> {
    let remaining = serve_controlled_drags(HostWindow::Created, |dragging| {
        dragging.press_mouse()?;
        let image = vec![FormatId("image/png".to_owned())];
        assert_eq!(
            dragging.refusal_of(start(DRAG, image, copy_or_move())?)?,
            DragRefusal::NoHostFormat
        );
        Ok(())
    })?;
    assert_eq!(remaining, []);
    Ok(())
}

#[test]
fn a_drag_that_offers_no_copy_is_refused_without_a_host_action() -> Result<(), TestError> {
    let remaining = serve_controlled_drags(HostWindow::Created, |dragging| {
        dragging.press_mouse()?;
        let only_move = DragActions::new([DragAction::Move]);
        assert_eq!(
            dragging.refusal_of(start(DRAG, text_formats(), only_move)?)?,
            DragRefusal::NoHostAction
        );
        Ok(())
    })?;
    assert_eq!(remaining, []);
    Ok(())
}

#[test]
fn a_dropped_drag_hands_the_sent_text_to_the_drag_control_and_finishes_as_a_copy()
-> Result<(), TestError> {
    let remaining = serve_controlled_drags(HostWindow::Created, |dragging| {
        dragging.start_dragging("dragged text")?;
        assert_eq!(
            dragging.input(DragInput::Ended { dropped: true })?,
            DragHandling::Handled
        );
        assert!(matches!(
            dragging.arrived()?.as_slice(),
            [
                DragReport::Source(DragSourceEvent::ActionSelected(
                    DRAG,
                    Some(DragAction::Copy)
                )),
                DragReport::Source(DragSourceEvent::Finished(DRAG)),
            ]
        ));
        Ok(())
    })?;
    assert_eq!(remaining, []);
    Ok(())
}

#[test]
fn a_drag_that_ends_without_a_drop_is_cancelled_by_its_source() -> Result<(), TestError> {
    let remaining = serve_controlled_drags(HostWindow::Created, |dragging| {
        dragging.start_dragging("not dropped")?;
        assert_eq!(
            dragging.input(DragInput::Ended { dropped: false })?,
            DragHandling::Handled
        );
        assert!(matches!(
            dragging.arrived()?.as_slice(),
            [DragReport::Source(DragSourceEvent::Cancelled(
                DRAG,
                Cancellation::SourceCancelled
            ))]
        ));
        Ok(())
    })?;
    assert_eq!(remaining, []);
    Ok(())
}

#[test]
fn a_drag_that_the_view_did_not_start_is_refused_for_the_reported_cause() -> Result<(), TestError> {
    let remaining = serve_controlled_drags(HostWindow::Created, |dragging| {
        dragging.press_mouse()?;
        let causes = [
            (DragStartOutcome::SystemRefused, DragRefusal::HostRefused),
            (DragStartOutcome::EmptyShadow, DragRefusal::EmptyDragImage),
            (DragStartOutcome::CallFailed, DragRefusal::HostFailed),
        ];
        for (drag, (outcome, refusal)) in (1..).map(DragSourceId).zip(causes) {
            assert_eq!(dragging.refusal_of_start(drag, outcome)?, refusal);
            assert_eq!(
                dragging.input(DragInput::Ended { dropped: true })?,
                DragHandling::Handled
            );
            assert!(dragging.arrived()?.is_empty());
        }
        Ok(())
    })?;
    assert_eq!(remaining, []);
    Ok(())
}

#[test]
fn a_drag_whose_sent_text_is_not_utf8_is_refused_without_a_host_format() -> Result<(), TestError> {
    let remaining = serve_controlled_drags(HostWindow::Created, |dragging| {
        dragging.press_mouse()?;
        write_all(dragging.send_pipe(DRAG)?, &[0xff, 0xfe])?;
        assert!(matches!(
            dragging.next(1)?.as_slice(),
            [DragReport::Source(DragSourceEvent::Started(
                DRAG,
                Err(DragRefusal::NoHostFormat)
            ))]
        ));
        Ok(())
    })?;
    assert_eq!(remaining, []);
    Ok(())
}

#[test]
fn cancelling_a_running_drag_cancels_it_through_the_drag_control() -> Result<(), TestError> {
    let remaining = serve_controlled_drags(HostWindow::Created, |dragging| {
        dragging.start_dragging("cancelled")?;
        dragging.request_from_source(DragSourceRequest::Cancel(DRAG))?;
        assert_eq!(dragging.next_call()?, ControlCall::CancelDrag);
        assert_eq!(
            dragging.input(DragInput::Ended { dropped: false })?,
            DragHandling::Handled
        );
        assert!(dragging.arrived()?.is_empty());
        Ok(())
    })?;
    assert_eq!(remaining, []);
    Ok(())
}

#[test]
fn cancelling_a_drag_whose_text_is_arriving_closes_its_pipe_and_starts_nothing()
-> Result<(), TestError> {
    let remaining = serve_controlled_drags(HostWindow::Created, |dragging| {
        dragging.press_mouse()?;
        let mut cancelled = blocking_writer(dragging.send_pipe(DRAG)?)?;
        (cancelled.write_all(b"part")).map_err(TestError::MovePipeBytes)?;
        dragging.request_from_source(DragSourceRequest::Cancel(DRAG))?;
        write_all(dragging.send_pipe(NEWER_DRAG)?, b"newer")?;
        assert_eq!(dragging.next_call()?, start_call(NEWER_DRAG, "newer"));
        assert_eq!(
            (cancelled.write_all(b" rest")).map_err(|error| error.kind()),
            Err(io::ErrorKind::BrokenPipe)
        );
        Ok(())
    })?;
    assert_eq!(remaining, []);
    Ok(())
}

#[test]
fn a_newer_drag_cancels_an_older_drag_whose_text_is_arriving() -> Result<(), TestError> {
    let remaining = serve_controlled_drags(HostWindow::Created, |dragging| {
        dragging.press_mouse()?;
        let older = dragging.send_pipe(DRAG)?;
        dragging.request_from_source(start_text(NEWER_DRAG)?)?;
        let mut reports = dragging.next(2)?.into_iter();
        assert!(matches!(
            reports.next(),
            Some(DragReport::Source(DragSourceEvent::Cancelled(
                DRAG,
                Cancellation::SourceCancelled
            )))
        ));
        write_all(sent_pipe(reports.next(), NEWER_DRAG)?, b"newer")?;
        drop(older);
        assert_eq!(dragging.next_call()?, start_call(NEWER_DRAG, "newer"));
        Ok(())
    })?;
    assert_eq!(remaining, []);
    Ok(())
}

#[test]
fn a_newer_drag_cancels_an_older_starting_drag_and_ignores_its_late_start_report()
-> Result<(), TestError> {
    let remaining = serve_controlled_drags(HostWindow::Created, |dragging| {
        dragging.press_mouse()?;
        write_all(dragging.send_pipe(DRAG)?, b"older")?;
        assert_eq!(dragging.next_call()?, start_call(DRAG, "older"));
        write_all(dragging.supersede_with(NEWER_DRAG)?, b"newer")?;
        assert_eq!(dragging.next_call()?, start_call(NEWER_DRAG, "newer"));
        dragging.report_late_start(DRAG, DragStartOutcome::Started)?;
        dragging.report_started(NEWER_DRAG)?;
        Ok(())
    })?;
    assert_eq!(remaining, []);
    Ok(())
}

#[test]
fn a_newer_drag_cancels_an_older_running_drag_whose_late_reports_end_nothing()
-> Result<(), TestError> {
    let remaining = serve_controlled_drags(HostWindow::Created, |dragging| {
        dragging.start_dragging("older")?;
        write_all(dragging.supersede_with(NEWER_DRAG)?, b"newer")?;
        assert_eq!(dragging.next_call()?, start_call(NEWER_DRAG, "newer"));
        dragging.report_late_start(DRAG, DragStartOutcome::CallFailed)?;
        dragging.report_started(NEWER_DRAG)?;
        assert_eq!(
            dragging.input(DragInput::Ended { dropped: false })?,
            DragHandling::Handled
        );
        assert!(
            dragging.arrived()?.is_empty(),
            "the end of the older system drag does not end the newer drag"
        );
        dragging.start_system_drag()?;
        assert_eq!(
            dragging.input(DragInput::Ended { dropped: true })?,
            DragHandling::Handled
        );
        assert!(matches!(
            dragging.arrived()?.as_slice(),
            [
                DragReport::Source(DragSourceEvent::ActionSelected(
                    NEWER_DRAG,
                    Some(DragAction::Copy)
                )),
                DragReport::Source(DragSourceEvent::Finished(NEWER_DRAG)),
            ]
        ));
        Ok(())
    })?;
    assert_eq!(remaining, []);
    Ok(())
}

#[test]
fn a_removed_screen_cancels_its_running_drag_and_refuses_later_drags_as_closed()
-> Result<(), TestError> {
    let (control, calls) = mpsc::channel();
    serve_drags(HostWindow::Created, |dragging| {
        let car_surface = DisplaySurface::new(SIDE, SIDE);
        let car = dragging.host.add_screen(display(Density::ONE))?;
        let car_output = car.output();
        let car_mouse = PointerDevice(car_output.0);
        car.surface_created(window(&car_surface));
        let created = PlatformRequest::Surface(create_on(second_surface()?, car_output));
        dragging.requests.deliver(created)?;
        dragging.wait_for_attach(second_surface()?)?;
        car.attach_drags(RecordedControl(control));
        car.motion(mouse(MouseAction::Button {
            position: holding(4.0, 4.0),
            button: PointerButton::Primary,
            state: PressState::Pressed,
            time: input_time_at_millis(0),
        }));
        dragging.wait_for_host()?;
        dragging.request_from_source(start_text_from(DRAG, car_mouse, second_surface()?))?;
        let mut sent = dragging.next(1)?;
        write_all(sent_pipe(sent.pop(), DRAG)?, b"removed")?;
        assert_eq!(
            calls.recv().map_err(TestError::NoDragControlCall)?,
            start_call(DRAG, "removed")
        );
        car.drag_started(start_id(DRAG), DragStartOutcome::Started);
        assert!(matches!(
            dragging.next(1)?.as_slice(),
            [DragReport::Source(DragSourceEvent::Started(DRAG, Ok(device)))]
                if *device == DragDevice(car_output.0)
        ));
        drop(car);
        dragging.wait_for_host()?;
        assert_eq!(
            calls.recv().map_err(TestError::NoDragControlCall)?,
            ControlCall::CancelDrag
        );
        assert_eq!(
            dragging.refusal_of_drag(
                NEWER_DRAG,
                start_text_from(NEWER_DRAG, car_mouse, second_surface()?)
            )?,
            DragRefusal::SurfaceClosed
        );
        Ok(())
    })?;
    assert_eq!(calls.iter().collect::<Vec<_>>(), []);
    Ok(())
}

#[test]
fn a_drag_whose_pipe_cannot_be_made_fails_its_send_and_is_refused_as_not_carried()
-> Result<(), TestError> {
    if !child_test::running_as_child() {
        return Ok(child_test::run_in_child(|command| command)?);
    }
    let remaining = serve_controlled_drags(HostWindow::Created, |dragging| {
        dragging.press_mouse()?;
        let allowed = forbid_new_file_descriptors()?;
        dragging.request_from_source(start_text(DRAG)?)?;
        let reports = dragging.next(2)?;
        setrlimit(Resource::Nofile, allowed).map_err(TestError::LimitDescriptors)?;
        assert!(
            matches!(
                reports.as_slice(),
                [
                    DragReport::Source(DragSourceEvent::Send {
                        drag: DRAG,
                        format,
                        pipe: Err(_),
                        local: None,
                    }),
                    DragReport::Source(DragSourceEvent::Started(
                        DRAG,
                        Err(DragRefusal::TransferToHostFailed)
                    )),
                ] if *format == utf8_text()
            ),
            "{reports:?}"
        );
        Ok(())
    })?;
    assert_eq!(remaining, []);
    Ok(())
}

fn forbid_new_file_descriptors() -> Result<Rlimit, TestError> {
    let allowed = getrlimit(Resource::Nofile);
    let lowest_free = File::open("/dev/null").map_err(TestError::OpenNullDevice)?;
    let forbidden = Rlimit {
        current: Some(u64::try_from(lowest_free.as_raw_fd()).map_err(TestError::DescriptorNumber)?),
        maximum: allowed.maximum,
    };
    drop(lowest_free);
    setrlimit(Resource::Nofile, forbidden).map_err(TestError::LimitDescriptors)?;
    Ok(allowed)
}
