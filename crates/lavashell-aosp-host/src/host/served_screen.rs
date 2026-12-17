// SPDX-License-Identifier: GPL-3.0-only
use super::host_window::HostWindow;
use super::screen::ScreenMessage;
use super::screens::Created;
use super::shown_pointer_icon::ShownPointerIcon;
use super::surface_followers::{ShownChange, SurfaceFollower, SurfaceFollowers};
use super::surface_in_window::SurfaceInWindow;
use super::window_timing::ScreenTiming;
use super::{AospError, AospReports};
use crate::input::{MotionEvent, MotionTranslator, ShownSurface};
use crate::key_input::KeyInput;
use crate::layout_size::LayoutSize;
use crate::native_api::NativeApi;
use crate::native_window::NativeWindow;
use crate::output::HostDisplay;
use crate::pointer_icon::SystemPointerIcon;
use crate::scroll_factors::ScrollFactors;
use lavashell_core::FlagSet;
use lavashell_core::frame::FrameDemand;
use lavashell_core::input_method::TextSession;
use lavashell_core::output::MonitorInfo;
use lavashell_core::prelude::{PixelSize, Size};
use lavashell_core::surface::SurfaceId;
use lavashell_core::window::{Edges, WindowActivation, WindowState};
use lavashell_platform::{
    AccessibilityRequest, CreateRefusal, DisplayFrameTiming, InputSerial, InputSerials,
    OutputEvent, OutputId, PlatformEvent, PointerDevice, Role, SurfaceAttachment, SurfaceEvent,
    SurfaceSpec, TimingEvent,
};
use std::collections::BTreeSet;
use std::sync::mpsc;

#[derive(Default)]
enum RuntimeSurface {
    #[default]
    Absent,
    Open {
        surface: SurfaceId,
        spec: Box<SurfaceSpec>,
        shown: Option<SurfaceInWindow>,
        demand: Option<FrameDemand>,
    },
    Closing(SurfaceId),
}

impl RuntimeSurface {
    fn id(&self) -> Option<SurfaceId> {
        match self {
            Self::Absent => None,
            Self::Open { surface, .. } | Self::Closing(surface) => Some(*surface),
        }
    }

    fn close(&mut self) {
        if let Some(surface) = self.id() {
            *self = Self::Closing(surface);
        }
    }

    fn released(&mut self) -> ReleasedSurface {
        match self {
            Self::Open { .. } => ReleasedSurface::StillOpen,
            Self::Closing(_) | Self::Absent => {
                *self = Self::Absent;
                ReleasedSurface::Ended
            }
        }
    }

    fn demand(&self) -> Option<FrameDemand> {
        match self {
            Self::Open { demand, .. } => *demand,
            Self::Absent | Self::Closing(_) => None,
        }
    }

    fn record_demand(&mut self, demand: FrameDemand) {
        if let Self::Open { demand: last, .. } = self {
            *last = Some(demand);
        }
    }

    fn shown(&self) -> Option<&SurfaceInWindow> {
        match self {
            Self::Open { shown, .. } => shown.as_ref(),
            Self::Absent | Self::Closing(_) => None,
        }
    }

    fn shown_mut(&mut self) -> Option<&mut SurfaceInWindow> {
        match self {
            Self::Open { shown, .. } => shown.as_mut(),
            Self::Absent | Self::Closing(_) => None,
        }
    }
}

#[must_use]
pub(super) enum ReleasedSurface {
    StillOpen,
    Ended,
}

pub(crate) struct ServedScreen<P: NativeApi> {
    output: OutputId,
    display: HostDisplay,
    removed: bool,
    surface: RuntimeSurface,
    window: Option<HostWindow<P>>,
    timing: ScreenTiming,
    layout_size: Option<LayoutSize>,
    translator: MotionTranslator,
    pointer_icon: ShownPointerIcon,
    followers: SurfaceFollowers,
    destroying: Vec<mpsc::SyncSender<()>>,
}

impl<P: NativeApi> ServedScreen<P> {
    pub(crate) fn added(
        output: OutputId,
        display: HostDisplay,
        timing: ScreenTiming,
        reports: &AospReports<P>,
    ) -> Self {
        reports.report(OutputEvent::Added(output));
        let screen = Self {
            output,
            display,
            removed: false,
            surface: RuntimeSurface::Absent,
            window: None,
            timing,
            layout_size: None,
            translator: MotionTranslator::new(output),
            pointer_icon: ShownPointerIcon::default(),
            followers: SurfaceFollowers::new(output),
            destroying: Vec::new(),
        };
        screen.report_display(reports);
        screen
    }

    pub(crate) fn handle(
        &mut self,
        message: ScreenMessage<P>,
        reports: &AospReports<P>,
    ) -> Result<(), AospError> {
        let handled = self.handle_message(message, reports);
        self.activate_accessibility(reports);
        handled
    }

