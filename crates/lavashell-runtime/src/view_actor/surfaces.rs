// SPDX-License-Identifier: GPL-3.0-only
use super::ViewActor;
use super::open_surfaces::Opening;
use super::panels::{OPENING_LENGTH, opening_size};
use crate::layers::Layer;
use crate::panels::Panel;
use crate::scheduler::SchedulerInput;
use crate::session_lock::LockStep;
use crate::view_actor::{Stopped, ViewError};
use crate::window::Window;
use lavashell_actor::Closed;
use lavashell_core::geometry::Size;
use lavashell_core::output::OutputRequest;
use lavashell_core::surface::SurfaceId;
use lavashell_core::view::View;
use lavashell_platform::{
    CreateRefusal, OutputId, PanelRole, PlatformRequest, RenderedPlatform, Role,
    SessionLockRequest, SurfaceAppearance, SurfaceRequest, SurfaceSpec,
};

impl<P: RenderedPlatform> ViewActor<P> {
    pub(super) fn open_window(
        &mut self,
        window: Window,
        mut view: View,
    ) -> Result<SurfaceId, ViewError> {
        self.provide_locals_and_clock(&view);
        let spec = window.spec(&mut view, &mut self.shaper.opening())?;
        let opening = Opening {
            shape: window.shape,
            background_blur: window.background_blur,
            accessible_name: Some(window.title),
            composition_order: 0,
        };
        self.open_surface(spec, view, opening)
    }

    pub(super) fn open_layer(
        &mut self,
        layer: &Layer,
        output: Option<OutputId>,
    ) -> Result<SurfaceId, ViewError> {
        let mut view = layer.view(self.platform.clone());
        self.provide_locals_and_clock(&view);
        let options = layer.surface().clone();
        let panel = Panel::new(options.panel, &mut view, &mut self.shaper.opening())?;
        let geometry = panel.geometry();
        let spec = SurfaceSpec {
            size: opening_size(geometry),
            appearance: SurfaceAppearance {
                transparent: true,
                output: options.output,
                hdr_metadata: options.hdr_metadata,
                background_blur: options.background_blur.is_some(),
            },
            role: Role::Panel(PanelRole {
                output,
                level: options.level,
                namespace: options.namespace.clone(),
                geometry,
                keyboard: panel.keyboard_mode(),
            }),
        };
        let opening = Opening {
            shape: options.shape,
            background_blur: options.background_blur,
            accessible_name: Some(options.namespace),
            composition_order: options.composition_order,
        };
        let id = self.open_surface(spec, view, opening)?;
        (self.surfaces).add_panel(
            id,
            panel,
            options.focus_grab,
            options.admitted_to_focus_grab,
        )?;
        Ok(id)
    }

    pub(super) fn open_lock_surface(&mut self, output: OutputId) -> Result<(), ViewError> {
        let Some(view) = self.outputs.lock_view_for(output, &self.platform) else {
            return Ok(());
        };
        self.provide_locals_and_clock(&view);
        let spec = SurfaceSpec {
            size: Size::new(OPENING_LENGTH, OPENING_LENGTH),
            appearance: SurfaceAppearance {
                transparent: false,
                output: OutputRequest::default(),
                hdr_metadata: None,
                background_blur: false,
            },
            role: Role::Lock { output },
        };
        let opening = Opening {
            shape: None,
            background_blur: None,
            accessible_name: None,
            composition_order: 0,
        };
        let surface = self.open_surface(spec, view, opening)?;
        self.outputs.lock_surface_opened(output, surface);
        Ok(())
    }

    fn provide_locals_and_clock(&self, view: &View) {
        self.surfaces.records().provide_locals(view);
        let clock = self.clock.clone();
        view.motion().time_source(move || clock.now());
    }

    fn open_surface(
        &mut self,
        spec: SurfaceSpec,
        view: View,
        opening: Opening,
    ) -> Result<SurfaceId, ViewError> {
        let id = self.surfaces.open(view, spec.size, opening)?;
        self.shaper.opened(id);
        self.action_queue.open_surface(id);
        self.schedule(SchedulerInput::Opened(id));
        self.request(PlatformRequest::Surface(SurfaceRequest::Create {
            surface: id,
            spec: Box::new(spec),
        }))?;
        Ok(id)
    }

    pub(super) fn close_surface(&mut self, surface: SurfaceId) -> Result<(), ViewError> {
        match self.surfaces.close(surface) {
            Some(destroy) => self.execute_surface_request(destroy),
            None => Ok(()),
        }
    }

    pub(super) fn execute_surface_requests(&mut self) -> Result<(), ViewError> {
        (self.surfaces.take_requests())
            .into_iter()
            .try_for_each(|request| self.execute_surface_request(request))
    }

    pub(super) fn execute_surface_request(
        &mut self,
        request: SurfaceRequest,
    ) -> Result<(), ViewError> {
        match request {
            SurfaceRequest::Destroy(id) => self.forget_surface(id)?,
            SurfaceRequest::DetachWindow(id) => self.forget_window(id),
            SurfaceRequest::Create { .. } | SurfaceRequest::Release(_) => {}
        }
        self.request(PlatformRequest::Surface(request))
    }

    fn forget_surface(&mut self, id: SurfaceId) -> Result<(), ViewError> {
        drop(self.built.remove(&id));
        self.schedule(SchedulerInput::Closed(id));
        self.forget_window_state(id);
        self.transfers
            .forget_surface(id, self.surfaces.records_mut());
        if let Some(request) = self.surfaces.forget(id) {
            self.request(PlatformRequest::FocusGrab(request))?;
        }
        self.outputs.forget_lock_surface(id);
        self.layers.forget_surface(id);
        self.keyed_windows.forget_surface(id);
        self.action_queue.forget_surface(id);
        self.shaper.forget_surface(id);
        Ok(())
    }

    pub(super) fn forget_refused_surface(
        &mut self,
        id: SurfaceId,
        refusal: CreateRefusal,
    ) -> Result<(), ViewError> {
        let Some(lifecycle) = self.surfaces.records().lifecycle(id) else {
            return Ok(());
        };
        log::warn!("surface {} is not created: {refusal}", id.get());
        if lifecycle.is_open() {
            self.forget_surface(id)?;
        }
        self.retire_surface(id)
    }

    pub(super) fn retire_surface(&mut self, id: SurfaceId) -> Result<(), ViewError> {
        drop(self.built.remove(&id));
        (self.actors.scene.retire(id)).map_err(|Closed| ViewError::Stopped(Stopped::Scene))?;
        self.surfaces.records_mut().retire(id);
        Ok(())
    }

    fn forget_window(&mut self, id: SurfaceId) {
        self.schedule(SchedulerInput::WindowLost(id));
        self.forget_window_state(id);
        self.surfaces.forget_window(id);
    }

    fn forget_window_state(&mut self, id: SurfaceId) {
        self.pacing.forget(id);
        self.outputs.forget_surface(id);
        self.sync_frame_work_target();
        self.input.forget_surface(id);
    }

    pub(super) fn update_lock(&mut self) -> Result<(), ViewError> {
        let Some(step) = self.outputs.lock_step() else {
            return Ok(());
        };
        match step? {
            LockStep::Running => {}
            LockStep::Unlock => {
                self.request(PlatformRequest::Lock(SessionLockRequest::Unlock))?;
                self.surfaces.close_all();
            }
            LockStep::Released => {
                self.outputs.release_lock();
                self.run_end.end();
            }
        }
        Ok(())
    }
}
