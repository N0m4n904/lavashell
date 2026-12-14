// SPDX-License-Identifier: GPL-3.0-only
use super::super::{create, first_surface, second_surface};
use super::{
    DragReport, Dragging, DropWatch, DroppedClip, HostWindow, Moment, Observed, at, read_to_end,
    serve_drags, watch_drops,
};
use crate::clip::{ClipOffer, ClipText};
use crate::drag::{DragHandling, DragInput};
use crate::tests::TestError;
use crate::tests::clipboard::text_formats;
use lavashell_core::FlagSet;
use lavashell_core::prelude::{DpExt, Point};
use lavashell_core::surface::SurfaceId;
use lavashell_core::transfer::{DragAction, DragActions, DropAcceptance, TextFormat, TransferId};
use lavashell_platform::{
    DragDevice, DragReceiveRefusal, DragTargetEvent, DragTargetRequest, FormatId, PlatformRequest,
    SurfaceRequest,
};
use std::os::fd::OwnedFd;

const IMAGE: &str = "image/png";
const MAIN_SCREEN_DRAGS: DragDevice = DragDevice(0);

fn text_and_image() -> ClipOffer {
    ClipOffer {
        text: true,
        stream_types: vec![IMAGE.to_owned()],
    }
}

fn point(x: f64, y: f64) -> Point {
    Point::new(x.dp(), y.dp())
}

fn plain_text() -> FormatId {
    FormatId(TextFormat::Plain.mime_type().to_owned())
}

fn copy_of(format: &FormatId) -> DropAcceptance {
    DropAcceptance {
        mime_type: format.0.clone(),
        action: DragAction::Copy,
    }
}

fn dropped_text(watch: &DropWatch, text: &str) -> DroppedClip {
    watch.clip(ClipText::Text(text.to_owned()), None)
}

fn reached(moment: Moment) -> Observed {
    Observed::Reached(moment)
}

fn unexpected(reports: Vec<DragReport>) -> TestError {
    TestError::UnexpectedDrags(reports)
}

impl Dragging<'_> {
    fn enter_at(&self, x: f64, y: f64) -> Result<TransferId, TestError> {
        assert_eq!(
            self.input(DragInput::Started(text_and_image()))?,
            DragHandling::Handled
        );
        assert_eq!(self.input(DragInput::Entered)?, DragHandling::Handled);
        assert_eq!(
            self.input(DragInput::Location(at(x, y)))?,
            DragHandling::Handled
        );
        let mut reports = self.arrived()?;
        match (reports.pop(), reports.is_empty()) {
            (Some(DragReport::Target(DragTargetEvent::Enter { offer, .. })), true) => Ok(offer.id),
            (last, _) => Err(unexpected(reports.into_iter().chain(last).collect())),
        }
    }

    fn answer(&self, id: TransferId, acceptance: Option<DropAcceptance>) -> Result<(), TestError> {
        self.request_from_target(DragTargetRequest::Answer(id, acceptance))?;
        self.wait_for_host()
    }

    fn drop_clip(&self, clip: DroppedClip, x: f64, y: f64) -> Result<DragHandling, TestError> {
        self.input(DragInput::Dropped(at(x, y), Box::new(clip)))
    }

    fn replace_the_surface(&self) -> Result<(), TestError> {
        for request in [
            SurfaceRequest::Destroy(first_surface()?),
            SurfaceRequest::Release(first_surface()?),
            create(second_surface()?),
        ] {
            self.requests.deliver(PlatformRequest::Surface(request))?;
        }
        self.wait_for_attach(second_surface()?)?;
        assert!(self.arrived()?.is_empty());
        Ok(())
    }

    fn receive(
        &self,
        id: TransferId,
        format: FormatId,
    ) -> Result<Result<OwnedFd, DragReceiveRefusal>, TestError> {
        self.request_from_target(DragTargetRequest::Receive(id, format))?;
        let mut reports = self.next(1)?;
        match (reports.pop(), reports.is_empty()) {
            (Some(DragReport::Target(DragTargetEvent::ReceiveStarted(started, pipe))), true)
                if started == id =>
            {
                Ok(pipe.map(OwnedFd::from))
            }
            (last, _) => Err(unexpected(reports.into_iter().chain(last).collect())),
        }
    }
}

fn assert_dropped(reports: &[DragReport], id: TransferId) {
    assert!(
        matches!(
            reports,
            [DragReport::Target(DragTargetEvent::Drop(dropped))] if *dropped == id
        ),
        "a drop at the reported location reports no motion: {reports:?}"
    );
}

