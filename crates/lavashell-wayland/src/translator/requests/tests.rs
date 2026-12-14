// SPDX-License-Identifier: GPL-3.0-only
use super::*;
use crate::LayerError;
use crate::WindowError;
use crate::test_error::TestError;
use lavashell_actor::mailbox;
use lavashell_core::surface::SurfaceId;
use lavashell_platform::SurfaceRequest;
use lavashell_test_fixtures::issued_surface_id;
use sctk::reexports::calloop::EventLoop;
use sctk::reexports::calloop::ping::{PingSource, make_ping};
use std::os::unix::net::UnixStream;
use std::time::Duration;

fn release(surface: SurfaceId) -> PlatformRequest {
    PlatformRequest::Surface(SurfaceRequest::Release(surface))
}

fn take(
    requests: &Receiver<PlatformRequest>,
    wake: &Ping,
    failing: Option<SurfaceId>,
) -> (Vec<SurfaceId>, Option<Result<(), Error>>) {
    let mut released = Vec::new();
    let end = execute_arrived(requests, wake, |request| {
        let PlatformRequest::Surface(SurfaceRequest::Release(surface)) = request else {
            return Ok(());
        };
        if failing == Some(surface) {
            return Err(Error::from(WindowError::NoXdgShell));
        }
        released.push(surface);
        Ok(())
    });
    (released, end)
}

fn counting_loop(
    arrivals: PingSource,
) -> Result<(EventLoop<'static, usize>, RegistrationToken), TestError> {
    let event_loop = EventLoop::try_new()?;
    let source =
        (event_loop.handle()).insert_source(arrivals, |(), (), wakes: &mut usize| *wakes += 1)?;
    Ok((event_loop, source))
}

#[test]
fn the_requests_run_in_order_and_serving_ends_once_every_sender_is_gone() -> Result<(), TestError> {
    let first = issued_surface_id(1)?;
    let second = issued_surface_id(2)?;
    let (sender, receiver) = mailbox();
    let (wake, _arrivals) = make_ping()
        .map_err(RequestsError::CreateRequestWake)
        .map_err(Error::from)?;
    sender.deliver(release(first))?;
    sender.deliver(release(second))?;
    drop(sender);
    let (released, end) = take(&receiver, &wake, None);
    assert_eq!(released, [first, second]);
    assert!(end.is_none());
    let (released, end) = take(&receiver, &wake, None);
    assert_eq!(released, []);
    assert!(matches!(end, Some(Ok(()))));
    Ok(())
}

#[test]
fn a_failed_request_ends_serving_before_the_requests_after_it() -> Result<(), TestError> {
    let first = issued_surface_id(1)?;
    let second = issued_surface_id(2)?;
    let (sender, receiver) = mailbox();
    let (wake, _arrivals) = make_ping()
        .map_err(RequestsError::CreateRequestWake)
        .map_err(Error::from)?;
    sender.deliver(release(first))?;
    sender.deliver(release(second))?;
    let (released, end) = take(&receiver, &wake, Some(first));
    assert_eq!(released, []);
    assert!(matches!(
        end,
        Some(Err(Error::Window(WindowError::NoXdgShell)))
    ));
    Ok(())
}

#[test]
fn a_take_that_found_requests_wakes_the_next_take() -> Result<(), TestError> {
    let first = issued_surface_id(1)?;
    let (wake, arrivals) = make_ping()
        .map_err(RequestsError::CreateRequestWake)
        .map_err(Error::from)?;
    let (mut event_loop, _source) = counting_loop(arrivals)?;
    let (sender, receiver) = mailbox();
    sender.deliver(release(first))?;
    let mut wakes = 0;
    let _taken_events_are_not_checked = take(&receiver, &wake, None);
    event_loop.dispatch(Duration::ZERO, &mut wakes)?;
    assert_eq!(wakes, 1);
    let _found_nothing = take(&receiver, &wake, None);
    event_loop.dispatch(Duration::ZERO, &mut wakes)?;
    assert_eq!(wakes, 1);
    Ok(())
}

#[test]
fn a_closed_intake_takes_no_request_until_it_opens() -> Result<(), TestError> {
    let (wake, arrivals) = make_ping()
        .map_err(RequestsError::CreateRequestWake)
        .map_err(Error::from)?;
    let (mut event_loop, source) = counting_loop(arrivals)?;
    let handle = event_loop.handle();
    let (_sender, receiver) = mailbox::<PlatformRequest>();
    let mut requests = Requests::new(receiver.intake(), source);
    let (socket, _peer) = UnixStream::pair().map_err(TestError::CreateSocketPair)?;
    requests
        .close(&handle, socket.as_fd())
        .map_err(Error::from)?;
    requests
        .close(&handle, socket.as_fd())
        .map_err(Error::from)?;
    wake.ping();
    let mut wakes = 0;
    event_loop.dispatch(Duration::ZERO, &mut wakes)?;
    assert_eq!(wakes, 0);
    requests.open(&handle).map_err(Error::from)?;
    event_loop.dispatch(Duration::ZERO, &mut wakes)?;
    assert_eq!(wakes, 1);
    Ok(())
}

#[test]
fn the_first_failure_ends_serving_whatever_is_recorded_after_it() {
    let mut ending = Ending::default();
    assert!(ending.take().is_none());
    ending.record(Ok(()));
    ending.record(Err(Error::from(WindowError::NoXdgShell)));
    ending.record(Err(Error::from(LayerError::NoLayerShell)));
    ending.record(Ok(()));
    assert!(matches!(
        ending.take(),
        Some(Err(Error::Window(WindowError::NoXdgShell)))
    ));
    assert!(ending.take().is_none());
}

#[test]
fn an_end_without_a_failure_is_recorded_until_it_is_taken() {
    let mut ending = Ending::default();
    ending.record(Ok(()));
    assert!(matches!(ending.take(), Some(Ok(()))));
    assert!(ending.take().is_none());
}
