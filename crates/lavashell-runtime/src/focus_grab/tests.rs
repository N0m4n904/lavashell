// SPDX-License-Identifier: GPL-3.0-only
use super::*;
use crate::panels::test_error::PanelsTestError;
use crate::panels::{KeyboardPolicy, PanelContent, PanelOptions};
use crate::test_error::TestResult;
use crate::test_host::closed_hosted_views;
use crate::view_actor::ViewError;
use lavashell_core::preferences::PreferenceOverrides;
use lavashell_core::prelude::Modifier;
use lavashell_core::reactive::State;
use lavashell_core::surface::SurfaceState;
use lavashell_core::units::{Density, DpExt};
use lavashell_core::view::View;
use lavashell_platform::{SurfaceEvent, SurfaceRequest};
use lavashell_test_fixtures::{NoText, issued_surface_id};
use std::cell::Cell;
use std::rc::Rc;

fn surface_size() -> Size {
    Size::new(500.dp(), 40.dp())
}

fn other_size() -> Size {
    Size::new(500.dp(), 41.dp())
}

struct Host {
    panels: PanelRecords,
    surfaces: SurfaceRecords,
    grabs: FocusGrabs,
    surface: SurfaceId,
}

impl Host {
    fn new(grab: FocusGrab) -> TestResult<Self> {
        let mut view = View::new(lavashell_test_fixtures::facts(), |ui| {
            ui.spacer(500.dp(), 40.dp(), Modifier::new());
        });
        let options = PanelOptions {
            keyboard: KeyboardPolicy::OnDemand,
            ..PanelOptions::default()
        };
        let panel = Panel::new(options, &mut view, &mut NoText)?;
        let mut surfaces =
            SurfaceRecords::new(&PreferenceOverrides::default(), closed_hosted_views());
        let surface = surfaces
            .open(view, surface_size(), Density::ONE, None)
            .map_err(ViewError::from)?;
        configure(&mut surfaces, surface);
        let mut panels = PanelRecords::default();
        panels.open(surface, panel);
        let mut grabs = FocusGrabs::new(&BTreeSet::from(Capability::ALL));
        grabs.open(surface, grab).map_err(ViewError::from)?;
        Ok(Self {
            panels,
            surfaces,
            grabs,
            surface,
        })
    }

    fn show(&mut self, input: bool, size: Size) -> TestResult {
        let mut state = SurfaceState::default();
        if let Some(change) = self.panels.geometry_change(self.surface) {
            state.apply(change);
        }
        let requests =
            (self.panels.requests(self.surface, &state)).ok_or(PanelsTestError::NoPanel)?;
        self.panels
            .shown(self.surface, PanelContent { size, input }, requests);
        Ok(())
    }

    fn update(&mut self) -> Vec<FocusGrabRequest> {
        self.grabs.update(&self.panels, &self.surfaces)
    }

    fn clear(&mut self) {
        self.grabs.handle(FocusGrabEvent::Cleared(self.surface));
    }

    fn open_admitted(&mut self, grab: FocusGrab) -> TestResult<SurfaceId> {
        let view = View::new(lavashell_test_fixtures::facts(), |ui| {
            ui.spacer(500.dp(), 32.dp(), Modifier::new());
        });
        let admitted = (self.surfaces)
            .open(view, surface_size(), Density::ONE, None)
            .map_err(ViewError::from)?;
        self.grabs.admit(admitted, grab);
        Ok(admitted)
    }

    fn admit(&self, admitted: SurfaceId) -> FocusGrabRequest {
        FocusGrabRequest::Admit {
            grabbing: self.surface,
            admitted,
        }
    }

    fn acquire(&self) -> FocusGrabRequest {
        FocusGrabRequest::Acquire(self.surface)
    }

    fn release(&self) -> FocusGrabRequest {
        FocusGrabRequest::Release(self.surface)
    }
}

fn configure(surfaces: &mut SurfaceRecords, surface: SurfaceId) {
    let configure = SurfaceEvent::Configured {
        width: None,
        height: None,
        token: None,
        window: None,
    };
    assert_eq!(surfaces.handle(surface, &configure), None);
}

fn grab(active: &State<bool>) -> FocusGrab {
    let active = active.clone();
    FocusGrab::new(move || active.get(), || {})
}

#[test]
fn a_grab_starts_once_the_shown_content_accepts_input_and_fits_the_surface() -> TestResult {
    let mut host = Host::new(grab(&State::new(true)))?;
    assert_eq!(host.update(), []);
    host.show(false, surface_size())?;
    assert_eq!(host.update(), []);
    host.show(true, other_size())?;
    assert_eq!(host.update(), []);
    host.show(true, surface_size())?;
    assert_eq!(host.update(), [host.acquire()]);
    assert_eq!(host.update(), []);
    Ok(())
}

#[test]
fn a_started_grab_ends_with_the_input_of_the_content_or_the_activity_of_the_panel() -> TestResult {
    let active = State::new(true);
    let mut host = Host::new(grab(&active))?;
    host.show(true, surface_size())?;
    assert_eq!(host.update(), [host.acquire()]);
    host.show(true, other_size())?;
    assert_eq!(host.update(), []);
    host.show(false, surface_size())?;
    assert_eq!(host.update(), [host.release()]);
    assert_eq!(host.update(), []);
    host.show(true, surface_size())?;
    assert_eq!(host.update(), [host.acquire()]);
    active.set(false);
    assert_eq!(host.update(), [host.release()]);
    assert_eq!(host.update(), []);
    Ok(())
}