fn assert_entered_on(
    report: Option<DragReport>,
    surface: SurfaceId,
    position: Point,
) -> Result<TransferId, TestError> {
    match report {
        Some(DragReport::Target(DragTargetEvent::Enter { device, offer }))
            if device == MAIN_SCREEN_DRAGS
                && offer.surface == surface
                && offer.position == position =>
        {
            Ok(offer.id)
        }
        other => Err(unexpected(other.into_iter().collect())),
    }
}

fn assert_motion_then_drop(reports: &[DragReport], id: TransferId, position: Point) {
    assert!(
        matches!(
            reports,
            [
                DragReport::Target(DragTargetEvent::Motion(moved, at)),
                DragReport::Target(DragTargetEvent::Drop(dropped)),
            ] if *moved == id && *at == position && *dropped == id
        ),
        "{reports:?}"
    );
}

#[test]
fn entering_reports_the_offered_formats_copy_as_the_only_action_and_the_first_location()
-> Result<(), TestError> {
    serve_drags(HostWindow::Created, |dragging| {
        assert_eq!(
            dragging.input(DragInput::Started(text_and_image()))?,
            DragHandling::Handled
        );
        assert_eq!(dragging.input(DragInput::Entered)?, DragHandling::Handled);
        assert!(dragging.arrived()?.is_empty());
        assert_eq!(
            dragging.input(DragInput::Location(at(10.0, 6.0)))?,
            DragHandling::Handled
        );
        let mut entered = dragging.arrived()?;
        let Some(DragReport::Target(DragTargetEvent::Enter { device, offer })) = entered.pop()
        else {
            return Err(unexpected(entered));
        };
        assert!(entered.is_empty());
        let mut offered: Vec<String> = text_formats().into_iter().map(|format| format.0).collect();
        offered.push(IMAGE.to_owned());
        assert_eq!(device, MAIN_SCREEN_DRAGS);
        assert_eq!(offer.surface, first_surface()?);
        assert_eq!(offer.position, point(10.0, 6.0));
        assert_eq!(offer.mime_types, offered);
        assert_eq!(offer.actions, DragActions::new([DragAction::Copy]));
        assert_eq!(offer.selected_action, Some(DragAction::Copy));
        assert_eq!(
            dragging.input(DragInput::Location(at(12.0, 6.0)))?,
            DragHandling::Handled
        );
        assert!(
            matches!(
                dragging.arrived()?.as_slice(),
                [DragReport::Target(DragTargetEvent::Motion(moved, position))]
                    if *moved == offer.id && *position == point(12.0, 6.0)
            ),
            "the second location moves the entered offer"
        );
        Ok(())
    })
}

#[test]
fn an_offer_without_any_format_is_not_wanted() -> Result<(), TestError> {
    serve_drags(HostWindow::Created, |dragging| {
        let empty = ClipOffer {
            text: false,
            stream_types: Vec::new(),
        };
        assert_eq!(
            dragging.input(DragInput::Started(empty))?,
            DragHandling::Unhandled
        );
        Ok(())
    })
}

#[test]
fn an_accepted_drop_streams_the_dropped_text_and_keeps_the_clip_until_finished()
-> Result<(), TestError> {
    let observed = watch_drops(HostWindow::Created, |dragging, watch| {
        let id = dragging.enter_at(10.0, 6.0)?;
        dragging.answer(id, Some(copy_of(&plain_text())))?;
        assert_eq!(
            dragging.drop_clip(dropped_text(watch, "dropped"), 11.0, 7.0)?,
            DragHandling::Handled
        );
        watch.reach(Moment::DropAnswered);
        assert_motion_then_drop(&dragging.arrived()?, id, point(11.0, 7.0));
        let pipe = dragging
            .receive(id, plain_text())?
            .map_err(unexpected_refusal)?;
        assert_eq!(read_to_end(pipe)?, b"dropped");
        watch.reach(Moment::Received);
        dragging.request_from_target(DragTargetRequest::Finish(id))?;
        dragging.wait_for_host()?;
        watch.reach(Moment::RequestHandled);
        assert_eq!(
            dragging.input(DragInput::Ended { dropped: true })?,
            DragHandling::Handled
        );
        assert!(dragging.arrived()?.is_empty());
        Ok(())
    })?;
    assert_eq!(
        observed,
        [
            reached(Moment::DropAnswered),
            reached(Moment::Received),
            Observed::Released,
            reached(Moment::RequestHandled),
        ]
    );
    Ok(())
}

