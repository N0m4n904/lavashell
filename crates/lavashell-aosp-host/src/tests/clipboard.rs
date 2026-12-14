// SPDX-License-Identifier: GPL-3.0-only
use super::TestError;
use super::simulated::{AospHost, AospReports, AospStreams, HostLink, NativeWindow};
use crate::clip::{ClipOffer, ClipReader, ClipText, StreamCopy};
use crate::clipboard::{ClipSet, ClipboardAccess};
use crate::host::pipes::open_pipe;
use crate::output::HostDisplay;
use crate::scroll_factors::ScrollFactors;
use crate::settings::HostConfiguration;
use crate::theme_fonts::ThemedFamilies;
use lavashell_actor::{
    Merge, MergeEffect, Receiver, Sender, SystemClock, lock_ignoring_poison, mailbox,
};
use lavashell_core::platform::{AnimationSpeed, ColorScheme};
use lavashell_core::prelude::{Density, PxExt};
use lavashell_core::transfer::TextFormat;
use lavashell_core::units::Positive;
use lavashell_platform::{
    Capability, ClipboardEvent, ClipboardRequest, FormatId, PlatformEvent, PlatformLinks,
    PlatformRequest, ReceiveId, ReceiveRefusal, Reports, SelectionId, SelectionRefusal, StreamTask,
    SurfaceAttachment, TimingEvent,
};
use lavashell_test_fixtures::system_palettes;
use rustix::fs::OFlags;
use std::fs::File;
use std::io::{self, Read, Write};
use std::os::fd::OwnedFd;
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::{mem, panic};

const SELECTION: SelectionId = SelectionId(1);
const NEWER_SELECTION: SelectionId = SelectionId(2);
const RECEIVE: ReceiveId = ReceiveId(1);
const IMAGE: &str = "image/png";
const PIPE_CAPACITIES: usize = 4;

#[derive(Debug)]
pub(crate) enum Reported {
    Clipboard(ClipboardEvent),
    Other,
}

impl Merge for Reported {
    type Key = ();

    fn effect(&self) -> MergeEffect<()> {
        MergeEffect::Appends
    }
}

pub(crate) fn clipboard_reports(sender: &Sender<Reported>) -> AospReports {
    Reports {
        view: sender.outlet(|event: PlatformEvent| match event {
            PlatformEvent::Clipboard(event) => Reported::Clipboard(event),
            _ => Reported::Other,
        }),
        scheduler: sender.outlet(|_: TimingEvent| Reported::Other),
        renderer: sender.outlet(|_: SurfaceAttachment<NativeWindow, _>| Reported::Other),
        streams: sender.outlet(|_: StreamTask<AospStreams>| Reported::Other),
        clock: Arc::new(SystemClock::start()),
    }
}

fn configuration() -> Result<HostConfiguration, TestError> {
    Ok(HostConfiguration {
        color_scheme: ColorScheme::Light,
        locales: Vec::new(),
        text_scaling: None,
        layout_direction: None,
        gestures: None,
        scroll_physics: None,
        scroll_factors: Ok(ScrollFactors {
            horizontal_pixels: Positive::try_new(1.0)?,
            vertical_pixels: Positive::try_new(1.0)?,
        }),
        system_palettes: system_palettes(),
        themed_families: ThemedFamilies::default(),
    })
}

type StreamCopies = Arc<Mutex<Vec<JoinHandle<io::Result<()>>>>>;

#[derive(Clone)]
pub(crate) struct SimulatedClipboard {
    offer: Arc<Mutex<Option<ClipOffer>>>,
    text: ClipText,
    stream: Option<(String, Arc<[u8]>)>,
    answer: ClipSet,
    set_texts: Arc<Mutex<Vec<String>>>,
    copies: StreamCopies,
}

impl SimulatedClipboard {
    pub(crate) fn new() -> Self {
        Self {
            offer: Arc::default(),
            text: ClipText::Empty,
            stream: None,
            answer: ClipSet::Set,
            set_texts: Arc::default(),
            copies: Arc::default(),
        }
    }

