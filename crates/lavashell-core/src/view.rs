// SPDX-License-Identifier: GPL-3.0-only
mod accessibility;
mod collected;
mod component;
mod composition;
mod crossing;
mod failure;
mod field;
mod focus;
mod frame;
mod frame_error;
mod frame_result;
mod gestures;
mod graft;
mod graph;
mod hover_effects;
mod hover_followers;
mod input;
mod input_method;
mod interaction;
mod key;
mod key_input;
mod laid_out;
mod layout;
mod local;
mod modal_focus;
mod motion;
mod moving;
mod navigation;
mod output;
mod paint;
mod parents;
mod place;
mod platform;
mod pointers;
mod propagation;
mod protected;
mod reconcile;
mod requested_focus;
mod retained;
mod scheduling;
mod scroll;
mod scroll_followers;
mod selection;
mod shown_cursor;
mod sweep;
mod text_measurer;
mod transition;
mod tree_index;
mod window_bounds;
mod window_menu_key;
mod window_presses;

pub use crate::scene::tree::{Presence, PresenceParts, ScaleOrigin};
pub use crate::text_edit::{TextCaret, TextCluster, TextGeometry};
pub(crate) use crossing::Crossing;
use failure::FrameFailures;
pub use frame::{SlotUpdate, frame_into, frame_into_at, update_slots_into_at};
pub use frame_error::{
    ComponentError, ComponentFailure, CompositionError, FrameError, LayoutError, LayoutRead,
    LayoutReads, NodeName, NodeValue,
};
pub use frame_result::Failures;
pub use graft::{
    BubbleTicket, ForeignBubbleTicket, GraftDelivery, GraftInbox, GraftInput, GraftNode,
    InputAnswer, InputOutcome,
};
pub use key::ViewKey;
use layout::Layout;
pub use layout::{Proposal, measure_size_that_fits};
use moving::Moving;
pub use selection::{TextDropTarget, TextPasteTarget, TextSelectionSource};
pub use shown_cursor::ShownCursor;
use std::num::NonZeroU64;
pub use text_measurer::{TextMeasurer, TextWidths, min_text_width};
use transition::Transitions;
pub use transition::{BoundsMotion, Exit, Transition};
pub use window_presses::press_window_region;

#[cfg(test)]
mod component_tests;
#[cfg(test)]
pub(crate) mod fixture;
#[cfg(test)]
pub(crate) mod test_scene;
#[cfg(test)]
mod test_tags;
#[cfg(test)]
mod test_text;
#[cfg(test)]
mod tests;

use crate::animation::Motion;
use crate::focus_request::FocusRequests;
use crate::geometry::{Point, Rect, Size, VIEWPORT};
use crate::keyboard::{Key, Shortcut};
use crate::local::ViewRoots;
use crate::platform::PlatformFacts;
use crate::reactive::{Derived, Phase, Scope};
use crate::scene::Transform;
use crate::shape::{Corners, DrawnRoundedRect, Radius};
use crate::ui::{
    Gestures, InputModifiers, Memory, Node, NodeId, PointerKind, TouchId, Ui, ViewTag,
};
use crate::units::Density;
use crate::window::{ResizeEdge, WINDOW, WindowGrab, WindowRegion};
use std::time::Duration;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub enum Cursor {
    #[default]
    Default,
    Pointer,
    Text,
    Resize(ResizeEdge),
}

#[derive(Clone, Debug, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub enum InputEvent {
    Leave,
    CancelPointer,
    WindowFocus(bool),
    KeyRelease(Key),
    Modifiers(InputModifiers),
    CapsLock(bool),
    Context(Point),
    Move(Point),
    Press(Point),
    Release(Point),
    TouchDown(TouchSample),
    TouchMove(TouchSample),
    TouchUp(TouchSample),
    TouchCancel(TouchId),
    Scroll { at: Point, delta: Point },
    Text(String),
    Key { key: Key, shift: bool },
    Shortcut(Shortcut),
}

#[derive(Clone, Copy, Debug, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct TouchSample {
    pub id: TouchId,
    pub at: Point,
    pub kind: PointerKind,
    pub time: InputTime,
}