#[test]
fn a_drop_that_the_runtime_has_not_answered_yet_is_refused_but_keeps_the_clip_for_the_runtime()
-> Result<(), TestError> {
    let observed = watch_drops(HostWindow::Created, |dragging, watch| {
        let id = dragging.enter_at(10.0, 6.0)?;
        assert_eq!(
            dragging.drop_clip(dropped_text(watch, "unanswered"), 10.0, 6.0)?,
            DragHandling::Unhandled
        );
        watch.reach(Moment::DropAnswered);
        assert_dropped(&dragging.arrived()?, id);
        let pipe = dragging
            .receive(id, plain_text())?
            .map_err(unexpected_refusal)?;
        assert_eq!(read_to_end(pipe)?, b"unanswered");
        watch.reach(Moment::Received);
        dragging.request_from_target(DragTargetRequest::Release(id))?;
        dragging.wait_for_host()?;
        watch.reach(Moment::RequestHandled);
        Ok(())
    })?;
    assert_eq!(
        observed,
        [
            reached(Moment::DropAnswered),
            reached(Moment::Received),
            Observed::Released,
            reached(Moment::RequestHandled),
        ]
    );
    Ok(())
}

#[test]
fn a_location_at_the_reported_point_reports_no_motion() -> Result<(), TestError> {
    serve_drags(HostWindow::Created, |dragging| {
        let id = dragging.enter_at(10.0, 6.0)?;
        assert_eq!(
            dragging.input(DragInput::Location(at(10.0, 6.0)))?,
            DragHandling::Handled
        );
        assert!(dragging.arrived()?.is_empty());
        assert_eq!(
            dragging.input(DragInput::Location(at(11.0, 6.0)))?,
            DragHandling::Handled
        );
        assert!(matches!(
            dragging.arrived()?.as_slice(),
            [DragReport::Target(DragTargetEvent::Motion(moved, position))]
                if *moved == id && *position == point(11.0, 6.0)
        ));
        Ok(())
    })
}

#[test]
fn a_location_on_a_replaced_surface_leaves_the_old_offer_and_enters_the_new_surface()
-> Result<(), TestError> {
    let observed = watch_drops(HostWindow::Created, |dragging, watch| {
        let old = dragging.enter_at(10.0, 6.0)?;
        dragging.replace_the_surface()?;
        assert_eq!(
            dragging.input(DragInput::Location(at(12.0, 8.0)))?,
            DragHandling::Handled
        );
        let mut reports = dragging.arrived()?.into_iter();
        assert!(matches!(
            reports.next(),
            Some(DragReport::Target(DragTargetEvent::Leave(left))) if left == old
        ));
        let new = assert_entered_on(reports.next(), second_surface()?, point(12.0, 8.0))?;
        assert!(reports.next().is_none());
        assert_ne!(new, old);
        dragging.answer(new, Some(copy_of(&plain_text())))?;
        assert_eq!(
            dragging.drop_clip(dropped_text(watch, "moved over"), 12.0, 8.0)?,
            DragHandling::Handled
        );
        watch.reach(Moment::DropAnswered);
        assert_dropped(&dragging.arrived()?, new);
        Ok(())
    })?;
    assert_eq!(
        observed,
        [reached(Moment::DropAnswered), Observed::Released]
    );
    Ok(())
}

#[test]
fn a_drop_on_a_replaced_surface_leaves_the_old_offer_and_drops_on_the_new_surface()
-> Result<(), TestError> {
    let observed = watch_drops(HostWindow::Created, |dragging, watch| {
        let old = dragging.enter_at(10.0, 6.0)?;
        dragging.answer(old, Some(copy_of(&plain_text())))?;
        dragging.replace_the_surface()?;
        assert_eq!(
            dragging.drop_clip(dropped_text(watch, "dropped over"), 12.0, 8.0)?,
            DragHandling::Unhandled
        );
        watch.reach(Moment::DropAnswered);
        let mut reports = dragging.arrived()?.into_iter();
        assert!(matches!(
            reports.next(),
            Some(DragReport::Target(DragTargetEvent::Leave(left))) if left == old
        ));
        let new = assert_entered_on(reports.next(), second_surface()?, point(12.0, 8.0))?;
        assert!(matches!(
            reports.next(),
            Some(DragReport::Target(DragTargetEvent::Drop(dropped))) if dropped == new
        ));
        assert!(reports.next().is_none());
        assert!(matches!(
            dragging.receive(old, plain_text())?,
            Err(DragReceiveRefusal::UnknownOffer)
        ));
        let pipe = dragging
            .receive(new, plain_text())?
            .map_err(unexpected_refusal)?;
        assert_eq!(read_to_end(pipe)?, b"dropped over");
        watch.reach(Moment::Received);
        Ok(())
    })?;
    assert_eq!(
        observed,
        [
            reached(Moment::DropAnswered),
            reached(Moment::Received),
            Observed::Released,
        ]
    );
    Ok(())
}