    fn offering(self, offer: ClipOffer) -> Self {
        *lock_ignoring_poison(&self.offer) = Some(offer);
        self
    }

    pub(crate) fn set_texts(&self) -> Vec<String> {
        lock_ignoring_poison(&self.set_texts).clone()
    }

    fn join_copies(&self) -> Result<(), TestError> {
        let copies = mem::take(&mut *lock_ignoring_poison(&self.copies));
        for copy in copies {
            let written = (copy.join()).unwrap_or_else(|panicked| panic::resume_unwind(panicked));
            written.map_err(TestError::MovePipeBytes)?;
        }
        Ok(())
    }
}

impl ClipReader for SimulatedClipboard {
    fn read_text(&self) -> ClipText {
        self.text.clone()
    }

    fn copy_stream(&self, mime_type: &str, into: OwnedFd) -> StreamCopy {
        match &self.stream {
            Some((streamed, bytes)) if streamed == mime_type => {
                let bytes = Arc::clone(bytes);
                let copy = thread::spawn(move || File::from(into).write_all(&bytes));
                lock_ignoring_poison(&self.copies).push(copy);
                StreamCopy::Started
            }
            Some(_) | None => StreamCopy::NoStream,
        }
    }
}

impl ClipboardAccess for SimulatedClipboard {
    fn read_offer(&self) -> Option<ClipOffer> {
        lock_ignoring_poison(&self.offer).clone()
    }

    fn set_text(&self, text: &str) -> ClipSet {
        if self.answer == ClipSet::Set {
            lock_ignoring_poison(&self.set_texts).push(text.to_owned());
        }
        self.answer
    }
}

struct Exchange<'run> {
    host: &'run AospHost,
    requests: &'run Sender<PlatformRequest>,
    reported: &'run Receiver<Reported>,
}

impl Exchange<'_> {
    fn request(&self, request: ClipboardRequest) -> Result<(), TestError> {
        Ok(self.requests.deliver(PlatformRequest::Clipboard(request))?)
    }

    fn next(&self, count: usize) -> Result<Vec<ClipboardEvent>, TestError> {
        let mut events = Vec::new();
        while events.len() < count {
            events.extend((self.reported.take()?.into_iter()).filter_map(
                |reported| match reported {
                    Reported::Clipboard(event) => Some(event),
                    Reported::Other => None,
                },
            ));
        }
        Ok(events)
    }

    fn offered(&self) -> Result<Vec<FormatId>, TestError> {
        let mut events = self.next(1)?;
        match (events.pop(), events.is_empty()) {
            (Some(ClipboardEvent::SelectionOffered(formats)), true) => Ok(formats),
            (last, _) => Err(TestError::Unexpected(
                events.into_iter().chain(last).collect(),
            )),
        }
    }

    fn answer(&self, request: ClipboardRequest) -> Result<ClipboardEvent, TestError> {
        self.request(request)?;
        let mut events = self.next(1)?;
        match (events.pop(), events.is_empty()) {
            (Some(event), true) => Ok(event),
            (last, _) => Err(TestError::Unexpected(
                events.into_iter().chain(last).collect(),
            )),
        }
    }
}

