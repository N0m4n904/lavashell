// SPDX-License-Identifier: GPL-3.0-only
use crate::aria::{AriaAction, AriaMirror};
use crate::cursor::css_cursor;
use crate::default_action::DefaultAction;
use crate::display::{CanvasGeometry, CanvasLayout};
use crate::key::{KeyPhase, KeyboardInput, ShortcutModifier};
use crate::pointer::{PointerInput, PointerSample, PointerTranslator};
use crate::preferences::MediaQueryMatches;
use crate::text_input::{TextareaEvent, TextareaMirror};
use crate::timing::DomTimestamp;
use crate::wheel::{WheelInput, WheelUnits};
use frames::AnimationFrames;
use keyboard::HostKeyboard;
use lavashell_core::FlagSet;
use lavashell_core::frame::{FrameDemand, FrameTimer};
use lavashell_core::output::MonitorInfo;
use lavashell_core::surface::SurfaceId;
use lavashell_core::window::{Edges, WindowState};
use lavashell_platform::{
    AccessibilityEvent, AccessibilityRequest, Capability, CreateRefusal, HostFacts, InputRequest,
    InputSerials, KeyboardDevice, OutputEvent, OutputId, PlatformEvent, PlatformRequest,
    PointerDevice, Role, SurfaceEvent, SurfaceRequest, SurfaceSpec, TextInputRequest, TimingEvent,
};
use output::view;
use std::collections::BTreeSet;

mod error;
mod frames;
mod keyboard;
mod output;

pub use error::WebHostError;
pub use output::{BrowserCommand, DomEventHandling, HostOutput};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum HostedSurface {
    Absent,
    Shown {
        surface: SurfaceId,
        fills_window: bool,
    },
    Closing(SurfaceId),
}

pub struct WebHost {
    output: OutputId,
    shortcut: ShortcutModifier,
    geometry: Option<CanvasGeometry>,
    hosted: HostedSurface,
    frames: AnimationFrames,
    keyboard: HostKeyboard,
    pointer: PointerTranslator,
    serials: InputSerials,
    textarea: TextareaMirror,
    aria: AriaMirror,
    accessibility_active: bool,
    cursor: Option<&'static str>,
}

impl WebHost {
    #[must_use]
    pub fn new(output: OutputId, shortcut: ShortcutModifier) -> Self {
        Self {
            output,
            shortcut,
            geometry: None,
            hosted: HostedSurface::Absent,
            frames: AnimationFrames::new(output),
            keyboard: HostKeyboard::new(KeyboardDevice(output.0)),
            pointer: PointerTranslator::new(PointerDevice(output.0)),
            serials: InputSerials::default(),
            textarea: TextareaMirror::default(),
            aria: AriaMirror::default(),
            accessibility_active: false,
            cursor: None,
        }
    }

    #[must_use]
    pub fn capabilities() -> BTreeSet<Capability> {
        BTreeSet::from([Capability::Accessibility, Capability::InputMethods])
    }

    #[must_use]
    pub fn host_facts(&self) -> HostFacts {
        HostFacts {
            outputs: vec![self.output],
            reports_presentation: false,
        }
    }

    pub fn change_layout(&mut self, layout: CanvasLayout) -> Result<Vec<HostOutput>, WebHostError> {
        let geometry = CanvasGeometry::try_from(layout)?;
        let earlier = self.geometry.replace(geometry);
        let mut outputs = Vec::new();
        if earlier.is_none() {
            outputs.push(view(OutputEvent::Added(self.output)));
        }
        let viewport = geometry.viewport();
        let density_changed =
            earlier.is_none_or(|earlier| earlier.viewport().density != viewport.density);
        if earlier.map(|earlier| earlier.viewport()) != Some(viewport) {
            let monitor = MonitorInfo {
                name: None,
                description: None,
                size: viewport.size,
                physical_size: None,
            };
            outputs.push(view(OutputEvent::Updated(self.output, monitor)));
        }
        if earlier.is_some() && density_changed {
            outputs.extend(self.frames.forget_refresh());
        }
        if earlier.map(|earlier| earlier.buffer) != Some(geometry.buffer) {
            outputs.push(BrowserCommand::ResizeCanvas(geometry.buffer).into());
        }
        if let HostedSurface::Shown {
            surface,
            fills_window,
        } = self.hosted
        {
            if earlier.is_none() {
                outputs.extend(self.enter(surface, fills_window, geometry));
            } else {
                outputs.extend(configure(surface, fills_window, geometry, density_changed));
            }
        }
        Ok(outputs)
    }