#[test]
fn the_latest_answer_before_the_drop_decides_the_drop() -> Result<(), TestError> {
    let observed = watch_drops(HostWindow::Created, |dragging, watch| {
        let refused = dragging.enter_at(10.0, 6.0)?;
        dragging.answer(refused, Some(copy_of(&plain_text())))?;
        dragging.answer(refused, None)?;
        assert_eq!(
            dragging.drop_clip(dropped_text(watch, "refused"), 10.0, 6.0)?,
            DragHandling::Unhandled
        );
        watch.reach(Moment::DropAnswered);
        assert_dropped(&dragging.arrived()?, refused);
        dragging.request_from_target(DragTargetRequest::Release(refused))?;
        dragging.wait_for_host()?;
        assert_eq!(
            dragging.input(DragInput::Ended { dropped: false })?,
            DragHandling::Handled
        );
        let accepted = dragging.enter_at(10.0, 6.0)?;
        assert_ne!(accepted, refused);
        dragging.answer(accepted, None)?;
        dragging.answer(accepted, Some(copy_of(&plain_text())))?;
        assert_eq!(
            dragging.drop_clip(dropped_text(watch, "accepted"), 10.0, 6.0)?,
            DragHandling::Handled
        );
        watch.reach(Moment::DropAnswered);
        Ok(())
    })?;
    assert_eq!(
        observed,
        [
            reached(Moment::DropAnswered),
            Observed::Released,
            reached(Moment::DropAnswered),
            Observed::Released,
        ]
    );
    Ok(())
}

#[test]
fn an_answer_for_an_offer_that_already_left_decides_nothing() -> Result<(), TestError> {
    let observed = watch_drops(HostWindow::Created, |dragging, watch| {
        let left = dragging.enter_at(10.0, 6.0)?;
        assert_eq!(dragging.input(DragInput::Exited)?, DragHandling::Handled);
        assert_eq!(dragging.input(DragInput::Entered)?, DragHandling::Handled);
        assert_eq!(
            dragging.input(DragInput::Location(at(10.0, 6.0)))?,
            DragHandling::Handled
        );
        let mut reports = dragging.arrived()?;
        let (Some(DragReport::Target(DragTargetEvent::Enter { offer, .. })), true) =
            (reports.pop(), reports.len() == 1)
        else {
            return Err(unexpected(reports));
        };
        assert!(matches!(
            reports.as_slice(),
            [DragReport::Target(DragTargetEvent::Leave(gone))] if *gone == left
        ));
        assert_ne!(offer.id, left);
        dragging.answer(left, Some(copy_of(&plain_text())))?;
        assert_eq!(
            dragging.drop_clip(dropped_text(watch, "left"), 10.0, 6.0)?,
            DragHandling::Unhandled
        );
        watch.reach(Moment::DropAnswered);
        assert_dropped(&dragging.arrived()?, offer.id);
        Ok(())
    })?;
    assert_eq!(
        observed,
        [reached(Moment::DropAnswered), Observed::Released]
    );
    Ok(())
}

#[test]
fn a_released_drop_releases_the_clip() -> Result<(), TestError> {
    let observed = watch_drops(HostWindow::Created, |dragging, watch| {
        let id = dragging.enter_at(10.0, 6.0)?;
        dragging.answer(id, Some(copy_of(&plain_text())))?;
        assert_eq!(
            dragging.drop_clip(dropped_text(watch, "released"), 10.0, 6.0)?,
            DragHandling::Handled
        );
        watch.reach(Moment::DropAnswered);
        dragging.request_from_target(DragTargetRequest::Release(id))?;
        dragging.wait_for_host()?;
        watch.reach(Moment::RequestHandled);
        Ok(())
    })?;
    assert_eq!(
        observed,
        [
            reached(Moment::DropAnswered),
            Observed::Released,
            reached(Moment::RequestHandled),
        ]
    );
    Ok(())
}

