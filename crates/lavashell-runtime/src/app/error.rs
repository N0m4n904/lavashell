// SPDX-License-Identifier: GPL-3.0-only
use crate::window::WindowSizeRefusal;

#[derive(Debug, thiserror::Error)]
pub enum SetupError {
    #[error("the app has a session lock already")]
    SessionLockConfigured,
    #[error("the app has a per-output layer factory already")]
    OutputLayersConfigured,
    #[error(transparent)]
    WindowSize(#[from] WindowSizeRefusal),
}
