// SPDX-License-Identifier: GPL-3.0-only
use super::SurfaceExtensions;
use super::layer::{self, LayerConfigure, LayerControl, LayerRequest, PanelSync};
use super::presentation::PresentationFeedbackTarget;
use super::window_geometry::{ProtocolWindowGeometry, WindowGeometryControl};
use crate::logical::round_to_i32;
use crate::sctk;
use crate::translator::Translator;
use lavashell_core::geometry::{PixelScale, Rect};
use lavashell_core::panel::PanelGeometry;
use lavashell_core::prelude::{Density, Viewport};
use lavashell_core::surface::{SurfaceChange, SurfaceField, SurfaceId, SurfaceState};
use lavashell_platform::{CommitOutcome, FrameOutcome, PresentFrame, Role, SurfaceControl};
use sctk::reexports::client::backend::WaylandError;
use sctk::reexports::client::protocol::{wl_compositor, wl_region, wl_surface};
use sctk::reexports::client::{Connection, QueueHandle};
use sctk::reexports::protocols::ext::background_effect::v1::client::ext_background_effect_surface_v1;
use sctk::reexports::protocols::wp::presentation_time::client::wp_presentation::WpPresentation;
use sctk::reexports::protocols::wp::viewporter::client::wp_viewport::WpViewport;
use std::io;

mod error;

pub use error::ControlError;

pub(crate) struct SurfaceObjects {
    pub(super) connection: Connection,
    pub(super) wl: wl_surface::WlSurface,
    pub(super) viewport: Option<WpViewport>,
    pub(super) presentation: Option<WpPresentation>,
    pub(super) compositor: wl_compositor::WlCompositor,
    pub(super) background: Option<ext_background_effect_surface_v1::ExtBackgroundEffectSurfaceV1>,
    pub(super) role_control: RoleControl,
}

pub(crate) enum RoleControl {
    Stateless,
    Layer(LayerControl),
    Window(WindowGeometryControl),
}

impl SurfaceObjects {
    pub(crate) fn new(
        connection: Connection,
        wl: wl_surface::WlSurface,
        extensions: &SurfaceExtensions,
        presentation: Option<WpPresentation>,
        compositor: wl_compositor::WlCompositor,
        role_control: RoleControl,
    ) -> Self {
        Self {
            connection,
            wl,
            viewport: extensions.viewport.clone(),
            presentation,
            compositor,
            background: extensions.background.clone(),
            role_control,
        }
    }
}

pub(crate) fn initial_role_state(role: &Role) -> SurfaceState {
    match role {
        Role::Panel(panel) => layer::role_state(panel.geometry),
        Role::Window(_) | Role::Lock { .. } => SurfaceState::default(),
    }
}

pub struct Control {
    surface: SurfaceId,
    objects: SurfaceObjects,
    qh: QueueHandle<Translator>,
    frame_requested: bool,
    applied: SurfaceState,
    prepared: Option<PreparedFrame>,
    unpresented: Option<QueuedFrame>,
}

struct PreparedFrame {
    size: ProtocolSurfaceSize,
    buffer: BufferPlacement,
    changes: Vec<StateChange>,
    layout: Vec<StateChange>,
}

struct QueuedFrame {
    layout: Vec<StateChange>,
}

enum BufferPlacement {
    Destination(WpViewport),
    Scale(i32),
}

#[derive(Clone, Copy)]
struct ProtocolSurfaceSize {
    width: i32,
    height: i32,
}

struct StateChange {
    change: SurfaceChange,
    request: Option<StateRequest>,
}

enum StateRequest {
    InputRegion(Option<Vec<ProtocolRect>>),
    BlurRegion(Option<Vec<ProtocolRect>>),
    Layer(LayerRequest),
    WindowGeometry(ProtocolWindowGeometry),
}

struct ProtocolRect {
    x: i32,
    y: i32,
    width: i32,
    height: i32,
}