    #[must_use]
    pub fn change_preferences(&self, matches: MediaQueryMatches) -> Vec<HostOutput> {
        matches.local_reports().into_iter().map(view).collect()
    }

    pub fn change_focus(&mut self, focused: bool) -> Vec<HostOutput> {
        let shown = self.shown();
        self.keyboard.change_focus(focused, shown)
    }

    pub fn show_animation_frame(&mut self, timestamp: DomTimestamp) -> Vec<HostOutput> {
        let shown = self.shown();
        self.frames.show_frame(timestamp, shown)
    }

    pub fn key(&mut self, input: &KeyboardInput) -> Result<DomEventHandling, WebHostError> {
        let Some(surface) = self.keyboard.focused_surface() else {
            return Ok(DomEventHandling::unhandled());
        };
        let Some(key) = input.translate(self.shortcut) else {
            return Ok(DomEventHandling::unhandled());
        };
        let left_to_textarea = self.textarea.surface() == Some(surface)
            && (input.belongs_to_composition() || key.types_text());
        if left_to_textarea && input.phase != KeyPhase::Released {
            return Ok(DomEventHandling::unhandled());
        }
        let default_action = if left_to_textarea {
            DefaultAction::Run
        } else {
            key.default_action()
        };
        let outputs = (self.keyboard)
            .report(key, input.phase, &mut self.serials)
            .map_err(WebHostError::NumberInputSerial)?;
        Ok(DomEventHandling {
            outputs,
            default_action,
        })
    }

    pub fn pointer(&mut self, input: &PointerInput) -> Result<Vec<HostOutput>, WebHostError> {
        self.pointer_motion(input, &[])
    }

    pub fn pointer_motion(
        &mut self,
        input: &PointerInput,
        earlier: &[PointerSample],
    ) -> Result<Vec<HostOutput>, WebHostError> {
        let Some(surface) = self.shown() else {
            return Ok(Vec::new());
        };
        let outcome = (self.pointer)
            .translate(input, earlier, surface, &mut self.serials)
            .map_err(WebHostError::NumberInputSerial)?;
        let captured = outcome.capture.map(BrowserCommand::CapturePointer);
        Ok((outcome.events.into_iter().map(view))
            .chain(captured.map(HostOutput::from))
            .collect())
    }

    pub fn wheel(&mut self, input: &WheelInput) -> DomEventHandling {
        let (Some(surface), Some(geometry)) = (self.shown(), self.geometry) else {
            return DomEventHandling::unhandled();
        };
        if input.zooms_page() {
            return DomEventHandling::unhandled();
        }
        let units = WheelUnits {
            line: geometry.line_height,
            page: geometry.viewport().size,
        };
        let (Some(at), Some(delta)) = (input.position(), input.scroll_delta(units)) else {
            return DomEventHandling::unhandled();
        };
        DomEventHandling {
            outputs: (self.pointer.scroll(surface, at, delta).into_iter())
                .map(view)
                .collect(),
            default_action: DefaultAction::Prevent,
        }
    }

    pub fn textarea(&mut self, event: TextareaEvent) -> DomEventHandling {
        let outcome = self.textarea.handle(event);
        let edits = (outcome.edits.into_iter()).flat_map(|(surface, commands)| {
            (commands.into_iter()).map(move |command| view((surface, SurfaceEvent::Text(command))))
        });
        DomEventHandling {
            outputs: edits
                .chain(outcome.textarea.into_iter().map(HostOutput::from))
                .collect(),
            default_action: outcome.default_action,
        }
    }

