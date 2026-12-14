// SPDX-License-Identifier: GPL-3.0-only
use super::{
    MAIN_SCREEN, Sent, create, create_on, display, first_surface, reports, second_surface, shown,
    window,
};
use crate::display_frame_requests::{NextFrameCallback, display_frame_requests};
use crate::host::added_screens::AddedScreens;
use crate::host::window_timing::WindowTiming;
use crate::native_window::Presentation;
use crate::tests::TestError;
use crate::tests::simulated::{DisplaySurface, SIDE};
use crate::tests::simulated::{HostMessage, HostState, HostWindow, NativeWindow, ScreenMessage};
use lavashell_actor::{Merge, MergeEffect, mailbox};
use lavashell_core::FlagSet;
use lavashell_core::frame::{PresentationFlag, PresentationFlags};
use lavashell_core::geometry::{ScaledViewport, Size, Viewport};
use lavashell_core::prelude::{Density, DpExt, FrameTime, PixelScale};
use lavashell_core::surface::{SurfaceId, SurfaceState};
use lavashell_platform::{
    DisplayFrameTiming, OutputId, PlatformRequest, PresentFrame, PresentationFeedback,
    SurfaceAttachment, SurfaceControl,
};
use std::collections::BTreeSet;
use std::sync::Arc;
use std::time::Duration;

enum Attachment {
    Attached(SurfaceId, NativeWindow),
    Detached,
}

impl Merge for Attachment {
    type Key = ();

    fn effect(&self) -> MergeEffect<()> {
        MergeEffect::Appends
    }
}

fn frame(viewport: Viewport, state: &SurfaceState) -> PresentFrame<'_> {
    PresentFrame {
        time: FrameTime::default(),
        scaled_viewport: ScaledViewport {
            viewport,
            scale: PixelScale::SQUARE,
        },
        present_at: None,
        state,
    }
}

fn sized_viewport() -> Viewport {
    Viewport::new(Size::new(SIDE.dp(), SIDE.dp()), Density::ONE)
}

fn prepare(control: &mut NativeWindow, viewport: Viewport) {
    let state = SurfaceState::default();
    let Ok(()) = control.prepare(&frame(viewport, &state));
}

fn present(control: &mut NativeWindow, viewport: Viewport) {
    let state = SurfaceState::default();
    control.before_present(&frame(viewport, &state));
}

#[test]
fn a_display_frame_requested_by_a_surface_without_its_window_makes_nothing_ready()
-> Result<(), TestError> {
    let mut host = shown()?;
    let _retired = host.destroyed()?;
    let _window_lost = host.sent()?;
    host.handle(HostMessage::DisplayFrame {
        requested: BTreeSet::from([first_surface()?]),
        timing: None,
    })?;
    assert_eq!(host.sent()?, []);
    Ok(())
}

#[test]
fn a_display_frame_requested_by_no_shown_surface_makes_nothing_ready() -> Result<(), TestError> {
    let mut host = shown()?;
    host.handle(HostMessage::DisplayFrame {
        requested: BTreeSet::from([second_surface()?]),
        timing: None,
    })?;
    host.handle(HostMessage::DisplayFrame {
        requested: BTreeSet::new(),
        timing: None,
    })?;
    assert_eq!(host.sent()?, []);
    Ok(())
}