    fn handle_message(
        &mut self,
        message: ScreenMessage<P>,
        reports: &AospReports<P>,
    ) -> Result<(), AospError> {
        match message {
            ScreenMessage::SurfaceCreated(window) => self.created(window, reports),
            ScreenMessage::SurfaceChanged => self.changed(reports),
            ScreenMessage::SurfaceDestroyed(retired) => {
                self.destroyed(retired, reports);
                Ok(())
            }
            ScreenMessage::DisplayReady => {
                self.frame(reports);
                Ok(())
            }
            ScreenMessage::DisplayChanged(display) => self.change_display(display, reports),
            ScreenMessage::LayoutSize(size) => self.change_layout_size(size, reports),
            ScreenMessage::PointerIconListener(listener) => {
                self.pointer_icon.listen(listener);
                Ok(())
            }
            ScreenMessage::InputFocus(focused) => {
                let shown = self.surface.shown().map(SurfaceInWindow::id);
                (self.followers.keyboard).change_input_focus(focused, shown, reports);
                Ok(())
            }
            ScreenMessage::Field(message) => {
                let shown = self.input_target();
                self.followers.field.handle(message, shown, reports);
                Ok(())
            }
            ScreenMessage::Accessibility(message) => {
                self.followers.accessibility.handle(message, reports)
            }
        }
    }

    pub(super) fn create(
        &mut self,
        surface: SurfaceId,
        spec: Box<SurfaceSpec>,
        reports: &AospReports<P>,
    ) -> Result<Created, AospError> {
        if let Some(shown) = self.surface.id() {
            let refusal = CreateRefusal::OutputOccupied {
                output: self.output,
                shown,
            };
            reports.report(PlatformEvent::CreateRefused(surface, refusal));
            return Ok(Created::Refused);
        }
        self.surface = RuntimeSurface::Open {
            surface,
            spec,
            shown: None,
            demand: None,
        };
        self.show(reports)?;
        self.activate_accessibility(reports);
        Ok(Created::On(self.output))
    }

    pub(crate) fn destroy(&mut self, reports: &AospReports<P>) {
        let hidden = self.surface.shown().is_some();
        self.surface.close();
        if hidden {
            self.followers.follow(ShownChange::Hidden, reports);
        }
        self.detach_window(reports);
    }

    pub(crate) fn detach_window(&self, reports: &AospReports<P>) {
        if let Some(surface) = self.surface.id() {
            reports.attach(SurfaceAttachment::Detach(surface));
        }
    }

    pub(super) fn release(&mut self) -> ReleasedSurface {
        for retired in self.destroying.drain(..) {
            let _retiring_caller_may_have_left = retired.send(());
        }
        self.surface.released()
    }

    fn created(
        &mut self,
        window: HostWindow<P>,
        reports: &AospReports<P>,
    ) -> Result<(), AospError> {
        if self.window.is_some() {
            return Err(AospError::SecondWindow(self.output));
        }
        if let Some(demand) = self.surface.demand() {
            window.report_demand(demand);
        }
        self.window = Some(window);
        self.show(reports)
    }

    fn changed(&mut self, reports: &AospReports<P>) -> Result<(), AospError> {
        if let (Some(shown), Some(window)) = (self.surface.shown_mut(), &self.window) {
            shown.resize(
                window_size(&window.native)?,
                self.display.density,
                self.layout_size,
                reports,
            )?;
        }
        Ok(())
    }

    fn change_display(
        &mut self,
        display: HostDisplay,
        reports: &AospReports<P>,
    ) -> Result<(), AospError> {
        let density_changed = display.density != self.display.density;
        self.display = display;
        self.report_display(reports);
        if density_changed && let Some(shown) = self.surface.shown_mut() {
            shown.change_density(display.density, self.layout_size, reports)?;
        }
        Ok(())
    }

    fn change_layout_size(
        &mut self,
        layout_size: Option<LayoutSize>,
        reports: &AospReports<P>,
    ) -> Result<(), AospError> {
        self.layout_size = layout_size;
        if let Some(shown) = self.surface.shown_mut() {
            shown.lay_out(self.display.density, layout_size, reports)?;
        }
        Ok(())
    }

    fn destroyed(&mut self, retired: mpsc::SyncSender<()>, reports: &AospReports<P>) {
        drop(self.window.take());
        match &mut self.surface {
            RuntimeSurface::Open {
                surface,
                shown: shown @ Some(_),
                ..
            } => {
                *shown = None;
                reports.report((*surface, SurfaceEvent::WindowLost));
                self.followers.follow(ShownChange::Hidden, reports);
                self.destroying.push(retired);
            }
            RuntimeSurface::Closing(_) => self.destroying.push(retired),
            RuntimeSurface::Absent | RuntimeSurface::Open { shown: None, .. } => {
                let _retiring_caller_may_have_left = retired.send(());
            }
        }
    }

    pub(crate) fn frame(&self, reports: &AospReports<P>) {
        if let Some(shown) = self.surface.shown() {
            reports.time(TimingEvent::DisplayReady(shown.id()));
        }
    }

