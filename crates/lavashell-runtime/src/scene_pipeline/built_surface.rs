// SPDX-License-Identifier: GPL-3.0-only
use crate::scheduler::FrameSequence;
use lavashell_core::scene::tree::{SceneSnapshot, SceneTree};
use lavashell_core::surface::SurfaceState;
use std::fmt;
use std::sync::{Arc, LazyLock};

static EMPTY: LazyLock<Arc<BuiltSurface>> = LazyLock::new(|| Arc::new(BuiltSurface::default()));

pub struct BuiltSurface {
    pub sequence: Option<FrameSequence>,
    pub scene: SceneSnapshot,
    pub state: SurfaceState,
}

impl BuiltSurface {
    #[must_use]
    pub fn empty() -> Arc<Self> {
        Arc::clone(&EMPTY)
    }
}

impl Default for BuiltSurface {
    fn default() -> Self {
        Self {
            sequence: None,
            scene: SceneTree::default().snapshot(),
            state: SurfaceState::default(),
        }
    }
}

impl fmt::Debug for BuiltSurface {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("BuiltSurface")
            .field("sequence", &self.sequence)
            .field("state", &self.state)
            .finish_non_exhaustive()
    }
}
