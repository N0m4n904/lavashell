// SPDX-License-Identifier: GPL-3.0-only
use super::{Connection, OutgoingHostMessage};
use crate::host::ConnectError;
use crate::host::arrival::Arrival;
use lavashell_actor::{Closed, Receiver, mailbox};
use lavashell_core::geometry::{NonNegativeInsets, NonNegativeSize, Point, Size};
use lavashell_core::platform::{ColorScheme, LayoutDirection, ScrollPhysics};
use lavashell_core::preferences::{ContrastPreference, MotionPreference, TextScaling};
use lavashell_core::units::{Density, Dp, NumberError};
use lavashell_core::view::InputEvent;
use lavashell_hosting_protocol::{
    AttachedInput, AttachedOutput, AttachmentIndex, ForwardedInput, FrameReader, FrameWriter,
    GuestHello, GuestList, GuestMessage, GuestToHost, GuestViewport, HandshakeError, HelloReader,
    HostFacts, HostMessage, HostToGuest, InputSequence, ListPull, Present, PresentTiming,
    SendProgress, SocketReadError, SocketReader, SocketSendError, SocketWriteError, SocketWriter,
    SurfaceId,
};
use rustix::net::sockopt::{
    set_socket_recv_buffer_size, set_socket_send_buffer_size, socket_recv_buffer_size,
    socket_send_buffer_size,
};
use std::io::{self, Write};
use std::num::TryFromIntError;
use std::os::fd::AsFd;
use std::os::unix::net::UnixStream;

