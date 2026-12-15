// SPDX-License-Identifier: GPL-3.0-only

mod accessibility;
mod backend;
mod cache_store;
mod cache_writer;
mod capability;
mod clipboard;
mod control;
mod drag;
mod event;
mod event_loop_platform;
mod exported_surface;
mod focus_grab;
mod frame_work_hints;
mod input;
mod native_window;
mod output;
mod panel;
mod pipe_buffer;
mod platform;
mod registered_backend;
mod registered_display;
mod request;
mod session_lock;
mod streams;
mod surface;
mod surface_renderer;
#[cfg(test)]
mod test_cache_store;
#[cfg(test)]
mod test_links;
#[cfg(test)]
mod test_merge;
mod text_input;
mod timing;
#[cfg_attr(unix, path = "transfer_end/descriptor.rs")]
#[cfg_attr(not(unix), path = "transfer_end/memory.rs")]
mod transfer_end;
mod watch;
mod window_control;

pub use accessibility::{AccessibilityEvent, AccessibilityRequest, tree_difference};
pub use backend::{
    Backend, HeadlessRendererBackend, RendererBackend, RendererSetup, RendererStart,
};
pub use cache_store::{CacheDefect, CacheEntry, CacheError, CacheSlot, CacheStorage, CacheStore};
pub use cache_writer::{CacheOutlet, CacheOutlets, CacheWriter};
pub use capability::Capability;
pub use clipboard::{
    ClipboardEvent, ClipboardRequest, FormatId, ReceiveId, ReceiveRefusal, SelectionId,
    SelectionRefusal,
};
pub use control::{
    CommitOutcome, FrameOutcome, PresentFrame, PresentationFeedback, SurfaceControl,
};
pub use drag::{
    DragDevice, DragReceiveRefusal, DragRefusal, DragSourceEvent, DragSourceId, DragSourceRequest,
    DragTargetEvent, DragTargetRequest,
};
pub use event::PlatformEvent;
pub use event_loop_platform::{EventLoopPlatform, ServedOnEventLoop};
#[cfg(unix)]
pub use exported_surface::ExportedDmaBuf;
pub use exported_surface::{
    BufferIndex, ExportedAccess, ExportedBacking, ExportedFence, ExportedFormat, ExportedPlane,
    ExportedSurface, ExportedSurfaceCommand, ExportedSurfaceEvent, ExportedSurfaceQueue,
    ExportedSurfaceQueueClosed, ExportedSurfaceRefusal, ExportedSurfaceService,
    ExportedSurfaceSpec, ExportedSurfaces, FormatModifier, RenderNodeId, SurfaceGeneration,
};
pub use focus_grab::{FocusGrabEvent, FocusGrabRequest};
pub use frame_work_hints::{
    FrameWorkHintError, FrameWorkHintSession, FrameWorkHintSessionOpen, FrameWorkHintUnavailable,
    FrameWorkHints, FrameWorkThread,
};
pub use input::{
    DeviceEvent, InputPress, InputRequest, InputSerial, InputSerials, KeyAction, KeyPress,
    KeyboardDevice, MovingTouch, PointerDevice, PointerPress, PressState, TouchFrame, TouchMotion,
};
pub use lavashell_renderer::SurfaceContents;
pub use native_window::NativeDisplay;
pub use output::{OutputEvent, OutputId};
pub use panel::{KeyboardMode, PanelRequest};
pub use pipe_buffer::{PipeProgress, PipeReadBuffer, PipeReadError, PipeWriteBuffer};
pub use platform::{
    Connection, HostFacts, Platform, PlatformLinks, RenderedPlatform, Reports, SurfaceAttachment,
};
pub use registered_backend::{
    AnyControl, RegisteredBackend, RegisteredRenderer, RegisteredStartError,
    RegisteredSurfaceBackend, RegisteredSurfaceRenderer,
};
pub use registered_display::{
    RegisteredDisplay, RegisteredDisplayError, RegistrableDisplay, add_display,
};
pub use request::PlatformRequest;
pub use session_lock::{SessionLockEvent, SessionLockRequest};
pub use streams::StreamTask;
pub use surface::{
    Attach, CreateRefusal, PanelRole, Role, SurfaceAlpha, SurfaceAppearance, SurfaceEvent,
    SurfaceRequest, SurfaceSpec, WindowPlacement, WindowRole,
};
pub use surface_renderer::{AttachError, Drawn, Reattach, ShutdownProgress, SurfaceRenderer};
pub use text_input::TextInputRequest;
pub use timing::{DisplayFrameTiming, TimingEvent};
#[cfg(not(unix))]
pub use transfer_end::open_transfer_pipe;
pub use transfer_end::{TransferReadEnd, TransferWriteEnd};
pub use watch::{Readiness, WatchEvent, WatchId, WatchRequest, WatchSource};
pub use window_control::WindowControlRequest;
