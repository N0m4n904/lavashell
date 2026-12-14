// SPDX-License-Identifier: GPL-3.0-only
mod drag_source;
mod drop_target;

use super::super::motion::{holding, hovering, mouse};
use super::{TestError, configuration, create, first_surface, host_with, window};
use crate::clip::{ClipReader, ClipText, StreamCopy};
use crate::drag::{DragControl, DragHandling, DragInput, DragStartId};
use crate::input::{MouseAction, PixelPosition};
use crate::tests::simulated::{
    AospHost, AospReports, AospStreams, DisplaySurface, HostLink, HostScreen, NativeWindow, SIDE,
};
use lavashell_actor::{Merge, MergeEffect, Receiver, Sender, SystemClock, mailbox};
use lavashell_core::platform::ColorScheme;
use lavashell_core::prelude::Px;
use lavashell_core::surface::SurfaceId;
use lavashell_core::ui::PointerButton;
use lavashell_platform::{
    Capability, DragSourceEvent, DragSourceRequest, DragTargetEvent, DragTargetRequest,
    PlatformEvent, PlatformLinks, PlatformRequest, PressState, Reports, StreamTask,
    SurfaceAttachment, TimingEvent,
};
use lavashell_test_fixtures::input_time_at_millis;
use std::fs::File;
use std::io::{Read, Write};
use std::os::fd::OwnedFd;
use std::sync::{Arc, mpsc};
use std::{panic, thread};

#[derive(Debug)]
pub(crate) enum DragReport {
    Target(DragTargetEvent),
    Source(DragSourceEvent),
}

#[derive(Debug)]
enum Reported {
    Drag(DragReport),
    Attached(SurfaceId),
    Other,
}

impl Merge for Reported {
    type Key = ();

    fn effect(&self) -> MergeEffect<()> {
        MergeEffect::Appends
    }
}

fn drag_reports(sender: &Sender<Reported>) -> AospReports {
    Reports {
        view: sender.outlet(|event: PlatformEvent| match event {
            PlatformEvent::DragTarget(event) => Reported::Drag(DragReport::Target(event)),
            PlatformEvent::DragSource(event) => Reported::Drag(DragReport::Source(event)),
            _ => Reported::Other,
        }),
        scheduler: sender.outlet(|_: TimingEvent| Reported::Other),
        renderer: sender.outlet(
            |attachment: SurfaceAttachment<NativeWindow, _>| match attachment {
                SurfaceAttachment::Attach(attach) => Reported::Attached(attach.surface),
                SurfaceAttachment::Control { .. } | SurfaceAttachment::Detach(_) => Reported::Other,
            },
        ),
        streams: sender.outlet(|_: StreamTask<AospStreams>| Reported::Other),
        clock: Arc::new(SystemClock::start()),
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum HostWindow {
    Created,
    Absent,
}

struct Dragging<'run> {
    host: &'run AospHost,
    screen: &'run HostScreen,
    requests: &'run Sender<PlatformRequest>,
    reported: &'run Receiver<Reported>,
}

impl Dragging<'_> {
    fn input(&self, input: DragInput) -> Result<DragHandling, TestError> {
        Ok(self.screen.drag_event(input)?)
    }

    fn request_from_target(&self, request: DragTargetRequest) -> Result<(), TestError> {
        Ok(self
            .requests
            .deliver(PlatformRequest::DragTarget(request))?)
    }

    fn request_from_source(&self, request: DragSourceRequest) -> Result<(), TestError> {
        Ok(self
            .requests
            .deliver(PlatformRequest::DragSource(request))?)
    }

    fn wait_for_host(&self) -> Result<(), TestError> {
        assert!(self.screen.editor_settings()?.is_none());
        Ok(())
    }

    fn next(&self, count: usize) -> Result<Vec<DragReport>, TestError> {
        let mut reports = Vec::new();
        while reports.len() < count {
            reports.extend((self.reported.take()?.into_iter()).filter_map(drag_report));
        }
        Ok(reports)
    }

    fn arrived(&self) -> Result<Vec<DragReport>, TestError> {
        Ok((self.reported.take_arrived()?.into_iter())
            .filter_map(drag_report)
            .collect())
    }

    fn wait_for_attach(&self, surface: SurfaceId) -> Result<(), TestError> {
        loop {
            for reported in self.reported.take()? {
                if let Reported::Attached(attached) = reported
                    && attached == surface
                {
                    return Ok(());
                }
            }
        }
    }

    fn press_mouse(&self) -> Result<(), TestError> {
        self.screen.motion(mouse(MouseAction::Button {
            position: holding(4.0, 4.0),
            button: PointerButton::Primary,
            state: PressState::Pressed,
            time: input_time_at_millis(0),
        }));
        self.wait_for_host()
    }

    fn release_mouse(&self) -> Result<(), TestError> {
        self.screen.motion(mouse(MouseAction::Button {
            position: hovering(4.0, 4.0),
            button: PointerButton::Primary,
            state: PressState::Released,
            time: input_time_at_millis(1),
        }));
        self.wait_for_host()
    }
}

