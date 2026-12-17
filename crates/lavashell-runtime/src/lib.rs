// SPDX-License-Identifier: GPL-3.0-only
#![forbid(unsafe_code)]

mod accessibility;
mod app;
mod backdrop_blurs;
pub mod background_blur;
mod builder_actor;
mod choreographer_actor;
pub mod clipboard;
mod controls_actor;
#[cfg(unix)]
mod deadline_receiver;
pub mod drag;
mod drive;
mod failures;
mod focus_grab;
pub mod frame_report;
mod frame_work_hints;
mod hosted_views;
mod input;
mod keyed_windows;
pub mod layer_surface;
mod layers;
mod lifecycle;
#[cfg(test)]
mod locals_reader;
#[cfg_attr(
    any(target_os = "android", not(unix)),
    path = "logging/installed_by_platform.rs"
)]
mod logging;
pub mod observers;
mod output_records;
mod panels;
pub mod pipe_transfers;
pub mod platform_facts;
mod registry;
mod renderer_actor;
mod renderer_choices;
mod reported_locals;
mod run;
mod run_end;
mod scene_item;
pub mod scene_pipeline;
pub mod scheduler;
mod scheduler_actor;
pub mod session_lock;
pub mod shape;
mod shape_geometry;
mod single_precision;
mod start_failure;
mod stoppable_actor;
mod surface_records;
#[cfg(test)]
mod test_error;
#[cfg(test)]
mod test_event_loop;
#[cfg(test)]
mod test_host;
#[cfg(test)]
mod test_log;
#[cfg(test)]
mod test_renderer;
mod text_sessions;
pub mod view_actions;
mod view_actor;
mod view_definition;
pub mod view_messages;
pub mod watches;
pub mod window;
mod window_control;
mod window_requests;

pub use app::{App, SetupError};
pub use controls_actor::ControlsError;
pub use hosted_views::{HostedView, HostedViews, ProcessGuest};
pub use lavashell_platform::{CacheEntry, CacheStore, Capability, OutputId, WindowPlacement};
pub use layers::Layer;
pub use panels::{KeyboardPolicy, PanelOptions};
pub use renderer_actor::{DeviceLossCause, RendererError};
pub use run::{PreparedRun, RunError, run_on_event_loop};
#[cfg(unix)]
pub use run::{run, run_with_backend};
pub use view_actor::{Stopped, ViewError};
