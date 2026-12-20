// SPDX-License-Identifier: GPL-3.0-only
use crate::output_records::OutputRecords;
use crate::session_lock::{self, ActiveLock, LockConfiguration, LockStep};
use lavashell_core::output::MonitorInfo;
use lavashell_core::platform::PlatformFacts;
use lavashell_core::surface::SurfaceId;
use lavashell_core::view::View;
use lavashell_platform::{HostFacts, OutputEvent, OutputId, SessionLockEvent};
use std::collections::BTreeMap;
use std::time::Duration;

pub(super) struct Outputs {
    host: HostFacts,
    records: OutputRecords,
    presented_refreshes: BTreeMap<SurfaceId, Duration>,
    session_lock: Option<ActiveLock>,
}

impl Outputs {
    pub(super) fn new(host: HostFacts) -> Self {
        Self {
            host,
            records: OutputRecords::default(),
            presented_refreshes: BTreeMap::new(),
            session_lock: None,
        }
    }

    pub(super) fn handle(&mut self, event: OutputEvent) {
        self.records.handle(event);
    }

    pub(super) fn record_presented_refresh(&mut self, surface: SurfaceId, refresh: Duration) {
        if !refresh.is_zero() {
            self.presented_refreshes.extend([(surface, refresh)]);
        }
    }

    pub(super) fn forget_surface(&mut self, surface: SurfaceId) {
        self.records.forget(surface);
        self.presented_refreshes.retain(|kept, _| *kept != surface);
    }

    pub(super) fn forget_lock_surface(&mut self, surface: SurfaceId) {
        if let Some(lock) = &mut self.session_lock {
            lock.forget_surface(surface);
        }
    }

    pub(super) fn info(&self, output: OutputId) -> Option<MonitorInfo> {
        self.records.info(output).cloned()
    }

    pub(super) fn reports_presentation(&self) -> bool {
        self.host.reports_presentation
    }

    pub(super) fn shortest_refresh(&self, surface: SurfaceId) -> Option<Duration> {
        self.records.refreshes(surface).min()
    }

    pub(super) fn shortest_refresh_any(&self) -> Option<Duration> {
        let outputs = self.records.shortest_refresh_any();
        let presented = self.presented_refreshes.values().copied().min();
        outputs.into_iter().chain(presented).min()
    }

    pub(super) fn keeps_run_going(&self) -> bool {
        self.session_lock.is_some()
    }

    pub(super) fn remove_lock_surface(&mut self, output: OutputId) -> Option<SurfaceId> {
        (self.session_lock.as_mut()).and_then(|lock| lock.remove_output(output))
    }

    pub(super) fn start_lock(
        &mut self,
        configuration: LockConfiguration,
    ) -> Result<Vec<OutputId>, session_lock::Error> {
        let lock = ActiveLock::start(configuration, &self.host.outputs)?;
        self.session_lock = Some(lock);
        Ok(self.host.outputs.clone())
    }

    pub(super) fn lock_view_for(
        &mut self,
        output: OutputId,
        platform: &PlatformFacts,
    ) -> Option<View> {
        let monitor = self.records.info(output).cloned();
        (self.session_lock.as_mut()).and_then(|lock| lock.view_for(output, monitor, platform))
    }

    pub(super) fn update_lock_monitor(&self, output: OutputId) {
        if let (Some(lock), Some(monitor)) = (&self.session_lock, self.records.info(output)) {
            lock.update_monitor(output, monitor.clone());
        }
    }

    pub(super) fn lock_surface_opened(&mut self, output: OutputId, surface: SurfaceId) {
        if let Some(lock) = &mut self.session_lock {
            lock.opened(output, surface);
        }
    }

    pub(super) fn handle_lock(&mut self, event: SessionLockEvent) {
        if let Some(lock) = &mut self.session_lock {
            lock.handle(event);
        }
    }

    pub(super) fn lock_step(&mut self) -> Option<Result<LockStep, session_lock::Error>> {
        self.session_lock.as_mut().map(ActiveLock::step)
    }

    pub(super) fn release_lock(&mut self) {
        self.session_lock = None;
    }
}
