// SPDX-License-Identifier: GPL-3.0-only
use crate::geometry::{Point, Rect};
use crate::local::Local;
use crate::view::Cursor;
use lavashell_enum_values::FlagSet;
use lavashell_enum_values::enum_with_values;
use lavashell_enum_values::flag_set;
use std::cell::RefCell;
use std::rc::{Rc, Weak};

mod drag_region_press;
mod exported_identifier;

pub(crate) use drag_region_press::DragRegionAction;
pub use drag_region_press::DragRegionPress;
pub use exported_identifier::{ExportedIdentifierRefusal, ExportedWindowIdentifier};

flag_set!(
    pub enum Edge in Edges {
        Top => top,
        Right => right,
        Bottom => bottom,
        Left => left,
    }
    pub const ALL;
);

flag_set!(
    pub enum WindowControl in WindowCapabilities {
        Maximize => maximize,
        Minimize => minimize,
        Fullscreen => fullscreen,
        WindowMenu => window_menu,
        Move => move_,
        Resize => resize,
    }
    pub const ALL;
);

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum WindowActivation {
    Active,
    #[default]
    Inactive,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct WindowState {
    pub activation: WindowActivation,
    pub maximized: bool,
    pub fullscreen: bool,
    pub tiled: Edges,
    pub suspended: bool,
    pub capabilities: WindowCapabilities,
}

impl WindowState {
    #[must_use]
    pub fn floating(self) -> bool {
        !self.maximized && !self.fullscreen && self.tiled.is_empty()
    }

    #[must_use]
    pub fn free_edges(self) -> Edges {
        let held = if self.maximized || self.fullscreen {
            Edges::all()
        } else {
            self.tiled
        };
        Edges::new((Edge::ALL.into_iter()).filter(|&edge| !held.contains(edge)))
    }

    pub(crate) fn offers(self, control: WindowControl) -> bool {
        self.capabilities.contains(control)
    }
}

enum_with_values! {
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    #[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
    pub enum ResizeEdge {
        Top,
        TopRight,
        Right,
        BottomRight,
        Bottom,
        BottomLeft,
        Left,
        TopLeft,
    }

    pub const ALL;
}

impl ResizeEdge {
    fn edges(self) -> Edges {
        let edges: &[Edge] = match self {
            Self::Top => &[Edge::Top],
            Self::TopRight => &[Edge::Top, Edge::Right],
            Self::Right => &[Edge::Right],
            Self::BottomRight => &[Edge::Bottom, Edge::Right],
            Self::Bottom => &[Edge::Bottom],
            Self::BottomLeft => &[Edge::Bottom, Edge::Left],
            Self::Left => &[Edge::Left],
            Self::TopLeft => &[Edge::Top, Edge::Left],
        };
        Edges::new(edges.iter().copied())
    }

    fn along(edges: Edges) -> Option<Self> {
        Self::ALL.into_iter().find(|edge| edge.edges() == edges)
    }
}

impl Edges {
    fn beyond(area: Rect, at: Point) -> Self {
        let end = area.bottom_right();
        let beyond = [
            (Edge::Top, at.y < area.y),
            (Edge::Right, at.x >= end.x),
            (Edge::Bottom, at.y >= end.y),
            (Edge::Left, at.x < area.x),
        ];
        Self::new((beyond.into_iter()).filter_map(|(edge, beyond)| beyond.then_some(edge)))
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WindowRegion {
    Drag,
    Frame,
}

impl WindowRegion {
    pub(crate) const fn shut_off_by_modal(self) -> bool {
        match self {
            Self::Drag => true,
            Self::Frame => false,
        }
    }

    pub(crate) fn grab_at(
        self,
        at: Point,
        content: Rect,
        window: WindowState,
    ) -> Option<WindowGrab> {
        match self {
            Self::Drag => Some(WindowGrab::Move),
            Self::Frame => ResizeEdge::along(Edges::beyond(content, at)).map(WindowGrab::Resize),
        }
        .filter(|grab| window.offers(grab.required_control()))
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WindowGrab {
    Move,
    Resize(ResizeEdge),
}

impl WindowGrab {
    const fn required_control(self) -> WindowControl {
        match self {
            Self::Move => WindowControl::Move,
            Self::Resize(_) => WindowControl::Resize,
        }
    }

    pub(crate) const fn cursor(self) -> Option<Cursor> {
        match self {
            Self::Move => None,
            Self::Resize(edge) => Some(Cursor::Resize(edge)),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WindowRegionPress {
    Grab(WindowGrab),
    HeldForMove,
    Requested,
    Intercepted,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum WindowRequest {
    BeginMove,
    SetMaximized(bool),
    Minimize,
    SetFullscreen(bool),
    ShowMenu(Point),
    Close,
}

impl WindowRequest {
    #[must_use]
    pub const fn required_control(self) -> Option<WindowControl> {
        match self {
            Self::BeginMove => Some(WindowControl::Move),
            Self::SetMaximized(_) => Some(WindowControl::Maximize),
            Self::Minimize => Some(WindowControl::Minimize),
            Self::SetFullscreen(_) => Some(WindowControl::Fullscreen),
            Self::ShowMenu(_) => Some(WindowControl::WindowMenu),
            Self::Close => None,
        }
    }

    #[must_use]
    pub fn control_missing_from(self, window: WindowState) -> Option<WindowControl> {
        (self.required_control()).filter(|&control| !window.offers(control))
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
pub enum WindowRequestRefusal {
    #[error("the compositor does not offer {0:?} for this window")]
    NotOffered(WindowControl),
    #[error("the window is closed")]
    WindowClosed,
}

#[derive(Debug, Default)]
pub struct WindowRequestQueue(Rc<RefCell<Vec<WindowRequest>>>);

impl WindowRequestQueue {
    #[must_use]
    pub fn handle(
        &self,
        state: WindowState,
        exported: Option<ExportedWindowIdentifier>,
    ) -> WindowHandle {
        WindowHandle {
            state,
            exported,
            requests: Rc::downgrade(&self.0),
        }
    }

    #[must_use]
    pub fn take(&self) -> Vec<WindowRequest> {
        self.0.take()
    }
}

#[derive(Clone, Debug)]
pub struct WindowHandle {
    state: WindowState,
    exported: Option<ExportedWindowIdentifier>,
    requests: Weak<RefCell<Vec<WindowRequest>>>,
}

impl WindowHandle {
    #[must_use]
    pub const fn state(&self) -> WindowState {
        self.state
    }

    #[must_use]
    pub fn exported_identifier(&self) -> Option<&ExportedWindowIdentifier> {
        (self.exported.as_ref()).filter(|_| self.requests.strong_count() > 0)
    }

    pub fn request(&self, request: WindowRequest) -> Result<(), WindowRequestRefusal> {
        if let Some(control) = request.control_missing_from(self.state) {
            return Err(WindowRequestRefusal::NotOffered(control));
        }
        let requests = (self.requests.upgrade())
            .filter(|requests| !requests.borrow().contains(&WindowRequest::Close))
            .ok_or(WindowRequestRefusal::WindowClosed)?;
        requests.borrow_mut().push(request);
        Ok(())
    }
}

impl PartialEq for WindowHandle {
    fn eq(&self, other: &Self) -> bool {
        self.state == other.state
            && self.exported == other.exported
            && Weak::ptr_eq(&self.requests, &other.requests)
    }
}

pub static WINDOW: Local<Option<WindowHandle>> = Local::new(|| None);

#[cfg(test)]
mod tests;