fn serve<R>(
    clipboard: Option<SimulatedClipboard>,
    exchange: impl FnOnce(&Exchange<'_>) -> Result<R, TestError>,
) -> Result<R, TestError> {
    let display = HostDisplay {
        width: 64.px(),
        height: 64.px(),
        density: Density::ONE,
        refresh: None,
    };
    let (host, _screen) = AospHost::new(display, configuration()?, AnimationSpeed::Off);
    if let Some(clipboard) = clipboard {
        host.attach_clipboard(clipboard);
    }
    let (requests, received) = mailbox();
    let (sender, reported) = mailbox();
    let reports = clipboard_reports(&sender);
    drop(sender);
    let served = host.clone();
    thread::scope(|scope| {
        let serving = scope.spawn(move || {
            let links = PlatformLinks {
                reports,
                requests: received,
            };
            served.serve(|link| link.serve(links, None))
        });
        let exchanged = exchange(&Exchange {
            host: &host,
            requests: &requests,
            reported: &reported,
        });
        drop(requests);
        let served = (serving.join()).unwrap_or_else(|panicked| panic::resume_unwind(panicked));
        served??;
        exchanged
    })
}

fn format(mime_type: &str) -> FormatId {
    FormatId(mime_type.to_owned())
}

pub(crate) fn text_formats() -> Vec<FormatId> {
    TextFormat::by_preference()
        .map(|text| format(text.mime_type()))
        .collect()
}

fn read_to_end(pipe: OwnedFd) -> Result<Vec<u8>, TestError> {
    rustix::io::ioctl_fionbio(&pipe, false).map_err(TestError::SetPipeBlocking)?;
    let mut received = Vec::new();
    let read = File::from(pipe).read_to_end(&mut received);
    assert_eq!(read.map_err(TestError::MovePipeBytes)?, received.len());
    Ok(received)
}

fn status_flags(pipe: &OwnedFd) -> Result<OFlags, TestError> {
    rustix::fs::fcntl_getfl(pipe).map_err(TestError::ReadPipeFlags)
}

fn text_beyond_the_pipe_capacity() -> Result<String, TestError> {
    let pipe = open_pipe().map_err(TestError::OpenPipe)?;
    let capacity = rustix::pipe::fcntl_getpipe_size(&pipe.read).map_err(TestError::PipeCapacity)?;
    Ok(('a'..='z')
        .cycle()
        .take(PIPE_CAPACITIES * capacity)
        .collect())
}

pub(crate) fn sent_pipe(
    event: ClipboardEvent,
    selection: SelectionId,
) -> Result<OwnedFd, TestError> {
    match event {
        ClipboardEvent::SourceSend(sent, format_sent, Ok(pipe))
            if sent == selection && format_sent == format(TextFormat::Utf8.mime_type()) =>
        {
            Ok(OwnedFd::from(pipe))
        }
        other => Err(TestError::Unexpected(vec![other])),
    }
}

fn sent_selection(exchange: &Exchange<'_>, formats: Vec<FormatId>) -> Result<OwnedFd, TestError> {
    let sent = exchange.answer(ClipboardRequest::SetSelection(SELECTION, formats))?;
    sent_pipe(sent, SELECTION)
}

fn blocking_writer(pipe: OwnedFd) -> Result<File, TestError> {
    rustix::io::ioctl_fionbio(&pipe, false).map_err(TestError::SetPipeBlocking)?;
    Ok(File::from(pipe))
}

fn send(pipe: OwnedFd, bytes: &[u8]) -> Result<(), TestError> {
    (blocking_writer(pipe)?.write_all(bytes)).map_err(TestError::MovePipeBytes)
}

fn write_after_the_reader_left(writer: &mut File, bytes: &[u8]) -> Result<(), io::ErrorKind> {
    writer.write_all(bytes).map_err(|error| error.kind())
}

fn started(event: ClipboardEvent) -> Result<OwnedFd, TestError> {
    match event {
        ClipboardEvent::ReceiveStarted(RECEIVE, Ok(pipe)) => Ok(OwnedFd::from(pipe)),
        other => Err(TestError::Unexpected(vec![other])),
    }
}

#[test]
fn the_host_offers_the_clipboard_capability() {
    assert!(HostLink::capabilities().contains(&Capability::Clipboard));
}

#[test]
fn attaching_a_clipboard_offers_its_text_by_preference_then_its_streams() -> Result<(), TestError> {
    let clipboard = SimulatedClipboard::new().offering(ClipOffer {
        text: true,
        stream_types: vec![IMAGE.to_owned()],
    });
    serve(Some(clipboard), |exchange| {
        let mut expected = text_formats();
        expected.push(format(IMAGE));
        assert_eq!(exchange.offered()?, expected);
        Ok(())
    })
}

#[test]
fn a_clipboard_change_offers_the_formats_of_the_new_clip() -> Result<(), TestError> {
    let clipboard = SimulatedClipboard::new();
    let offer = Arc::clone(&clipboard.offer);
    serve(Some(clipboard), |exchange| {
        assert_eq!(exchange.offered()?, []);
        *lock_ignoring_poison(&offer) = Some(ClipOffer {
            text: false,
            stream_types: vec![IMAGE.to_owned()],
        });
        exchange.host.clipboard_changed();
        assert_eq!(exchange.offered()?, [format(IMAGE)]);
        Ok(())
    })
}

#[test]
fn a_stream_type_spelled_like_an_offered_text_format_is_offered_once() -> Result<(), TestError> {
    let clipboard = SimulatedClipboard::new().offering(ClipOffer {
        text: true,
        stream_types: vec![TextFormat::Plain.mime_type().to_owned()],
    });
    serve(Some(clipboard), |exchange| {
        assert_eq!(exchange.offered()?, text_formats());
        Ok(())
    })
}

#[test]
fn setting_a_selection_without_a_clipboard_service_is_refused_as_unavailable()
-> Result<(), TestError> {
    serve(None, |exchange| {
        let set = exchange.answer(ClipboardRequest::SetSelection(SELECTION, text_formats()))?;
        assert!(matches!(
            set,
            ClipboardEvent::SelectionSet(SELECTION, Err(SelectionRefusal::Unavailable))
        ));
        Ok(())
    })
}

#[test]
fn a_selection_without_a_text_format_is_refused_without_a_host_format() -> Result<(), TestError> {
    let clipboard = SimulatedClipboard::new();
    let set_texts = clipboard.clone();
    serve(Some(clipboard), |exchange| {
        assert_eq!(exchange.offered()?, []);
        let formats = vec![format(IMAGE)];
        let set = exchange.answer(ClipboardRequest::SetSelection(SELECTION, formats))?;
        assert!(matches!(
            set,
            ClipboardEvent::SelectionSet(SELECTION, Err(SelectionRefusal::NoHostFormat))
        ));
        Ok(())
    })?;
    assert_eq!(set_texts.set_texts(), Vec::<String>::new());
    Ok(())
}

#[test]
fn an_accepted_selection_sets_the_sent_text_and_cancels_the_source() -> Result<(), TestError> {
    let clipboard = SimulatedClipboard::new();
    let set_texts = clipboard.clone();
    let text = text_beyond_the_pipe_capacity()?;
    serve(Some(clipboard), |exchange| {
        assert_eq!(exchange.offered()?, []);
        let formats = vec![
            format(IMAGE),
            format(TextFormat::Plain.mime_type()),
            format(TextFormat::Utf8.mime_type()),
        ];
        let pipe = sent_selection(exchange, formats)?;
        assert!(status_flags(&pipe)?.contains(OFlags::NONBLOCK));
        send(pipe, text.as_bytes())?;
        let set = exchange.next(2)?;
        assert!(matches!(
            set.as_slice(),
            [
                ClipboardEvent::SelectionSet(SELECTION, Ok(())),
                ClipboardEvent::SourceCancelled(SELECTION)
            ]
        ));
        Ok(())
    })?;
    assert_eq!(set_texts.set_texts(), [text]);
    Ok(())
}

#[test]
fn a_selection_the_host_refuses_is_reported_as_refused_and_keeps_its_source()
-> Result<(), TestError> {
    let clipboard = SimulatedClipboard {
        answer: ClipSet::Refused,
        ..SimulatedClipboard::new()
    };
    serve(Some(clipboard), |exchange| {
        assert_eq!(exchange.offered()?, []);
        let pipe = sent_selection(exchange, text_formats())?;
        send(pipe, b"refused")?;
        let mut events = exchange.next(1)?;
        exchange.host.clipboard_changed();
        events.extend(exchange.next(1)?);
        assert!(
            matches!(
                events.as_slice(),
                [
                    ClipboardEvent::SelectionSet(SELECTION, Err(SelectionRefusal::HostRefused)),
                    ClipboardEvent::SelectionOffered(formats),
                ] if formats.is_empty()
            ),
            "{events:?}"
        );
        Ok(())
    })
}

#[test]
fn a_selection_whose_sent_bytes_are_not_utf8_is_refused_without_a_host_format()
-> Result<(), TestError> {
    let clipboard = SimulatedClipboard::new();
    let set_texts = clipboard.clone();
    serve(Some(clipboard), |exchange| {
        assert_eq!(exchange.offered()?, []);
        let pipe = sent_selection(exchange, text_formats())?;
        send(pipe, &[0xff, 0xfe])?;
        let set = exchange.next(1)?;
        assert!(matches!(
            set.as_slice(),
            [ClipboardEvent::SelectionSet(
                SELECTION,
                Err(SelectionRefusal::NoHostFormat)
            )]
        ));
        Ok(())
    })?;
    assert_eq!(set_texts.set_texts(), Vec::<String>::new());
    Ok(())
}

#[test]
fn receiving_without_a_clipboard_service_finds_the_clipboard_empty() -> Result<(), TestError> {
    serve(None, |exchange| {
        let format = format(TextFormat::Utf8.mime_type());
        let receive = exchange.answer(ClipboardRequest::Receive(RECEIVE, format))?;
        assert!(matches!(
            receive,
            ClipboardEvent::ReceiveStarted(RECEIVE, Err(ReceiveRefusal::Empty))
        ));
        Ok(())
    })
}

#[test]
fn receiving_text_streams_the_clipboard_text_beyond_the_pipe_capacity() -> Result<(), TestError> {
    let text = text_beyond_the_pipe_capacity()?;
    let clipboard = SimulatedClipboard {
        text: ClipText::Text(text.clone()),
        ..SimulatedClipboard::new()
    };
    serve(Some(clipboard), |exchange| {
        assert_eq!(exchange.offered()?, []);
        let format = format(TextFormat::Plain.mime_type());
        let pipe = started(exchange.answer(ClipboardRequest::Receive(RECEIVE, format))?)?;
        assert!(status_flags(&pipe)?.contains(OFlags::NONBLOCK));
        assert_eq!(read_to_end(pipe)?, text.as_bytes());
        Ok(())
    })
}

#[test]
fn receiving_text_from_an_empty_or_unreadable_clipboard_finds_it_empty() -> Result<(), TestError> {
    for text in [ClipText::Empty, ClipText::Unreadable] {
        let clipboard = SimulatedClipboard {
            text,
            ..SimulatedClipboard::new()
        };
        serve(Some(clipboard), |exchange| {
            assert_eq!(exchange.offered()?, []);
            let format = format(TextFormat::Utf8.mime_type());
            let receive = exchange.answer(ClipboardRequest::Receive(RECEIVE, format))?;
            assert!(matches!(
                receive,
                ClipboardEvent::ReceiveStarted(RECEIVE, Err(ReceiveRefusal::Empty))
            ));
            Ok(())
        })?;
    }
    Ok(())
}

#[test]
fn receiving_a_stream_type_copies_that_stream_beyond_the_pipe_capacity_while_the_host_serves()
-> Result<(), TestError> {
    let image: Arc<[u8]> = Arc::from(text_beyond_the_pipe_capacity()?.into_bytes());
    let clipboard = SimulatedClipboard {
        stream: Some((IMAGE.to_owned(), Arc::clone(&image))),
        ..SimulatedClipboard::new()
    };
    let copies = clipboard.clone();
    serve(Some(clipboard), |exchange| {
        assert_eq!(exchange.offered()?, []);
        let receive = ClipboardRequest::Receive(RECEIVE, format(IMAGE));
        let pipe = started(exchange.answer(receive)?)?;
        assert!(status_flags(&pipe)?.contains(OFlags::NONBLOCK));
        assert_eq!(*read_to_end(pipe)?, *image);
        Ok(())
    })?;
    copies.join_copies()
}

#[test]
fn receiving_a_stream_type_the_clip_lacks_finds_no_format() -> Result<(), TestError> {
    serve(Some(SimulatedClipboard::new()), |exchange| {
        assert_eq!(exchange.offered()?, []);
        let receive = exchange.answer(ClipboardRequest::Receive(RECEIVE, format(IMAGE)))?;
        assert!(matches!(
            receive,
            ClipboardEvent::ReceiveStarted(RECEIVE, Err(ReceiveRefusal::NoFormat))
        ));
        Ok(())
    })
}

#[test]
fn a_newer_selection_cancels_the_drain_of_an_older_one_and_wins_the_clipboard()
-> Result<(), TestError> {
    let clipboard = SimulatedClipboard::new();
    let set_texts = clipboard.clone();
    let older_text = text_beyond_the_pipe_capacity()?;
    let (older_start, older_rest) = older_text.as_bytes().split_at(1);
    serve(Some(clipboard), |exchange| {
        assert_eq!(exchange.offered()?, []);
        let mut older = blocking_writer(sent_selection(exchange, text_formats())?)?;
        (older.write_all(older_start)).map_err(TestError::MovePipeBytes)?;
        exchange.request(ClipboardRequest::SetSelection(
            NEWER_SELECTION,
            text_formats(),
        ))?;
        let mut superseded = exchange.next(3)?.into_iter();
        let (Some(set), Some(cancelled), Some(newer), None) = (
            superseded.next(),
            superseded.next(),
            superseded.next(),
            superseded.next(),
        ) else {
            return Err(TestError::Unexpected(superseded.collect()));
        };
        assert!(matches!(
            set,
            ClipboardEvent::SelectionSet(SELECTION, Ok(()))
        ));
        assert!(matches!(
            cancelled,
            ClipboardEvent::SourceCancelled(SELECTION)
        ));
        send(sent_pipe(newer, NEWER_SELECTION)?, b"newer")?;
        let set = exchange.next(2)?;
        assert!(matches!(
            set.as_slice(),
            [
                ClipboardEvent::SelectionSet(NEWER_SELECTION, Ok(())),
                ClipboardEvent::SourceCancelled(NEWER_SELECTION)
            ]
        ));
        assert_eq!(
            write_after_the_reader_left(&mut older, older_rest),
            Err(io::ErrorKind::BrokenPipe)
        );
        Ok(())
    })?;
    assert_eq!(set_texts.set_texts(), ["newer"]);
    Ok(())
}

#[test]
fn attaching_a_second_clipboard_replaces_the_first() -> Result<(), TestError> {
    let first = SimulatedClipboard::new();
    let second = SimulatedClipboard::new().offering(ClipOffer {
        text: false,
        stream_types: vec![IMAGE.to_owned()],
    });
    let (first_texts, second_texts) = (first.clone(), second.clone());
    serve(Some(first), |exchange| {
        assert_eq!(exchange.offered()?, []);
        exchange.host.attach_clipboard(second);
        assert_eq!(exchange.offered()?, [format(IMAGE)]);
        send(sent_selection(exchange, text_formats())?, b"second")?;
        let set = exchange.next(2)?;
        assert!(matches!(
            set.as_slice(),
            [
                ClipboardEvent::SelectionSet(SELECTION, Ok(())),
                ClipboardEvent::SourceCancelled(SELECTION)
            ]
        ));
        Ok(())
    })?;
    assert_eq!(first_texts.set_texts(), Vec::<String>::new());
    assert_eq!(second_texts.set_texts(), ["second"]);
    Ok(())
}

#[test]
fn a_selection_still_arriving_when_the_host_ends_has_its_pipe_closed() -> Result<(), TestError> {
    let clipboard = SimulatedClipboard::new();
    let set_texts = clipboard.clone();
    let text = text_beyond_the_pipe_capacity()?;
    let mut writer = serve(Some(clipboard), |exchange| {
        assert_eq!(exchange.offered()?, []);
        let mut writer = blocking_writer(sent_selection(exchange, text_formats())?)?;
        (writer.write_all(b"part")).map_err(TestError::MovePipeBytes)?;
        Ok(writer)
    })?;
    assert_eq!(
        write_after_the_reader_left(&mut writer, text.as_bytes()),
        Err(io::ErrorKind::BrokenPipe)
    );
    assert_eq!(set_texts.set_texts(), Vec::<String>::new());
    Ok(())
}