    pub fn change_accessibility(&mut self, active: bool) -> Vec<HostOutput> {
        if active == self.accessibility_active {
            return Vec::new();
        }
        self.accessibility_active = active;
        let Some(surface) = self.entered() else {
            return Vec::new();
        };
        if active {
            vec![view(AccessibilityEvent::Activate(surface))]
        } else {
            (self.aria.clear().into_iter().map(HostOutput::from))
                .chain([view(AccessibilityEvent::Deactivate(surface))])
                .collect()
        }
    }

    pub fn act_on_aria(&mut self, action: AriaAction) -> Vec<HostOutput> {
        let Some(surface) = self.activated() else {
            return Vec::new();
        };
        (self.aria.action_request(action).into_iter())
            .map(|request| view(AccessibilityEvent::Action(surface, request)))
            .collect()
    }

    pub fn request(&mut self, request: PlatformRequest) -> Result<Vec<HostOutput>, WebHostError> {
        Ok(match request {
            PlatformRequest::Surface(request) => self.change_surface(request),
            PlatformRequest::Input(InputRequest::SetCursor(pointer, cursor)) => {
                let css = css_cursor(cursor);
                let shows =
                    pointer == self.pointer.mouse() && self.cursor.replace(css) != Some(css);
                (shows
                    .then(|| BrowserCommand::SetCursor(css).into())
                    .into_iter())
                .collect()
            }
            PlatformRequest::TextInput(TextInputRequest { surface, session }) => {
                let session = session.filter(|_| self.shown() == Some(surface));
                (self.textarea.change_session(surface, session).into_iter())
                    .map(HostOutput::from)
                    .collect()
            }
            PlatformRequest::Accessibility(request) => self.publish_accessibility(request),
            PlatformRequest::FrameDemand(surface, demand) if self.shown() == Some(surface) => {
                self.frames.change_demand(demand).into_iter().collect()
            }
            PlatformRequest::FrameDemand(..) => Vec::new(),
            unsupported @ (PlatformRequest::WindowControl(_)
            | PlatformRequest::Panel(_)
            | PlatformRequest::Watch(_)
            | PlatformRequest::Clipboard(_)
            | PlatformRequest::DragTarget(_)
            | PlatformRequest::DragSource(_)
            | PlatformRequest::Lock(_)
            | PlatformRequest::FocusGrab(_)) => {
                return Err(WebHostError::Unsupported(Box::new(unsupported)));
            }
        })
    }

    fn shown(&self) -> Option<SurfaceId> {
        match self.hosted {
            HostedSurface::Shown { surface, .. } => Some(surface),
            HostedSurface::Absent | HostedSurface::Closing(_) => None,
        }
    }

    fn entered(&self) -> Option<SurfaceId> {
        self.shown().filter(|_| self.geometry.is_some())
    }

    fn activated(&self) -> Option<SurfaceId> {
        self.entered().filter(|_| self.accessibility_active)
    }

    fn enter(
        &self,
        surface: SurfaceId,
        fills_window: bool,
        geometry: CanvasGeometry,
    ) -> Vec<HostOutput> {
        let activated = self
            .accessibility_active
            .then(|| view(AccessibilityEvent::Activate(surface)));
        [view(OutputEvent::Entered(self.output, surface))]
            .into_iter()
            .chain(configure(surface, fills_window, geometry, true))
            .chain(activated)
            .collect()
    }

    fn change_surface(&mut self, request: SurfaceRequest) -> Vec<HostOutput> {
        match request {
            SurfaceRequest::Create { surface, spec } => self.create(surface, spec),
            SurfaceRequest::Destroy(surface) if self.shown() == Some(surface) => {
                self.destroy(surface)
            }
            SurfaceRequest::DetachWindow(surface) if self.shown() == Some(surface) => {
                vec![BrowserCommand::DetachSurface(surface).into()]
            }
            SurfaceRequest::Release(surface) if self.hosted == HostedSurface::Closing(surface) => {
                self.hosted = HostedSurface::Absent;
                Vec::new()
            }
            SurfaceRequest::Destroy(_)
            | SurfaceRequest::DetachWindow(_)
            | SurfaceRequest::Release(_) => Vec::new(),
        }
    }