#[derive(Debug, thiserror::Error)]
enum TestError {
    #[error("cannot set up the socket pair")]
    Socket(#[from] io::Error),
    #[error("cannot read or set the buffer size of a socket")]
    SocketBuffer(#[from] rustix::io::Errno),
    #[error("cannot start the connection")]
    Connect(#[from] ConnectError),
    #[error("the connection is closed")]
    Closed(#[from] Closed),
    #[error("cannot send the hello of the guest")]
    SendHello(#[from] SocketSendError),
    #[error("the handshake failed")]
    Handshake(#[from] HandshakeError),
    #[error("cannot read what the host sent")]
    Read(#[from] SocketReadError),
    #[error("cannot write to the host")]
    Write(#[from] SocketWriteError),
    #[error("the socket buffers hold more bytes than input sequences can count")]
    BufferSize(#[from] TryFromIntError),
    #[error("invalid test viewport size")]
    Number(#[from] NumberError),
    #[error("the host closed the socket before sending every message")]
    EndedEarly,
}

fn pull(list: GuestList, count: u32) -> HostMessage {
    HostMessage::Pull(ListPull { list, count })
}

fn forwarded_move(sequence: u64) -> HostMessage {
    HostMessage::Input(ForwardedInput {
        sequence: InputSequence(sequence),
        event: InputEvent::Move(Point::default()),
    })
}

fn detaches(arrivals: &Receiver<Arrival>) -> usize {
    arrivals.take_arrived().map_or(0, |arrived| {
        (arrived.iter())
            .filter(|arrival| matches!(arrival, Arrival::Detached(_)))
            .count()
    })
}

#[test]
fn dropping_a_connection_right_after_a_send_ends_its_thread_while_the_guest_stays_silent()
-> Result<(), TestError> {
    let (host_end, silent_guest) = UnixStream::pair()?;
    let (arriving, arrivals) = mailbox();
    let connection = Connection::start(host_end, arriving)?;
    connection.send_outgoing(OutgoingHostMessage::Plain(pull(GuestList::Scene, 1)))?;
    drop(connection);
    assert_eq!(detaches(&arrivals), 0);
    drop(silent_guest);
    Ok(())
}

#[test]
fn messages_to_a_guest_that_stops_reading_wait_in_the_host_and_arrive_in_order()
-> Result<(), TestError> {
    let (host_end, guest_end) = UnixStream::pair()?;
    set_socket_send_buffer_size(&host_end, usize::MIN)?;
    set_socket_recv_buffer_size(&guest_end, usize::MIN)?;
    let unread_bytes = socket_send_buffer_size(&host_end)? + socket_recv_buffer_size(&guest_end)?;
    let (arriving, arrivals) = mailbox();
    let connection = Connection::start(host_end, arriving)?;
    let mut output = AttachedOutput::new(guest_end.try_clone()?);
    GuestHello::CURRENT.write_to(&mut FrameWriter::new(&mut output))?;
    assert_eq!(output.send()?, SendProgress::AllSent);
    let input = AttachedInput::<HostToGuest>::new(guest_end.try_clone()?);
    let mut hello = HelloReader::new(FrameReader::new(input));
    let agreed = hello.read_host_answer(GuestHello::CURRENT)?;
    let sequences = 0..u64::try_from(unread_bytes)?;
    for sequence in sequences.clone() {
        connection.send_outgoing(OutgoingHostMessage::Plain(forwarded_move(sequence)))?;
    }

    let mut reader = SocketReader::new(hello.into_frames(), agreed);
    let mut read = || -> Result<HostMessage, TestError> {
        Ok(reader.read()?.ok_or(TestError::EndedEarly)?.read)
    };
    assert_eq!(read()?, pull(GuestList::Scene, u32::MAX));
    for sequence in sequences {
        assert_eq!(read()?, forwarded_move(sequence));
    }
    drop(connection);
    assert_eq!(detaches(&arrivals), 0);
    Ok(())
}

#[test]
fn connection_waits_for_unready_present_fence_releases_superseded_and_delivers_on_signal()
-> Result<(), TestError> {
    let (host_end, guest_end) = UnixStream::pair()?;
    let (arriving, arrivals) = mailbox();
    let connection = Connection::start(host_end, arriving)?;
    let mut output = AttachedOutput::new(guest_end.try_clone()?);
    GuestHello::CURRENT.write_to(&mut FrameWriter::new(&mut output))?;
    assert_eq!(output.send()?, SendProgress::AllSent);
    let input = AttachedInput::<HostToGuest>::new(guest_end.try_clone()?);
    let mut hello = HelloReader::new(FrameReader::new(input));
    let agreed = hello.read_host_answer(GuestHello::CURRENT)?;
    let mut reader = SocketReader::new(hello.into_frames(), agreed);
    let mut writer = SocketWriter::<GuestToHost>::new(FrameWriter::new(output), agreed);
    assert_eq!(
        reader.read()?.ok_or(TestError::EndedEarly)?.read,
        pull(GuestList::Scene, u32::MAX)
    );

    let (first_fence_read, first_fence_write) = UnixStream::pair()?;
    let (second_fence_read, mut second_fence_write) = UnixStream::pair()?;
    let surface = SurfaceId(12);
    let first = Present {
        surface,
        buffer: 0,
        ready: Some(AttachmentIndex(0)),
        timing: PresentTiming::Now,
    };
    let second = Present {
        surface,
        buffer: 1,
        ready: Some(AttachmentIndex(1)),
        timing: PresentTiming::Now,
    };
    assert_eq!(
        writer.write_message(GuestMessage::Present(first), &[first_fence_read.as_fd()])?,
        SendProgress::AllSent
    );
    assert_eq!(
        writer.write_message(GuestMessage::Present(second), &[second_fence_read.as_fd()])?,
        SendProgress::AllSent
    );

    let released = reader.read()?.ok_or(TestError::EndedEarly)?;
    assert!(matches!(
        released.read,
        HostMessage::Released(release)
            if release.surface == surface && release.buffer == 0 && release.after.is_some()
    ));
    assert_eq!(released.attachments.len(), 1);
    assert!(arrivals.take_arrived()?.is_empty());

    second_fence_write.write_all(&[1])?;
    let mut arrived = arrivals.take()?;
    assert_eq!(arrived.len(), 1);
    assert!(matches!(arrived.pop(), Some(Arrival::Present(present)) if present == second));

    drop((first_fence_write, second_fence_write, connection));
    Ok(())
}

fn viewport_of_width(width: f64) -> Result<HostMessage, NumberError> {
    Ok(HostMessage::Viewport(GuestViewport {
        size: NonNegativeSize::try_new(Size::new(Dp::new(width), Dp::new(240.0)))?,
        density: Density::ONE,
        insets: NonNegativeInsets::default(),
    }))
}

fn facts_in(color_scheme: ColorScheme) -> HostMessage {
    HostMessage::Facts(HostFacts {
        color_scheme,
        motion: MotionPreference::Reduced,
        text_scaling: TextScaling::default(),
        layout_direction: LayoutDirection::LeftToRight,
        scroll_physics: ScrollPhysics::AOSP_DEFAULT,
        contrast: ContrastPreference::NoPreference,
        reduced_transparency: false,
    })
}

#[test]
fn queued_viewport_and_facts_coalesce_while_input_appends() -> Result<(), TestError> {
    let (sender, receiver) = mailbox::<OutgoingHostMessage>();
    sender.deliver(OutgoingHostMessage::Plain(viewport_of_width(100.0)?))?;
    sender.deliver(OutgoingHostMessage::Plain(viewport_of_width(200.0)?))?;
    sender.deliver(OutgoingHostMessage::Plain(facts_in(ColorScheme::Light)))?;
    sender.deliver(OutgoingHostMessage::Plain(facts_in(ColorScheme::Dark)))?;
    sender.deliver(OutgoingHostMessage::Plain(forwarded_move(1)))?;
    sender.deliver(OutgoingHostMessage::Plain(forwarded_move(2)))?;

    let arrived: Vec<HostMessage> = receiver
        .take_arrived()?
        .into_iter()
        .map(|outgoing| match outgoing {
            OutgoingHostMessage::Plain(message) => Ok(message),
            OutgoingHostMessage::HandedBuffers { .. } | OutgoingHostMessage::Released { .. } => {
                Err(TestError::EndedEarly)
            }
        })
        .collect::<Result<_, _>>()?;
    assert_eq!(
        arrived,
        vec![
            viewport_of_width(200.0)?,
            facts_in(ColorScheme::Dark),
            forwarded_move(1),
            forwarded_move(2),
        ]
    );
    Ok(())
}