#[test]
fn a_cleared_grab_of_an_active_panel_waits_for_the_panel_to_become_inactive() -> TestResult {
    let active = State::new(true);
    let mut host = Host::new(grab(&active))?;
    host.show(true, surface_size())?;
    assert_eq!(host.update(), [host.acquire()]);
    host.clear();
    assert_eq!(host.update(), []);
    host.show(true, surface_size())?;
    assert_eq!(host.update(), []);
    active.set(false);
    assert_eq!(host.update(), []);
    active.set(true);
    assert_eq!(host.update(), [host.acquire()]);
    Ok(())
}

#[test]
fn the_cleared_callback_can_make_the_panel_inactive_before_the_state_is_read() -> TestResult {
    let active = State::new(true);
    let closed = active.clone();
    let observed = active.clone();
    let grab = FocusGrab::new(move || observed.get(), move || closed.set(false));
    let mut host = Host::new(grab)?;
    host.show(true, surface_size())?;
    assert_eq!(host.update(), [host.acquire()]);
    host.clear();
    assert!(!active.get());
    active.set(true);
    assert_eq!(host.update(), [host.acquire()]);
    Ok(())
}

#[test]
fn a_clear_without_a_started_grab_does_not_run_the_cleared_callback() -> TestResult {
    let cleared = Rc::new(Cell::new(0_u32));
    let counted = cleared.clone();
    let grab = FocusGrab::new(|| true, move || counted.set(counted.get() + 1));
    let mut host = Host::new(grab)?;
    host.clear();
    assert_eq!(cleared.get(), 0);
    host.show(true, surface_size())?;
    assert_eq!(host.update(), [host.acquire()]);
    host.clear();
    host.clear();
    assert_eq!(cleared.get(), 1);
    Ok(())
}

#[test]
fn a_grab_makes_no_request_once_its_surface_closed() -> TestResult {
    let mut host = Host::new(grab(&State::new(true)))?;
    host.show(true, surface_size())?;
    assert_eq!(host.update(), [host.acquire()]);
    let closed = host.surfaces.handle(host.surface, &SurfaceEvent::Closed);
    assert_eq!(closed, Some(SurfaceRequest::Destroy(host.surface)));
    host.show(false, surface_size())?;
    assert_eq!(host.update(), []);
    Ok(())
}

#[test]
fn a_forgotten_grab_requests_its_release_only_when_it_was_started() -> TestResult {
    let cleared = Rc::new(Cell::new(0_u32));
    let counted = cleared.clone();
    let grab = FocusGrab::new(|| true, move || counted.set(counted.get() + 1));
    let mut host = Host::new(grab.clone())?;
    assert_eq!(host.grabs.forget(host.surface), None);
    host.grabs
        .open(host.surface, grab)
        .map_err(ViewError::from)?;
    host.show(true, surface_size())?;
    assert_eq!(host.update(), [host.acquire()]);
    assert_eq!(host.grabs.forget(host.surface), Some(host.release()));
    host.clear();
    assert_eq!(cleared.get(), 0);
    host.show(false, surface_size())?;
    assert_eq!(host.update(), []);
    Ok(())
}

#[test]
fn a_grab_does_not_open_on_a_platform_without_focus_grabs() -> TestResult {
    let surface = issued_surface_id(0)?;
    let mut grabs = FocusGrabs::new(&BTreeSet::new());
    let opened = grabs.open(surface, FocusGrab::new(|| true, || {}));
    assert!(matches!(opened, Err(Error::Unsupported(unsupported)) if unsupported == surface));
    Ok(())
}

#[test]
fn a_configured_admitted_surface_joins_every_start_of_its_grab() -> TestResult {
    let active = State::new(true);
    let grab = grab(&active);
    let mut host = Host::new(grab.clone())?;
    let admitted = host.open_admitted(grab)?;
    assert_eq!(host.update(), []);
    host.show(true, surface_size())?;
    assert_eq!(host.update(), [host.acquire()]);
    configure(&mut host.surfaces, admitted);
    assert_eq!(host.update(), [host.admit(admitted)]);
    assert_eq!(host.update(), []);
    host.clear();
    active.set(false);
    assert_eq!(host.update(), []);
    active.set(true);
    assert_eq!(host.update(), [host.acquire(), host.admit(admitted)]);
    Ok(())
}

#[test]
fn a_surface_admitted_to_another_grab_stays_outside() -> TestResult {
    let active = State::new(true);
    let mut host = Host::new(grab(&active))?;
    let outside = host.open_admitted(grab(&active))?;
    configure(&mut host.surfaces, outside);
    host.show(true, surface_size())?;
    assert_eq!(host.update(), [host.acquire()]);
    Ok(())
}

#[test]
fn a_forgotten_admitted_surface_is_not_admitted_again() -> TestResult {
    let active = State::new(true);
    let grab = grab(&active);
    let mut host = Host::new(grab.clone())?;
    let admitted = host.open_admitted(grab)?;
    configure(&mut host.surfaces, admitted);
    host.show(true, surface_size())?;
    assert_eq!(host.update(), [host.acquire(), host.admit(admitted)]);
    assert_eq!(host.grabs.forget(admitted), None);
    active.set(false);
    assert_eq!(host.update(), [host.release()]);
    active.set(true);
    assert_eq!(host.update(), [host.acquire()]);
    Ok(())
}