    fn create(&mut self, surface: SurfaceId, spec: Box<SurfaceSpec>) -> Vec<HostOutput> {
        let refusal = match (spec.role.output(), self.hosted) {
            (Some(output), _) if output != self.output => {
                Some(CreateRefusal::UnknownOutput(output))
            }
            (_, HostedSurface::Shown { surface: shown, .. } | HostedSurface::Closing(shown)) => {
                Some(CreateRefusal::OutputOccupied {
                    output: self.output,
                    shown,
                })
            }
            (_, HostedSurface::Absent) => None,
        };
        if let Some(refusal) = refusal {
            return vec![view(PlatformEvent::CreateRefused(surface, refusal))];
        }
        let (title, fills_window) = match &spec.role {
            Role::Window(window) => (Some(window.title.clone()), true),
            Role::Panel(_) | Role::Lock { .. } => (None, false),
        };
        self.hosted = HostedSurface::Shown {
            surface,
            fills_window,
        };
        let mut outputs: Vec<HostOutput> = [BrowserCommand::AttachSurface { surface, spec }]
            .into_iter()
            .chain(title.map(BrowserCommand::SetDocumentTitle))
            .map(HostOutput::from)
            .collect();
        outputs.push(HostOutput::Timing(TimingEvent::TimedBy {
            surface,
            timer: FrameTimer::Display,
        }));
        if let Some(geometry) = self.geometry {
            outputs.extend(self.enter(surface, fills_window, geometry));
        }
        outputs.extend(self.keyboard.follow(Some(surface)));
        outputs
    }

    fn destroy(&mut self, surface: SurfaceId) -> Vec<HostOutput> {
        let left = (self.entered()).map(|entered| view(OutputEvent::Left(self.output, entered)));
        self.hosted = HostedSurface::Closing(surface);
        let mut outputs = self.keyboard.follow(None);
        outputs.extend(self.pointer.forget_surface().into_iter().map(view));
        outputs.extend(self.frames.change_demand(FrameDemand::Idle));
        outputs.extend((self.textarea.end_session_on(surface).into_iter()).map(HostOutput::from));
        outputs.extend(self.aria.clear().into_iter().map(HostOutput::from));
        outputs.extend(left);
        outputs.push(BrowserCommand::DetachSurface(surface).into());
        outputs
    }

    fn publish_accessibility(&mut self, request: AccessibilityRequest) -> Vec<HostOutput> {
        let mutations = match request {
            AccessibilityRequest::Publish { surface, tree }
                if self.activated() == Some(surface) =>
            {
                self.aria.publish(*tree)
            }
            AccessibilityRequest::SetWindowFocus { surface, focused }
                if self.shown() == Some(surface) =>
            {
                self.aria.change_window_focus(focused)
            }
            AccessibilityRequest::Publish { .. } | AccessibilityRequest::SetWindowFocus { .. } => {
                Vec::new()
            }
        };
        mutations.into_iter().map(HostOutput::from).collect()
    }
}

fn configure(
    surface: SurfaceId,
    fills_window: bool,
    geometry: CanvasGeometry,
    density_changed: bool,
) -> Vec<HostOutput> {
    let scaled = geometry.scaled_viewport;
    let size = scaled.viewport.size;
    let window = fills_window.then(|| WindowState {
        tiled: Edges::all(),
        ..WindowState::default()
    });
    let density = density_changed.then_some(SurfaceEvent::DensityChanged(scaled.viewport.density));
    density
        .into_iter()
        .chain([
            SurfaceEvent::ScaleChanged(scaled.scale),
            SurfaceEvent::Configured {
                width: Some(size.width),
                height: Some(size.height),
                token: None,
                window,
            },
        ])
        .map(|event| view((surface, event)))
        .collect()
}

#[cfg(test)]
mod tests;