impl Control {
    pub(crate) fn new(
        surface: SurfaceId,
        objects: SurfaceObjects,
        applied: SurfaceState,
        qh: QueueHandle<Translator>,
    ) -> Self {
        Self {
            surface,
            objects,
            qh,
            frame_requested: false,
            applied,
            prepared: None,
            unpresented: None,
        }
    }

    fn layer_mut(&mut self) -> Option<&mut LayerControl> {
        match &mut self.objects.role_control {
            RoleControl::Layer(layer) => Some(layer),
            RoleControl::Stateless | RoleControl::Window(_) => None,
        }
    }

    fn changes(
        &self,
        changes: impl Iterator<Item = SurfaceChange>,
    ) -> Result<Vec<StateChange>, ControlError> {
        let unapplied: Vec<_> = changes
            .filter(|change| !self.applied.contains(change))
            .collect();
        (unapplied.into_iter())
            .map(|change| {
                let request = self.request(&change)?;
                Ok(StateChange { change, request })
            })
            .collect()
    }

    fn request(&self, change: &SurfaceChange) -> Result<Option<StateRequest>, ControlError> {
        let region = |rects: &Option<Vec<Rect>>| rects.as_deref().map(protocol_region).transpose();
        Ok(match change {
            SurfaceChange::InputRegion(rects) => Some(StateRequest::InputRegion(region(rects)?)),
            SurfaceChange::BlurRegion(rects) => Some(StateRequest::BlurRegion(region(rects)?)),
            role_change => match &self.objects.role_control {
                RoleControl::Layer(layer) => layer.request(role_change)?.map(StateRequest::Layer),
                RoleControl::Window(_) => {
                    WindowGeometryControl::request(role_change)?.map(StateRequest::WindowGeometry)
                }
                RoleControl::Stateless => None,
            },
        })
    }

    fn send(&mut self, changes: Vec<StateChange>) {
        for StateChange { change, request } in changes {
            if let Some(request) = request {
                self.send_request(request);
            }
            self.applied.apply(change);
        }
    }

    fn commit_without_buffer(&mut self, changes: Vec<StateChange>) {
        let laid_out = changes.iter().find_map(StateChange::laid_out_panel);
        self.send(changes);
        self.objects.wl.commit();
        if let Some(geometry) = laid_out {
            self.sync_panel(geometry);
        }
    }

    fn sync_panel(&self, geometry: PanelGeometry) {
        let sync = PanelSync {
            surface: self.surface,
            geometry,
        };
        let display = self.objects.connection.display();
        let _dispatched_on_done = display.sync(&self.qh, sync);
    }

    fn flush(&self) -> Result<(), ControlError> {
        match self.objects.connection.flush() {
            Err(WaylandError::Io(error)) if error.kind() == io::ErrorKind::WouldBlock => Ok(()),
            flushed => flushed.map_err(ControlError::Flush),
        }
    }

    fn send_request(&mut self, request: StateRequest) {
        match request {
            StateRequest::InputRegion(region) => {
                self.with_region(region, |region| self.objects.wl.set_input_region(region));
            }
            StateRequest::BlurRegion(region) => {
                if let Some(background) = &self.objects.background {
                    self.with_region(region, |region| background.set_blur_region(region));
                }
            }
            StateRequest::Layer(request) => {
                if let Some(layer) = self.layer_mut() {
                    layer.send(request);
                }
            }
            StateRequest::WindowGeometry(geometry) => {
                if let RoleControl::Window(window) = &self.objects.role_control {
                    window.send(geometry);
                }
            }
        }
    }

    fn place_buffer(&self, size: ProtocolSurfaceSize, buffer: BufferPlacement) {
        match buffer {
            BufferPlacement::Destination(viewport) => {
                viewport.set_destination(size.width, size.height);
            }
            BufferPlacement::Scale(scale) => self.objects.wl.set_buffer_scale(scale),
        }
    }

    fn with_region(
        &self,
        rects: Option<Vec<ProtocolRect>>,
        set: impl FnOnce(Option<&wl_region::WlRegion>),
    ) {
        let region = rects.map(|rects| {
            let region = self.objects.compositor.create_region(&self.qh, ());
            for rect in rects {
                region.add(rect.x, rect.y, rect.width, rect.height);
            }
            region
        });
        set(region.as_ref());
        if let Some(region) = region {
            region.destroy();
        }
    }
}