#[test]
fn only_the_window_on_the_main_screen_requests_display_frames_and_only_as_it_prepares_a_non_empty_frame()
-> Result<(), TestError> {
    let (requests, mut requested) =
        display_frame_requests().map_err(TestError::CreateRequestEvent)?;
    let (mut reports, _sent, _kept) = reports();
    let (attached, attachments) = mailbox();
    reports.renderer =
        attached.outlet(
            |attachment: SurfaceAttachment<NativeWindow, _>| match attachment {
                SurfaceAttachment::Attach(attach) => {
                    Attachment::Attached(attach.surface, attach.control)
                }
                SurfaceAttachment::Control { message, .. } => match message {},
                SurfaceAttachment::Detach(_) => Attachment::Detached,
            },
        );
    let (pushed, received) = mailbox();
    let added = AddedScreens::new(display(Density::ONE));
    let car: OutputId =
        (added.add(display(Density::ONE))).map_err(crate::host::AospHostError::NumberScreen)?;
    let timing = WindowTiming {
        presentation: Presentation::AtOnce,
        reports_presentation: true,
        display_frames: Some(requests),
    };
    let mut state = HostState::new(timing, added, Arc::default(), drop);
    state.screens.admit_added(&reports);
    for output in [MAIN_SCREEN, car] {
        let window = HostWindow::display_timed(window(&DisplaySurface::new(SIDE, SIDE)));
        let created = HostMessage::Screen(output, ScreenMessage::SurfaceCreated(window));
        let _requests_open = state.handle(created, &received, &reports)?;
    }
    pushed.deliver(PlatformRequest::Surface(create(first_surface()?)))?;
    pushed.deliver(PlatformRequest::Surface(create_on(second_surface()?, car)))?;
    let _requests_open = state.handle(HostMessage::Requests, &received, &reports)?;
    let mut controls: Vec<(SurfaceId, NativeWindow)> = (attachments.take_arrived()?.into_iter())
        .filter_map(|attachment| match attachment {
            Attachment::Attached(surface, control) => Some((surface, control)),
            Attachment::Detached => None,
        })
        .collect();
    assert_eq!(
        (controls.iter())
            .map(|(surface, _)| *surface)
            .collect::<Vec<_>>(),
        [first_surface()?, second_surface()?]
    );
    assert_eq!(
        requested
            .take_woken()
            .map_err(TestError::ReadRequestEvent)?,
        NextFrameCallback::Unneeded
    );
    for (_surface, control) in &mut controls {
        present(control, sized_viewport());
    }
    assert_eq!(
        requested
            .take_woken()
            .map_err(TestError::ReadRequestEvent)?,
        NextFrameCallback::Unneeded
    );
    for (_surface, control) in &mut controls {
        prepare(control, Viewport::default());
    }
    assert_eq!(
        requested
            .take_woken()
            .map_err(TestError::ReadRequestEvent)?,
        NextFrameCallback::Unneeded
    );
    for (_surface, control) in &mut controls {
        prepare(control, sized_viewport());
    }
    assert_eq!(
        requested
            .take_woken()
            .map_err(TestError::ReadRequestEvent)?,
        NextFrameCallback::Post
    );
    assert_eq!(requested.take_due(), BTreeSet::from([first_surface()?]));
    Ok(())
}

#[test]
fn a_timed_display_frame_forwards_its_frame_and_expected_presentation_times()
-> Result<(), TestError> {
    let mut host = shown()?;
    let timing = DisplayFrameTiming {
        frame_time: Duration::from_millis(100),
        expected_presentation: Some(Duration::from_millis(111)),
    };
    host.handle(HostMessage::DisplayFrame {
        requested: BTreeSet::from([first_surface()?]),
        timing: Some(timing),
    })?;
    assert_eq!(
        host.sent()?,
        [Sent::DisplayReadyAt(first_surface()?, timing)]
    );
    Ok(())
}

#[test]
fn display_timed_windows_track_and_forward_presentation_feedback_to_the_scheduler()
-> Result<(), TestError> {
    let (mut reports, sent, _kept) = reports();
    let (attached, attachments) = mailbox();
    reports.renderer =
        attached.outlet(
            |attachment: SurfaceAttachment<NativeWindow, _>| match attachment {
                SurfaceAttachment::Attach(attach) => {
                    Attachment::Attached(attach.surface, attach.control)
                }
                SurfaceAttachment::Control { message, .. } => match message {},
                SurfaceAttachment::Detach(_) => Attachment::Detached,
            },
        );
    let (pushed, received) = mailbox();
    let added = AddedScreens::new(display(Density::ONE));
    let timing = WindowTiming {
        presentation: Presentation::AtOnce,
        reports_presentation: true,
        display_frames: None,
    };
    let mut state = HostState::new(timing, added, Arc::default(), drop);
    state.screens.admit_added(&reports);
    let window = HostWindow::display_timed(window(&DisplaySurface::new(SIDE, SIDE)));
    let created = HostMessage::Screen(MAIN_SCREEN, ScreenMessage::SurfaceCreated(window));
    assert!(state.handle(created, &received, &reports)?.is_continue());
    pushed.deliver(PlatformRequest::Surface(create(first_surface()?)))?;
    assert!(
        state
            .handle(HostMessage::Requests, &received, &reports)?
            .is_continue()
    );
    assert_ne!(sent.take_arrived()?, Vec::<Sent>::new());
    let mut controls: Vec<NativeWindow> = (attachments.take_arrived()?.into_iter())
        .filter_map(|attachment| match attachment {
            Attachment::Attached(_, control) => Some(control),
            Attachment::Detached => None,
        })
        .collect();
    assert_eq!(controls.len(), 1);
    assert!(controls[0].tracks_presentation());
    let flags = PresentationFlags::new([
        PresentationFlag::Vsync,
        PresentationFlag::HardwareClock,
        PresentationFlag::HardwareCompletion,
    ]);
    let refresh = Some(Duration::from_nanos(11_111_111));
    let presented_at = Duration::from_millis(250);
    controls[0].presented(PresentationFeedback {
        frame: FrameTime {
            sequence: 7,
            ..FrameTime::default()
        },
        time: presented_at,
        refresh,
        flags,
    });
    assert_eq!(
        sent.take_arrived()?,
        [Sent::Presented {
            surface: first_surface()?,
            sequence: 7,
            time: Some(presented_at),
            refresh,
            flags,
        }]
    );
    Ok(())
}
