// SPDX-License-Identifier: GPL-3.0-only
use super::*;
use crate::test_error::{TestError, TestResult};
use lavashell_core::geometry::{Size, Viewport};
use lavashell_core::units::{Density, DpExt};
use lavashell_core::view::frame_into;
use lavashell_test_fixtures::{NoText, RecordedScene, WithoutFailures, issued_surface_id};
use std::cell::RefCell;

const LOCK_VIEW: &str = "the lock view of the output";

const FIRST: OutputId = OutputId(1);
const SECOND: OutputId = OutputId(2);

fn facts() -> PlatformFacts {
    lavashell_test_fixtures::facts()
}

fn configuration(handle: &SessionLock) -> LockConfiguration {
    LockConfiguration::new(handle.clone(), |_| |_: &mut Ui| {})
}

fn open(lock: &mut ActiveLock, output: OutputId, surface: SurfaceId) -> TestResult {
    let _view_is_only_checked_to_exist =
        (lock.view_for(output, None, &facts())).ok_or(TestError::Missing(LOCK_VIEW))?;
    lock.opened(output, surface);
    Ok(())
}

fn locked_on_both(handle: &SessionLock) -> TestResult<ActiveLock> {
    let mut lock = ActiveLock::start(configuration(handle), &[FIRST, SECOND])?;
    open(&mut lock, FIRST, issued_surface_id(1)?)?;
    open(&mut lock, SECOND, issued_surface_id(2)?)?;
    Ok(lock)
}

#[test]
fn release_is_scoped_to_one_attached_lifecycle() -> TestResult {
    let handle = SessionLock::new();
    handle.unlock();
    assert!(!handle.release_requested());
    handle.attach()?;
    handle.clone().unlock();
    assert!(handle.release_requested());
    handle.release();
    assert!(!handle.release_requested());
    assert!(handle.attach().is_err());
    let next = SessionLock::new();
    next.attach()?;
    next.unlock();
    assert!(next.release_requested());
    Ok(())
}

#[test]
fn a_lock_needs_an_output_and_a_fresh_handle() {
    let handle = SessionLock::new();
    let without_output = ActiveLock::start(configuration(&handle), &[]);
    assert!(matches!(without_output, Err(Error::WithoutOutput)));
    assert!(ActiveLock::start(configuration(&handle), &[FIRST]).is_ok());
    let reused = ActiveLock::start(configuration(&handle), &[FIRST]);
    assert!(matches!(reused, Err(Error::Reused)));
}

#[test]
fn each_output_gets_one_lock_surface_until_it_is_removed() -> TestResult {
    let handle = SessionLock::new();
    let mut lock = locked_on_both(&handle)?;
    assert!(lock.view_for(FIRST, None, &facts()).is_none());
    assert_eq!(lock.remove_output(FIRST), Some(issued_surface_id(1)?));
    assert_eq!(lock.remove_output(FIRST), None);
    open(&mut lock, FIRST, issued_surface_id(3)?)?;
    assert_eq!(lock.remove_output(FIRST), Some(issued_surface_id(3)?));
    Ok(())
}

#[test]
fn an_output_is_offered_a_view_until_its_lock_surface_opened() -> TestResult {
    let handle = SessionLock::new();
    let mut lock = ActiveLock::start(configuration(&handle), &[FIRST])?;
    assert!(lock.view_for(FIRST, None, &facts()).is_some());
    assert!(lock.view_for(FIRST, None, &facts()).is_some());
    assert_eq!(lock.remove_output(FIRST), None);
    lock.opened(FIRST, issued_surface_id(1)?);
    assert!(lock.view_for(FIRST, None, &facts()).is_none());
    Ok(())
}

#[test]
fn an_unlock_waits_for_the_lock_and_closes_every_lock_surface() -> TestResult {
    let handle = SessionLock::new();
    let mut lock = locked_on_both(&handle)?;
    handle.unlock();
    assert_eq!(lock.step()?, LockStep::Running);
    lock.handle(SessionLockEvent::Locked);
    assert_eq!(lock.step()?, LockStep::Unlock);
    assert_eq!(lock.step()?, LockStep::Running);
    assert_eq!(lock.remove_output(FIRST), None);
    assert_eq!(lock.remove_output(SECOND), None);
    Ok(())
}

#[test]
fn outputs_that_appear_during_the_unlock_get_no_lock_surface() -> TestResult {
    let handle = SessionLock::new();
    let mut lock = locked_on_both(&handle)?;
    lock.handle(SessionLockEvent::Locked);
    handle.unlock();
    assert_eq!(lock.step()?, LockStep::Unlock);
    assert!(lock.view_for(OutputId(3), None, &facts()).is_none());
    lock.handle(SessionLockEvent::UnlockConfirmed);
    assert!(lock.view_for(OutputId(3), None, &facts()).is_none());
    Ok(())
}