    pub(crate) fn frame_requested(
        &self,
        requested: &BTreeSet<SurfaceId>,
        timing: Option<DisplayFrameTiming>,
        reports: &AospReports<P>,
    ) {
        if let Some(shown) = self.surface.shown()
            && requested.contains(&shown.id())
        {
            let event = match timing {
                Some(timing) => TimingEvent::DisplayReadyAt {
                    surface: shown.id(),
                    timing,
                },
                None => TimingEvent::DisplayReady(shown.id()),
            };
            reports.time(event);
        }
    }

    pub(crate) fn report_frame_demand(&mut self, demand: FrameDemand) {
        self.surface.record_demand(demand);
        if let Some(window) = &self.window {
            window.report_demand(demand);
        }
    }

    pub(crate) fn report_motion(
        &mut self,
        event: MotionEvent,
        serial: InputSerial,
        scroll_factors: Option<ScrollFactors>,
        reports: &AospReports<P>,
    ) {
        let shown = self.input_target();
        (self.translator).report(event, serial, shown, scroll_factors, reports);
    }

    pub(crate) fn report_key(
        &mut self,
        input: KeyInput,
        serials: &mut InputSerials,
        reports: &AospReports<P>,
    ) -> Result<(), AospError> {
        (self.followers.keyboard)
            .report_key(input, serials, reports)
            .map_err(AospError::NumberInputSerial)
    }

    pub(super) fn change_text_session(
        &mut self,
        surface: SurfaceId,
        session: Option<TextSession>,
        reports: &AospReports<P>,
    ) {
        let shown = self.input_target();
        (self.followers.field).change_session(surface, session, shown, reports);
    }

    pub(super) fn change_accessibility(
        &mut self,
        request: AccessibilityRequest,
    ) -> Result<(), AospError> {
        self.followers.accessibility.execute(request)
    }

    fn activate_accessibility(&mut self, reports: &AospReports<P>) {
        let configured = self.input_target();
        (self.followers.accessibility).activate_configured(configured, reports);
    }

    pub(super) fn show_pointer_icon(&mut self, icon: SystemPointerIcon) {
        self.pointer_icon.show(icon);
    }

    pub(crate) fn holds(&self, pointer: PointerDevice) -> bool {
        self.translator.holds(pointer)
    }

    pub(crate) fn input_target(&self) -> Option<ShownSurface> {
        self.surface.shown()?.input_target()
    }

    pub(crate) fn output(&self) -> OutputId {
        self.output
    }

    pub(crate) fn is_removed(&self) -> bool {
        self.removed
    }

    pub(crate) fn is_gone(&self) -> bool {
        self.removed && self.surface.id().is_none()
    }

    pub(crate) fn remove(&mut self, reports: &AospReports<P>) {
        self.followers.follow(ShownChange::Dropped, reports);
        if let RuntimeSurface::Open { surface, shown, .. } = &mut self.surface {
            if shown.take().is_some() {
                reports.report(OutputEvent::Left(self.output, *surface));
            }
            reports.report((*surface, SurfaceEvent::Closed));
        }
        reports.report(OutputEvent::Removed(self.output));
        self.removed = true;
    }

    pub(crate) fn into_destroying(self) -> Vec<mpsc::SyncSender<()>> {
        self.destroying
    }

    fn report_display(&self, reports: &AospReports<P>) {
        let HostDisplay {
            width,
            height,
            density,
            refresh,
        } = self.display;
        let monitor = MonitorInfo {
            name: None,
            description: None,
            size: Size::from_px(width, height, density),
            physical_size: None,
        };
        reports.report(OutputEvent::Updated(self.output, monitor));
        reports.report(OutputEvent::Refresh(self.output, refresh));
    }

    fn show(&mut self, reports: &AospReports<P>) -> Result<(), AospError> {
        let (
            RuntimeSurface::Open {
                surface,
                spec,
                shown: shown @ None,
                ..
            },
            Some(host_window),
        ) = (&mut self.surface, &self.window)
        else {
            return Ok(());
        };
        let native = &host_window.native;
        let size = window_size(native)?;
        let control = self.timing.control(native, *surface, &reports.scheduler);
        let window = P::vulkan_window(&native.window, host_window.swapchain_image_access());
        let attach = spec.attach(*surface, window, control);
        reports.attach(SurfaceAttachment::Attach(Box::new(attach)));
        let window = display_filling_window(&spec.role);
        let in_window = SurfaceInWindow::show(
            *surface,
            size,
            window,
            self.display.density,
            self.layout_size,
            reports,
        )?;
        reports.report(OutputEvent::Entered(self.output, *surface));
        reports.time(TimingEvent::TimedBy {
            surface: *surface,
            timer: host_window.timer(),
        });
        *shown = Some(in_window);
        self.followers.follow(ShownChange::Shown(*surface), reports);
        Ok(())
    }
}

fn window_size<P: NativeApi>(window: &NativeWindow<P>) -> Result<PixelSize, AospError> {
    window.size().map_err(AospError::WindowSize)
}

fn display_filling_window(role: &Role) -> Option<WindowState> {
    matches!(role, Role::Window(_)).then(|| WindowState {
        activation: WindowActivation::Active,
        tiled: Edges::all(),
        ..WindowState::default()
    })
}