fn drag_report(reported: Reported) -> Option<DragReport> {
    match reported {
        Reported::Drag(report) => Some(report),
        Reported::Attached(_) | Reported::Other => None,
    }
}

fn serve_drags<R>(
    window_state: HostWindow,
    test: impl FnOnce(&Dragging<'_>) -> Result<R, TestError>,
) -> Result<R, TestError> {
    let (host, screen) = host_with(configuration(ColorScheme::Light))?;
    let added_screens = host.clone();
    let surface = DisplaySurface::new(SIDE, SIDE);
    if window_state == HostWindow::Created {
        screen.surface_created(window(&surface));
    }
    let (requests, received) = mailbox();
    requests.deliver(PlatformRequest::Surface(create(first_surface()?)))?;
    let (sender, reported) = mailbox();
    let reports = drag_reports(&sender);
    drop(sender);
    thread::scope(|scope| {
        let serving = scope.spawn(move || {
            let links = PlatformLinks {
                reports,
                requests: received,
            };
            host.serve(|link| link.serve(links, None))
        });
        let dragging = Dragging {
            host: &added_screens,
            screen: &screen,
            requests: &requests,
            reported: &reported,
        };
        let tested = match window_state {
            HostWindow::Created => dragging.wait_for_attach(first_surface()?),
            HostWindow::Absent => Ok(()),
        }
        .and_then(|()| test(&dragging));
        drop(requests);
        let served = (serving.join()).unwrap_or_else(|panicked| panic::resume_unwind(panicked));
        served??;
        tested
    })
}

fn at(x: f64, y: f64) -> PixelPosition {
    PixelPosition {
        x: Px::new(x),
        y: Px::new(y),
    }
}

fn read_to_end(pipe: OwnedFd) -> Result<Vec<u8>, TestError> {
    rustix::io::ioctl_fionbio(&pipe, false).map_err(TestError::SetPipeBlocking)?;
    let mut received = Vec::new();
    let read = File::from(pipe).read_to_end(&mut received);
    assert_eq!(read.map_err(TestError::MovePipeBytes)?, received.len());
    Ok(received)
}

fn write_all(pipe: OwnedFd, bytes: &[u8]) -> Result<(), TestError> {
    rustix::io::ioctl_fionbio(&pipe, false).map_err(TestError::SetPipeBlocking)?;
    (File::from(pipe).write_all(bytes)).map_err(TestError::MovePipeBytes)
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum ControlCall {
    StartDrag(DragStartId, String),
    CancelDrag,
}

struct RecordedControl(mpsc::Sender<ControlCall>);

impl RecordedControl {
    fn record(&self, call: ControlCall) {
        if let Err(mpsc::SendError(lost)) = self.0.send(call) {
            log::debug!("the test stopped recording before the call {lost:?}");
        }
    }
}

impl DragControl for RecordedControl {
    fn start_drag(&self, id: DragStartId, text: String) {
        self.record(ControlCall::StartDrag(id, text));
    }

    fn cancel_drag(&self) {
        self.record(ControlCall::CancelDrag);
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Moment {
    DropAnswered,
    Received,
    RequestHandled,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Observed {
    Reached(Moment),
    Released,
}

struct DropWatch(mpsc::Sender<Observed>);

impl DropWatch {
    fn observe(&self, observed: Observed) {
        if let Err(mpsc::SendError(lost)) = self.0.send(observed) {
            log::debug!("the test stopped watching before it observed {lost:?}");
        }
    }

    fn reach(&self, moment: Moment) {
        self.observe(Observed::Reached(moment));
    }

    fn clip(&self, text: ClipText, stream: Option<(&'static str, &'static [u8])>) -> DroppedClip {
        DroppedClip {
            text,
            stream,
            watch: DropWatch(self.0.clone()),
        }
    }
}

fn watch_drops(
    window_state: HostWindow,
    test: impl FnOnce(&Dragging<'_>, &DropWatch) -> Result<(), TestError>,
) -> Result<Vec<Observed>, TestError> {
    let (watching, observed) = mpsc::channel();
    let watch = DropWatch(watching);
    serve_drags(window_state, |dragging| test(dragging, &watch))?;
    drop(watch);
    Ok(observed.iter().collect())
}

struct DroppedClip {
    text: ClipText,
    stream: Option<(&'static str, &'static [u8])>,
    watch: DropWatch,
}

impl ClipReader for DroppedClip {
    fn read_text(&self) -> ClipText {
        self.text.clone()
    }

    fn copy_stream(&self, mime_type: &str, into: OwnedFd) -> StreamCopy {
        match self.stream {
            Some((streamed, bytes)) if streamed == mime_type => {
                match File::from(into).write_all(bytes) {
                    Ok(()) => StreamCopy::Started,
                    Err(error) => {
                        log::warn!("the dropped clip of the test cannot write its stream: {error}");
                        StreamCopy::NoStream
                    }
                }
            }
            Some(_) | None => StreamCopy::NoStream,
        }
    }
}

impl Drop for DroppedClip {
    fn drop(&mut self) {
        self.watch.observe(Observed::Released);
    }
}

#[test]
fn the_host_offers_drag_and_drop() {
    assert!(HostLink::capabilities().contains(&Capability::DragAndDrop));
}
