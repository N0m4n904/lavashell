// SPDX-License-Identifier: GPL-3.0-only
use super::*;
use lavashell_core::FlagSet;
use lavashell_core::window::{Edges, WindowActivation};
use lavashell_platform::{OutputId, WindowRole};

fn window(placement: WindowPlacement) -> Role {
    Role::Window(WindowRole {
        title: "app".to_owned(),
        app_id: "test.app".to_owned(),
        min_size: None,
        placement,
        draws_decorations: false,
    })
}

#[test]
fn an_opened_window_is_fullscreen_as_requested_and_offers_every_control() {
    let placements = [
        WindowPlacement::Fullscreen { output: None },
        WindowPlacement::Fullscreen {
            output: Some(OUTPUT),
        },
        WindowPlacement::Windowed,
    ];
    let opened = placements.map(|placement| opened_window_state(&window(placement)));
    let expected = [true, true, false].map(|fullscreen| {
        Some(WindowState {
            activation: WindowActivation::Inactive,
            maximized: false,
            fullscreen,
            tiled: Edges::default(),
            suspended: false,
            capabilities: WindowCapabilities::all(),
        })
    });
    assert_eq!(opened, expected);
}

#[test]
fn a_surface_that_is_not_a_window_opens_without_a_window_state() {
    let lock = Role::Lock { output: OUTPUT };
    assert_eq!(opened_window_state(&lock), None);
}

#[test]
fn a_window_opens_on_the_output_of_the_platform_or_where_the_platform_chooses() {
    let placements = [
        WindowPlacement::Windowed,
        WindowPlacement::Fullscreen { output: None },
        WindowPlacement::Fullscreen {
            output: Some(OUTPUT),
        },
    ];
    let known = placements.map(|placement| known_output(&window(placement)));
    assert_eq!(known, [Ok(()), Ok(()), Ok(())]);
}

#[test]
fn a_surface_on_an_output_the_platform_does_not_have_is_refused_as_an_unknown_output() {
    let missing = OutputId(7);
    let fullscreen = window(WindowPlacement::Fullscreen {
        output: Some(missing),
    });
    let lock = Role::Lock { output: missing };
    let refused = [fullscreen, lock].map(|role| known_output(&role));
    assert_eq!(refused, [Err(CreateRefusal::UnknownOutput(missing)); 2]);
}