#[test]
fn receiving_a_stream_type_copies_the_stream_of_the_dropped_clip() -> Result<(), TestError> {
    let observed = watch_drops(HostWindow::Created, |dragging, watch| {
        let image = FormatId(IMAGE.to_owned());
        let id = dragging.enter_at(10.0, 6.0)?;
        dragging.answer(id, Some(copy_of(&image)))?;
        let stream: &[u8] = b"image bytes";
        let clip = watch.clip(ClipText::Empty, Some((IMAGE, stream)));
        assert_eq!(dragging.drop_clip(clip, 10.0, 6.0)?, DragHandling::Handled);
        assert_dropped(&dragging.arrived()?, id);
        let pipe = dragging.receive(id, image)?.map_err(unexpected_refusal)?;
        assert_eq!(read_to_end(pipe)?, b"image bytes");
        watch.reach(Moment::Received);
        dragging.request_from_target(DragTargetRequest::Finish(id))?;
        dragging.wait_for_host()?;
        watch.reach(Moment::RequestHandled);
        Ok(())
    })?;
    assert_eq!(
        observed,
        [
            reached(Moment::Received),
            Observed::Released,
            reached(Moment::RequestHandled),
        ]
    );
    Ok(())
}

#[test]
fn receiving_a_format_that_the_dropped_clip_lacks_finds_no_format() -> Result<(), TestError> {
    let observed = watch_drops(HostWindow::Created, |dragging, watch| {
        let id = dragging.enter_at(10.0, 6.0)?;
        dragging.answer(id, Some(copy_of(&plain_text())))?;
        assert_eq!(
            dragging.drop_clip(watch.clip(ClipText::Unreadable, None), 10.0, 6.0)?,
            DragHandling::Handled
        );
        assert_dropped(&dragging.arrived()?, id);
        assert!(matches!(
            dragging.receive(id, plain_text())?,
            Err(DragReceiveRefusal::NoFormat)
        ));
        assert!(matches!(
            dragging.receive(id, FormatId(IMAGE.to_owned()))?,
            Err(DragReceiveRefusal::NoFormat)
        ));
        watch.reach(Moment::Received);
        dragging.request_from_target(DragTargetRequest::Release(id))?;
        dragging.wait_for_host()?;
        watch.reach(Moment::RequestHandled);
        Ok(())
    })?;
    assert_eq!(
        observed,
        [
            reached(Moment::Received),
            Observed::Released,
            reached(Moment::RequestHandled),
        ]
    );
    Ok(())
}

#[test]
fn a_drag_that_ends_over_the_surface_cancels_the_entered_offer() -> Result<(), TestError> {
    serve_drags(HostWindow::Created, |dragging| {
        let id = dragging.enter_at(10.0, 6.0)?;
        assert_eq!(
            dragging.input(DragInput::Ended { dropped: false })?,
            DragHandling::Handled
        );
        assert!(matches!(
            dragging.arrived()?.as_slice(),
            [DragReport::Target(DragTargetEvent::Cancelled(cancelled))] if *cancelled == id
        ));
        Ok(())
    })
}

#[test]
fn a_screen_without_a_shown_surface_reports_no_offer_and_refuses_the_drop() -> Result<(), TestError>
{
    let observed = watch_drops(HostWindow::Absent, |dragging, watch| {
        assert_eq!(
            dragging.input(DragInput::Started(text_and_image()))?,
            DragHandling::Handled
        );
        assert_eq!(dragging.input(DragInput::Entered)?, DragHandling::Handled);
        assert_eq!(
            dragging.input(DragInput::Location(at(10.0, 6.0)))?,
            DragHandling::Unhandled
        );
        assert_eq!(
            dragging.drop_clip(dropped_text(watch, "nowhere"), 10.0, 6.0)?,
            DragHandling::Unhandled
        );
        watch.reach(Moment::DropAnswered);
        assert!(dragging.arrived()?.is_empty());
        Ok(())
    })?;
    assert_eq!(
        observed,
        [Observed::Released, reached(Moment::DropAnswered)]
    );
    Ok(())
}

fn unexpected_refusal(refusal: DragReceiveRefusal) -> TestError {
    TestError::RefusedDrop(refusal)
}
