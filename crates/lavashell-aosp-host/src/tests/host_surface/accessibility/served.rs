// SPDX-License-Identifier: GPL-3.0-only
use super::{BUTTON, Fixture, RecordedChanges, at};
use crate::accessibility::{
    AccessibleAction, AccessibleActionOutcome, AccessibleChange, AccessibleView, FocusKind,
};
use crate::tests::host_surface::{
    KeptReports, SIDE, Sent, TestError, configuration, create, first_surface, host_with,
    reports_sent_to, take_until, window,
};
use crate::tests::simulated::DisplaySurface;
use accesskit::{Action, ActionRequest, TreeId};
use lavashell_actor::mailbox;
use lavashell_core::platform::ColorScheme;
use lavashell_platform::{
    AccessibilityEvent, AccessibilityRequest, PlatformLinks, PlatformRequest,
};
use std::{panic, thread};

#[test]
fn a_served_host_screen_reads_the_tree_and_performs_actions_through_its_methods()
-> Result<(), TestError> {
    let (host, screen) = host_with(configuration(ColorScheme::Light))?;
    screen.surface_created(window(&DisplaySurface::new(SIDE, SIDE)));
    let (requests, received) = mailbox();
    requests.deliver(PlatformRequest::Surface(create(first_surface()?)))?;
    let (sender, sent) = mailbox();
    let reports = reports_sent_to(&sender, &KeptReports::default());
    drop(sender);
    let recorded = RecordedChanges::new();
    let answers = thread::scope(|scope| {
        let serving = scope.spawn(move || {
            let links = PlatformLinks {
                reports,
                requests: received,
            };
            host.serve(|link| link.serve(links, None))
        });
        screen.attach_accessibility_events(recorded.sink());
        screen.accessibility_enabled(true)?;
        let activated = Sent::Accessibility(AccessibilityEvent::Activate(first_surface()?));
        let mut taken = take_until(&sent, &activated)?;
        let tree = Box::new(Fixture::new().update());
        let surface = first_surface()?;
        requests.deliver(PlatformRequest::Accessibility(
            AccessibilityRequest::Publish { surface, tree },
        ))?;
        let published = recorded.changes.recv().map_err(TestError::Unanswered)?;
        let root = screen.accessible_node(AccessibleView::Host)?;
        let button = (root.as_ref())
            .and_then(|root| root.children.first().copied())
            .ok_or(TestError::NoAccessibleNode(AccessibleView::Host))?;
        let clicked = screen.perform_accessible_action(button, AccessibleAction::Click)?;
        let focused =
            screen.perform_accessible_action(button, AccessibleAction::AccessibilityFocus)?;
        let accessibility_focus = screen.focused_accessible_view(FocusKind::Accessibility)?;
        let explored = screen.explore_by_touch(Some(at(2.0, 1.5)))?;
        screen.accessibility_enabled(false)?;
        let deactivated = Sent::Accessibility(AccessibilityEvent::Deactivate(first_surface()?));
        taken.extend(take_until(&sent, &deactivated)?);
        drop(screen);
        drop(requests);
        let served = (serving.join()).unwrap_or_else(|panicked| panic::resume_unwind(panicked));
        served??;
        Ok::<_, TestError>((
            taken,
            published,
            button,
            clicked,
            focused,
            accessibility_focus,
            explored,
        ))
    })?;
    let (taken, published, button, clicked, focused, accessibility_focus, explored) = answers;
    assert_eq!(
        published,
        [AccessibleChange::ContentChanged(AccessibleView::Host)]
    );
    assert_eq!(
        (clicked, focused),
        (
            AccessibleActionOutcome::Requested,
            AccessibleActionOutcome::AccessibilityFocusMoved
        )
    );
    assert_eq!(
        (accessibility_focus, explored),
        (Some(button), Some(button))
    );
    let click = ActionRequest {
        action: Action::Click,
        target_tree: TreeId::ROOT,
        target_node: BUTTON,
        data: None,
    };
    let accessibility: Vec<_> = (taken.into_iter())
        .filter(|sent| matches!(sent, Sent::Accessibility(_)))
        .collect();
    assert_eq!(
        accessibility,
        [
            Sent::Accessibility(AccessibilityEvent::Activate(first_surface()?)),
            Sent::Accessibility(AccessibilityEvent::Action(first_surface()?, click)),
            Sent::Accessibility(AccessibilityEvent::Deactivate(first_surface()?)),
        ]
    );
    assert_eq!(
        recorded.take(),
        [
            AccessibleChange::AccessibilityFocused(button),
            AccessibleChange::HoverEntered(button),
        ]
    );
    Ok(())
}