#[test]
fn the_confirmed_unlock_releases_the_handle() -> TestResult {
    let handle = SessionLock::new();
    let mut lock = locked_on_both(&handle)?;
    lock.handle(SessionLockEvent::UnlockConfirmed);
    assert_eq!(lock.step()?, LockStep::Running);
    lock.handle(SessionLockEvent::Locked);
    handle.unlock();
    assert_eq!(lock.step()?, LockStep::Unlock);
    assert!(handle.release_requested());
    lock.handle(SessionLockEvent::UnlockConfirmed);
    assert_eq!(lock.step()?, LockStep::Released);
    assert!(!handle.release_requested());
    Ok(())
}

#[test]
fn a_lock_ended_by_the_host_opens_no_surface_and_fails_the_next_step() -> TestResult {
    let handle = SessionLock::new();
    let mut lock = locked_on_both(&handle)?;
    lock.handle(SessionLockEvent::Locked);
    lock.handle(SessionLockEvent::Finished);
    lock.handle(SessionLockEvent::Locked);
    assert!(lock.view_for(OutputId(3), None, &facts()).is_none());
    assert!(matches!(lock.step(), Err(Error::Ended)));
    Ok(())
}

#[test]
fn every_lock_surface_shows_a_view_composed_for_its_output() -> TestResult {
    let composed = Rc::new(Cell::new(0));
    let counted = composed.clone();
    let configuration = LockConfiguration::new(SessionLock::new(), move |_| {
        let counted = counted.clone();
        move |_: &mut Ui| counted.set(counted.get() + 1)
    });
    let mut lock = ActiveLock::start(configuration, &[FIRST, SECOND])?;
    let mut views = Vec::new();
    for (output, id) in [(FIRST, 1), (SECOND, 2)] {
        let view = (lock.view_for(output, None, &facts())).ok_or(TestError::Missing(LOCK_VIEW))?;
        views.push(view);
        lock.opened(output, issued_surface_id(id)?);
    }
    let viewport = Viewport::new(Size::new(100.dp(), 50.dp()), Density::ONE);
    for view in &mut views {
        (frame_into(view, viewport, &mut NoText, &mut RecordedScene::default()))
            .without_failures()?;
    }
    assert_eq!(composed.get(), 2);
    Ok(())
}

#[test]
fn a_lock_view_reads_the_facts_it_is_built_with() -> TestResult {
    let mut lock = ActiveLock::start(configuration(&SessionLock::new()), &[FIRST])?;
    let view = (lock.view_for(FIRST, None, &PlatformFacts::default()))
        .ok_or(TestError::Missing(LOCK_VIEW))?;
    assert_eq!(view.platform(), PlatformFacts::default());
    Ok(())
}

fn monitor(name: &str) -> MonitorInfo {
    MonitorInfo {
        name: Some(name.to_owned()),
        description: None,
        size: Size::new(1920.dp(), 1080.dp()),
        physical_size: None,
    }
}

fn recording(seen: &Rc<RefCell<Vec<State<Option<MonitorInfo>>>>>) -> LockConfiguration {
    let recorded = seen.clone();
    LockConfiguration::new(SessionLock::new(), move |monitor| {
        recorded.borrow_mut().push(monitor);
        |_: &mut Ui| {}
    })
}

#[test]
fn a_lock_view_starts_with_what_is_known_of_its_monitor() -> TestResult {
    let seen = Rc::new(RefCell::new(Vec::new()));
    let mut lock = ActiveLock::start(recording(&seen), &[FIRST, SECOND])?;
    let _known_view = lock.view_for(FIRST, Some(monitor("DP-1")), &facts());
    let _unknown_view = lock.view_for(SECOND, None, &facts());
    let names: Vec<_> = (seen.borrow().iter())
        .map(|shown| shown.peek_with(|monitor| monitor.as_ref().and_then(|m| m.name.clone())))
        .collect();
    assert_eq!(names, [Some("DP-1".to_owned()), None]);
    Ok(())
}

#[test]
fn a_lock_view_follows_its_monitor_until_the_output_is_removed() -> TestResult {
    let seen = Rc::new(RefCell::new(Vec::new()));
    let mut lock = ActiveLock::start(recording(&seen), &[FIRST])?;
    let _view = lock.view_for(FIRST, None, &facts());
    let shown = seen
        .borrow()
        .first()
        .cloned()
        .ok_or(TestError::Missing(LOCK_VIEW))?;
    lock.update_monitor(FIRST, monitor("DP-1"));
    assert_eq!(shown.peek(), Some(monitor("DP-1")));
    let _no_surface_opened_yet = lock.remove_output(FIRST);
    lock.update_monitor(FIRST, monitor("DP-2"));
    assert_eq!(shown.peek(), Some(monitor("DP-1")));
    Ok(())
}
