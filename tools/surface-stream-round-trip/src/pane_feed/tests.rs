// SPDX-License-Identifier: GPL-3.0-only
use super::app_fed_by;
use lavashell_actor::{Closed, Merge, MergeEffect, Sender, mailbox};
use lavashell_core::prelude::{Color, Density, DpExt, Modifier, State};
use lavashell_runtime::window::Window;
use lavashell_runtime::{RunError, SetupError, run};
use lavashell_test_platform::{
    HostBackend, HostScript, ScriptedSetup, TestPlatform, registered_store,
};
use std::cell::Cell;
use std::time::Duration;

const LAST_FRAME: Duration = Duration::from_millis(1);

#[derive(Clone, Copy, PartialEq)]
struct Shade(u32);

impl Merge for Shade {
    type Key = ();

    fn effect(&self) -> MergeEffect<()> {
        MergeEffect::Overwrites(())
    }
}

#[derive(Debug, thiserror::Error)]
enum TestError {
    #[error(transparent)]
    Setup(#[from] SetupError),
    #[error(transparent)]
    Request(#[from] Closed),
    #[error(transparent)]
    Run(#[from] RunError<TestPlatform<HostBackend>>),
}

#[test]
fn closing_the_panes_after_the_last_presented_frame_ends_the_run() -> Result<(), TestError> {
    let (requested, panes) = mailbox();
    requested.deliver(Shade(0x0030_6090))?;
    let held = Cell::new(Some(requested));
    let shown = State::new(Shade(0));
    let colored = shown.clone();
    let window = Window::new("pane feed", "test.pane.feed").size(8.dp(), 8.dp());
    let app = app_fed_by(
        panes,
        shown,
        window,
        move |_| drop::<Option<Sender<Shade>>>(held.take()),
        move |ui| {
            let Shade(rgb) = colored.get();
            let filled = Modifier::new()
                .size(8.dp(), 8.dp())
                .background(Color::rgb(rgb));
            ui.spacer(8.dp(), 8.dp(), filled);
        },
    )?;
    let script = HostScript::new(Density::ONE)
        .play_until(LAST_FRAME)
        .expect_run_end();
    let (ran, _frames_without_a_recording) = script.serve(|host| {
        run::<TestPlatform<HostBackend>>(app, registered_store(), |registered| ScriptedSetup {
            host,
            registered,
        })
    });
    ran?;
    Ok(())
}