impl SurfaceControl for Control {
    type Error = ControlError;
    type Message = LayerConfigure;

    fn receive(&mut self, configure: LayerConfigure) {
        if let Some(layer) = self.layer_mut() {
            layer.receive_configure(configure);
        }
    }

    fn prepare(&mut self, frame: &PresentFrame) -> Result<(), ControlError> {
        let Viewport { size, density } = frame.scaled_viewport.viewport;
        let (width, height) = crate::logical::to_protocol_surface_size(size)
            .ok_or(ControlError::SurfaceSize(size))?;
        let buffer = match &self.objects.viewport {
            Some(viewport) => BufferPlacement::Destination(viewport.clone()),
            None => BufferPlacement::Scale(buffer_scale(density)?),
        };
        let (layout, changes) = (self.changes(frame.state.changes())?.into_iter())
            .partition(|change| change.laid_out_panel().is_some());
        self.prepared = Some(PreparedFrame {
            size: ProtocolSurfaceSize { width, height },
            buffer,
            changes,
            layout,
        });
        Ok(())
    }

    fn before_present(&mut self, frame: &PresentFrame) {
        if let Some(PreparedFrame {
            size,
            buffer,
            changes,
            layout,
        }) = self.prepared.take()
        {
            self.place_buffer(size, buffer);
            self.send(changes);
            self.unpresented = Some(QueuedFrame { layout });
        }
        let wl = &self.objects.wl;
        if !self.frame_requested {
            let _dispatched_on_done = wl.frame(&self.qh, self.surface);
            self.frame_requested = true;
        }
        if let Some(presentation) = &self.objects.presentation {
            let feedback = PresentationFeedbackTarget {
                surface: self.surface,
                timing: frame.time,
            };
            let _dispatched_on_presented = presentation.feedback(wl, &self.qh, feedback);
        }
    }

    fn after_present(&mut self, outcome: FrameOutcome) {
        self.prepared = None;
        if outcome != FrameOutcome::Shown {
            return;
        }
        self.frame_requested = false;
        if let Some(QueuedFrame { layout }) = self.unpresented.take()
            && !layout.is_empty()
        {
            self.commit_without_buffer(layout);
            let _broken_connection_fails_the_next_state_commit = self.flush();
        }
    }

    fn commit_state(&mut self, state: &SurfaceState) -> Result<CommitOutcome, ControlError> {
        if self.unpresented.is_some() {
            return Ok(CommitOutcome::AwaitsFrame);
        }
        let changes = self.changes(
            (state.changes()).filter(|change| change.field() != SurfaceField::Configure),
        )?;
        self.commit_without_buffer(changes);
        self.flush()?;
        Ok(CommitOutcome::Committed)
    }
}

impl StateChange {
    fn laid_out_panel(&self) -> Option<PanelGeometry> {
        match (&self.request, &self.change) {
            (
                Some(StateRequest::Layer(LayerRequest::Layout(_))),
                SurfaceChange::Panel(geometry),
            ) => Some(*geometry),
            _ => None,
        }
    }
}

fn protocol_region(region: &[Rect]) -> Result<Vec<ProtocolRect>, ControlError> {
    (region.iter())
        .map(|&rect| {
            let fit = || {
                Some(ProtocolRect {
                    x: round_to_i32(rect.x)?,
                    y: round_to_i32(rect.y)?,
                    width: round_to_i32(rect.width)?,
                    height: round_to_i32(rect.height)?,
                })
            };
            fit().ok_or(ControlError::Region(rect))
        })
        .collect()
}

fn buffer_scale(density: Density) -> Result<i32, ControlError> {
    let unit = Viewport::new(crate::logical::convert_to_size((1, 1)), density);
    let scale = (PixelScale::SQUARE.buffer_size(unit))
        .map_err(ControlError::BufferSize)?
        .width;
    i32::try_from(scale).map_err(ControlError::BufferScale)
}
