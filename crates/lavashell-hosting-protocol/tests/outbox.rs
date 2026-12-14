// SPDX-License-Identifier: GPL-3.0-only
#![forbid(unsafe_code)]

mod fixtures;

use fixtures::{facts_in, pointer_move, present_now, pull, request_surface, viewport_of_width};
use lavashell_actor::{Closed, Merge, mailbox};
use lavashell_core::accessibility::{AccessibilityAction, ActionRequest};
use lavashell_core::platform::ColorScheme;
use lavashell_core::ui::NodeId;
use lavashell_core::units::NumberError;
use lavashell_core::view::{Cursor, InputAnswer};
use lavashell_hosting_protocol::{
    AccessibilityControl, AccessibilityRevision, FixedRate, FrameDue, FrameSequence, GuestList,
    GuestMessage, GuestOutgoing, HostMessage, InputSequence, InputVerdict, ListRevision,
    MonotonicInstant, NonZeroDuration, Presented, RefreshConfig, RefreshSetting, RefreshTarget,
    Released, SceneRevision, SurfaceAnswer, SurfaceId, SurfaceOutcome, SurfaceRefusal,
};
use std::time::Duration;

#[derive(Debug, thiserror::Error)]
enum TestError {
    #[error(transparent)]
    Closed(#[from] Closed),
    #[error(transparent)]
    Number(#[from] NumberError),
}

fn take_after_pushing<Item: Merge>(
    items: impl IntoIterator<Item = Item>,
) -> Result<Vec<Item>, Closed> {
    let (sender, receiver) = mailbox();
    for item in items {
        sender.deliver(item)?;
    }
    receiver.take_arrived()
}

fn scene(revision: u64) -> GuestOutgoing {
    GuestOutgoing::List(ListRevision::Scene(SceneRevision(revision)))
}

fn accessibility(revision: u64) -> GuestOutgoing {
    GuestOutgoing::List(ListRevision::Accessibility(AccessibilityRevision(revision)))
}

fn cursor(cursor: Cursor) -> GuestOutgoing {
    GuestOutgoing::Message(GuestMessage::Cursor(cursor))
}

fn guest(message: GuestMessage) -> GuestOutgoing {
    GuestOutgoing::Message(message)
}

fn set_refresh(target: RefreshTarget, refresh: RefreshConfig) -> GuestOutgoing {
    guest(GuestMessage::SetRefresh(RefreshSetting { target, refresh }))
}

fn at_millis(milliseconds: u64) -> MonotonicInstant {
    MonotonicInstant(Duration::from_millis(milliseconds))
}

fn frame_due(target: RefreshTarget, sequence: u64) -> HostMessage {
    HostMessage::FrameDue(FrameDue {
        target,
        presentation: at_millis(sequence * 16),
        refresh: NonZeroDuration::new(Duration::from_millis(16)),
        sequence: FrameSequence(sequence),
    })
}

fn presented(target: RefreshTarget, sequence: u64) -> HostMessage {
    HostMessage::Presented(Presented {
        target,
        sequence: Some(FrameSequence(sequence)),
        at: at_millis(sequence * 16),
        refresh: None,
    })
}

fn released(surface: u64) -> HostMessage {
    HostMessage::Released(Released {
        surface: SurfaceId(surface),
        buffer: 0,
        after: None,
    })
}

const VIDEO: RefreshTarget = RefreshTarget::Surface(SurfaceId(7));

#[test]
fn host_state_updates_fold_into_the_latest_one_between_ordered_events() -> Result<(), TestError> {
    let taken = take_after_pushing([
        viewport_of_width(100.0)?,
        viewport_of_width(200.0)?,
        facts_in(ColorScheme::Light),
        facts_in(ColorScheme::Dark),
        pointer_move(1, 1.0),
        pointer_move(2, 2.0),
        viewport_of_width(300.0)?,
    ])?;
    assert_eq!(
        taken,
        [
            viewport_of_width(200.0)?,
            facts_in(ColorScheme::Dark),
            pointer_move(1, 1.0),
            pointer_move(2, 2.0),
            viewport_of_width(300.0)?,
        ]
    );
    Ok(())
}

#[test]
fn a_pending_pull_of_a_list_is_replaced_by_the_later_pull_of_that_list_and_keeps_its_demand()
-> Result<(), TestError> {
    let taken = take_after_pushing([
        pull(GuestList::Scene, 3),
        pull(GuestList::Accessibility, 40),
        pull(GuestList::Scene, 9),
        pointer_move(1, 1.0),
        pull(GuestList::Scene, 6),
    ])?;
    assert_eq!(
        taken,
        [
            pull(GuestList::Accessibility, 40),
            pull(GuestList::Scene, 9),
            pointer_move(1, 1.0),
            pull(GuestList::Scene, 6),
        ]
    );
    Ok(())
}

#[test]
fn host_state_updates_pass_a_closed_intake_while_ordered_events_wait_for_it()
-> Result<(), TestError> {
    let passes = [
        viewport_of_width(100.0)?,
        facts_in(ColorScheme::Dark),
        pull(GuestList::Scene, 1),
        frame_due(VIDEO, 1),
        presented(RefreshTarget::Scene, 1),
        pointer_move(1, 1.0),
        HostMessage::Surface(SurfaceAnswer {
            surface: SurfaceId(7),
            outcome: SurfaceOutcome::Refused(SurfaceRefusal::OutOfDeviceMemory),
        }),
        released(7),
        HostMessage::Accessibility(AccessibilityControl::Activate),
        HostMessage::Accessibility(AccessibilityControl::Deactivate),
        HostMessage::Accessibility(AccessibilityControl::Action(ActionRequest {
            target: NodeId(3),
            action: AccessibilityAction::Activate,
        })),
    ]
    .map(|message| message.passes_closed_intake());
    assert_eq!(
        passes,
        [
            true, true, true, true, true, false, false, false, false, false, false
        ]
    );
    Ok(())
}

#[test]
fn accessibility_controls_keep_their_order_around_state_updates() -> Result<(), Closed> {
    let focus = || {
        HostMessage::Accessibility(AccessibilityControl::Action(ActionRequest {
            target: NodeId(7),
            action: AccessibilityAction::Focus,
        }))
    };
    let taken = take_after_pushing([
        pull(GuestList::Accessibility, u32::MAX),
        HostMessage::Accessibility(AccessibilityControl::Activate),
        focus(),
        pull(GuestList::Accessibility, 0),
        HostMessage::Accessibility(AccessibilityControl::Deactivate),
    ])?;
    assert_eq!(
        taken,
        [
            pull(GuestList::Accessibility, u32::MAX),
            HostMessage::Accessibility(AccessibilityControl::Activate),
            focus(),
            pull(GuestList::Accessibility, 0),
            HostMessage::Accessibility(AccessibilityControl::Deactivate),
        ]
    );
    Ok(())
}

#[test]
fn frame_timing_replaces_the_pending_timing_of_its_target_between_ordered_events()
-> Result<(), Closed> {
    let taken = take_after_pushing([
        frame_due(RefreshTarget::Scene, 1),
        frame_due(VIDEO, 1),
        presented(VIDEO, 1),
        frame_due(RefreshTarget::Scene, 2),
        presented(VIDEO, 2),
        released(7),
        frame_due(VIDEO, 2),
        frame_due(VIDEO, 3),
    ])?;
    assert_eq!(
        taken,
        [
            frame_due(VIDEO, 1),
            frame_due(RefreshTarget::Scene, 2),
            presented(VIDEO, 2),
            released(7),
            frame_due(VIDEO, 3),
        ]
    );
    Ok(())
}

#[test]
fn guest_list_revisions_and_state_fold_into_the_latest_while_surface_messages_stay_ordered()
-> Result<(), Closed> {
    let taken = take_after_pushing([
        scene(1),
        cursor(Cursor::Text),
        scene(2),
        guest(request_surface(7)),
        guest(present_now(7, None)),
        scene(3),
        accessibility(1),
        accessibility(2),
        cursor(Cursor::Text),
        cursor(Cursor::Pointer),
    ])?;
    assert_eq!(
        taken,
        [
            cursor(Cursor::Text),
            scene(2),
            guest(request_surface(7)),
            guest(present_now(7, None)),
            scene(3),
            accessibility(2),
            cursor(Cursor::Pointer),
        ]
    );
    Ok(())
}

#[test]
fn a_refresh_setting_replaces_the_pending_setting_of_its_target_between_ordered_events()
-> Result<(), Closed> {
    let every_frame = RefreshConfig::Fixed(FixedRate::Display);
    let taken = take_after_pushing([
        set_refresh(RefreshTarget::Scene, RefreshConfig::Variable),
        set_refresh(VIDEO, RefreshConfig::Variable),
        set_refresh(RefreshTarget::Scene, every_frame),
        guest(present_now(7, Some(0))),
        set_refresh(VIDEO, every_frame),
    ])?;
    assert_eq!(
        taken,
        [
            set_refresh(VIDEO, RefreshConfig::Variable),
            set_refresh(RefreshTarget::Scene, every_frame),
            guest(present_now(7, Some(0))),
            set_refresh(VIDEO, every_frame),
        ]
    );
    Ok(())
}

#[test]
fn guest_list_revisions_and_state_pass_a_closed_intake_while_surface_and_input_messages_wait_for_it()
 {
    let passes = [
        scene(1),
        accessibility(1),
        cursor(Cursor::Text),
        set_refresh(VIDEO, RefreshConfig::Variable),
        guest(request_surface(7)),
        guest(present_now(7, None)),
        guest(GuestMessage::DestroySurface(SurfaceId(7))),
        guest(GuestMessage::InputVerdict(InputVerdict {
            sequence: InputSequence(1),
            outcome: InputAnswer::Unhandled,
        })),
    ]
    .map(|outgoing| outgoing.passes_closed_intake());
    assert_eq!(passes, [true, true, true, true, false, false, false, false]);
}