impl TouchSample {
    #[must_use]
    pub fn finger(id: TouchId, at: Point, time: InputTime) -> Self {
        Self {
            id,
            at,
            kind: PointerKind::Finger,
            time,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct InputTime(pub Duration);

#[derive(Clone)]
struct HitArea {
    rect: Rect,
    clips: Vec<HitClip>,
    group: Option<output::GroupId>,
}

impl HitArea {
    fn painted_point_at(&self, p: Point, moving: &Moving) -> Option<Point> {
        let painted = moving.painted(self.group, p);
        let within = self.rect.contains(painted)
            && (self.clips.iter()).all(|clip| clip.shape.contains(moving.painted(clip.group, p)));
        within.then_some(painted)
    }

    fn contains(&self, p: Point, moving: &Moving) -> bool {
        self.painted_point_at(p, moving).is_some()
    }

    fn laid_out_point(&self, p: Point, moving: &Moving, laid_out: Size) -> Point {
        laid_out_point(moving.painted(self.group, p), self.rect, laid_out)
    }
}

fn laid_out_point(painted: Point, shown: Rect, laid_out: Size) -> Point {
    Point::new(
        (painted.x - shown.x) * (laid_out.width / shown.width),
        (painted.y - shown.y) * (laid_out.height / shown.height),
    )
}

#[derive(Clone)]
struct Hit {
    id: NodeId,
    focusable: bool,
    area: HitArea,
    gestures: Gestures,
    input: Option<TextTarget>,
    cursor: Option<Cursor>,
}

impl Hit {
    fn new(node: &Node, focusable: bool, area: HitArea) -> Self {
        Self {
            id: node.id,
            focusable,
            area,
            gestures: Gestures::default(),
            input: None,
            cursor: node.cursor,
        }
    }

    fn cursor(&self) -> Cursor {
        match (self.cursor, self.input) {
            (Some(cursor), _) => cursor,
            (None, Some(_)) => Cursor::Text,
            (None, None) => Cursor::Pointer,
        }
    }

    fn use_gestures_of(&mut self, node: &Node) {
        self.gestures.clone_from(&node.gestures);
    }

    fn contains(&self, p: Point, moving: &Moving) -> bool {
        self.area.contains(p, moving)
    }
}

#[derive(Clone)]
enum PaintedHit {
    Input(Hit),
    Tooltip {
        id: NodeId,
        area: HitArea,
    },
    HoverTarget {
        id: NodeId,
        area: HitArea,
    },
    HoverFollower {
        id: NodeId,
        area: HitArea,
        laid_out: Size,
    },
    CursorArea {
        id: NodeId,
        area: HitArea,
        cursor: Cursor,
    },
    WindowRegion {
        id: NodeId,
        area: HitArea,
        content: Rect,
        region: WindowRegion,
    },
    Graft(graft::GraftBox),
}

impl PaintedHit {
    fn id(&self) -> NodeId {
        match self {
            Self::Input(hit) => hit.id,
            Self::Tooltip { id, .. }
            | Self::HoverTarget { id, .. }
            | Self::HoverFollower { id, .. }
            | Self::CursorArea { id, .. }
            | Self::WindowRegion { id, .. } => *id,
            Self::Graft(graft) => graft.id(),
        }
    }

    fn area(&self) -> &HitArea {
        match self {
            Self::Input(hit) => &hit.area,
            Self::Tooltip { area, .. }
            | Self::HoverTarget { area, .. }
            | Self::HoverFollower { area, .. }
            | Self::CursorArea { area, .. }
            | Self::WindowRegion { area, .. } => area,
            Self::Graft(graft) => graft.area(),
        }
    }

    const fn found_by_position_alone(&self) -> bool {
        match self {
            Self::Tooltip { .. }
            | Self::HoverTarget { .. }
            | Self::HoverFollower { .. }
            | Self::CursorArea { .. }
            | Self::WindowRegion { .. } => true,
            Self::Input(_) | Self::Graft(_) => false,
        }
    }

    const fn shut_off_by_modal(&self) -> bool {
        match self {
            Self::Input(_)
            | Self::Tooltip { .. }
            | Self::HoverTarget { .. }
            | Self::HoverFollower { .. }
            | Self::CursorArea { .. } => true,
            Self::Graft(_) => false,
            Self::WindowRegion { region, .. } => region.shut_off_by_modal(),
        }
    }
}

struct PassiveHit {
    id: NodeId,
    area: HitArea,
    input_hits_below: usize,
}

impl PassiveHit {
    fn new(id: NodeId, area: &HitArea, input_hits_below: &[Hit]) -> Self {
        Self {
            id,
            area: area.clone(),
            input_hits_below: input_hits_below.len(),
        }
    }
}

struct CursorHit {
    passive: PassiveHit,
    cursor: Cursor,
}

struct WindowRegionHit {
    id: NodeId,
    area: HitArea,
    content: Rect,
    region: WindowRegion,
    input_hits_below: usize,
}

#[derive(Clone, Copy)]
struct TextTarget {
    index: usize,
    origin: Point,
}

impl TextTarget {
    fn new(index: usize, content: Rect) -> Self {
        Self {
            index,
            origin: Point::new(content.x, content.y),
        }
    }

    fn mapped(self, transform: Transform) -> Self {
        Self {
            origin: transform.point(self.origin),
            ..self
        }
    }
}

#[derive(Clone, Copy)]
struct HitClip {
    shape: DrawnRoundedRect,
    group: Option<output::GroupId>,
}

impl HitClip {
    fn new(rect: Rect, corners: impl Into<Corners<Radius>>, transform: Transform) -> Self {
        let scaled = corners
            .into()
            .map(|r| Radius::new(r.x * transform.scale.x.abs(), r.y * transform.scale.y.abs()));
        Self {
            shape: DrawnRoundedRect::new(transform.rect(rect), scaled),
            group: None,
        }
    }

    fn in_group(self, group: Option<output::GroupId>) -> Self {
        Self { group, ..self }
    }

    fn mapped(self, transform: Transform) -> Self {
        let mapped = Self::new(self.shape.rect(), self.shape.corners(), transform);
        mapped.in_group(self.group)
    }
}

#[derive(Clone, Copy, Debug, Default)]
pub struct ViewStats {
    pub root_compositions: u64,
    pub component_compositions: u64,
    pub painted_components: u64,
    pub reused_components: u64,
    pub measured_components: u64,
    pub reused_layouts: u64,
    pub layouts: u64,
    pub paints: u64,
    pub accessibility_builds: u64,
}

pub struct View {
    compose: Box<dyn FnMut(&mut Ui)>,
    scope: Scope,
    nodes: Vec<Node>,
    parents: parents::Parents,
    tree_index: tree_index::TreeIndex,
    tree_revisions: u64,
    graph: graph::Graph,
    layout: Vec<Layout>,
    routing: input::InputRouting,
    editing: field::TextEditing,
    focus_requests: FocusRequests,
    accessibility: accessibility::AccessibilityExport,
    failures: FrameFailures,
    painting: paint::PaintOutput,
    crossings: crossing::Crossings,
    followers: scroll_followers::ScrollFollowers,
    scrolls: scroll::HeldScrolls,
    window_focused: bool,
    redraw: bool,
    relayout: bool,
    viewport_origin: Point,
    size: Size,
    memory: Memory,
    motion: Motion,
    transitions: Transitions,
    retained: retained::Retained,
    stats: ViewStats,
    root_values: ViewRoots,
    viewport_size: Derived<Size>,
    density: Derived<Density>,
    motion_scope: Scope,
    key: ViewKey,
}

impl View {
    pub fn new(platform: PlatformFacts, compose: impl FnMut(&mut Ui) + 'static) -> Self {
        let motion_scope = Scope::default();
        motion_scope.invalidate(Phase::Composition);
        let root_values = ViewRoots::new(platform);
        let viewport = root_values.value(&VIEWPORT);
        let viewport_size = {
            let viewport = viewport.clone();
            Derived::new(move || viewport.with(|viewport| viewport.size))
        };
        let density = Derived::new(move || viewport.with(|viewport| viewport.density));
        Self {
            compose: Box::new(compose),
            scope: Scope::default(),
            nodes: Vec::new(),
            parents: parents::Parents::default(),
            tree_index: tree_index::TreeIndex::default(),
            tree_revisions: 0,
            graph: graph::Graph::default(),
            layout: Vec::new(),
            routing: input::InputRouting::default(),
            editing: field::TextEditing::default(),
            focus_requests: FocusRequests::new(),
            accessibility: accessibility::AccessibilityExport::default(),
            failures: FrameFailures::default(),
            painting: paint::PaintOutput::default(),
            crossings: crossing::Crossings::default(),
            followers: scroll_followers::ScrollFollowers::default(),
            scrolls: scroll::HeldScrolls::default(),
            window_focused: true,
            redraw: true,
            relayout: true,
            viewport_origin: Point::default(),
            size: Size::ZERO,
            memory: Memory::default(),
            motion: Motion::default(),
            transitions: Transitions::default(),
            retained: retained::Retained::default(),
            stats: ViewStats::default(),
            root_values,
            viewport_size,
            density,
            motion_scope,
            key: ViewKey::default(),
        }
    }

    fn next_tree_revision(&mut self) -> Option<NonZeroU64> {
        self.tree_revisions = self.tree_revisions.checked_add(1)?;
        NonZeroU64::new(self.tree_revisions)
    }

    pub fn invalidate(&mut self) {
        self.redraw = true;
        self.relayout = true;
    }

    pub fn set_viewport_origin(&mut self, origin: Point) {
        if self.viewport_origin != origin {
            self.viewport_origin = origin;
            self.redraw = true;
        }
    }

    #[must_use]
    pub fn motion(&self) -> &Motion {
        &self.motion
    }

    #[must_use]
    pub fn stats(&self) -> ViewStats {
        self.stats
    }

    pub(super) fn shown_bounds(&self, index: usize) -> Rect {
        let layout = &self.layout[index];
        match layout.shown_bounds {
            Some(bounds) => self.routing.moving.shown(bounds.group, bounds.rect),
            None => self
                .routing
                .moving
                .shown_follower(layout.painted_group, layout.rect),
        }
    }

    #[must_use]
    pub fn bounds_of<T: ViewTag>(&self, tag: &T) -> Option<Rect> {
        self.index_tagged(tag).map(|i| self.shown_bounds(i))
    }

    fn index_tagged<T: ViewTag>(&self, tag: &T) -> Option<usize> {
        self.nodes.iter().position(|node| node.has_tag(tag))
    }

    #[must_use]
    pub(crate) fn window_grab_at(&self, at: Point) -> Option<WindowGrab> {
        let window = self.root_values.value(&WINDOW).get()?;
        self.routing.window_grab_at(at, window.state())
    }

    #[must_use]
    pub fn focus(&self) -> Option<NodeId> {
        self.routing.focus.node()
    }
}
