// SPDX-License-Identifier: GPL-3.0-only
use super::{
    Host, KeptReports, SIDE, ScreenMessage, Sent, TestError, configuration, create, display,
    displayed, first_surface, host_with, reports_sent_to, second_surface, shown, take_until,
    two_pixels_per_dp, window,
};
use crate::host::AospError;
use crate::host::edited_field::FieldMessage;
use crate::tests::simulated::{DisplaySurface, HostLink};
use crate::text_input::{
    AnchoredSelection, ComposingText, CursorAnchor, CursorUpdates, EditedText, EditorAction,
    EditorSettings, ImeEdit, InitialText, InputClass, InputConnectionId, InputFlag, InputFlags,
    InputMethodControl, TextVariation,
};
use crate::window_rect::WindowRect;
use lavashell_actor::mailbox;
use lavashell_core::FlagSet;
use lavashell_core::geometry::Rect;
use lavashell_core::input_method::{
    FieldPresses, FieldText, Preedit, SessionId, SurroundingText, TextAction, TextCommand,
    TextHints, TextSession,
};
use lavashell_core::platform::ColorScheme;
use lavashell_core::prelude::{Dp, Px};
use lavashell_core::surface::SurfaceId;
use lavashell_platform::{
    Capability, PlatformLinks, PlatformRequest, SurfaceEvent, SurfaceRequest, TextInputRequest,
};
use lavashell_renderer_vulkan::SwapchainImageAccess;
use std::ops::Range;
use std::sync::mpsc;
use std::{panic, thread};

#[derive(Clone, Debug, PartialEq)]
enum ControlCall {
    Restart,
    Show,
    Hide,
    Selection(Range<u32>, Option<Range<u32>>),
    Anchor(CursorAnchor),
}

struct SentControl(mpsc::Sender<ControlCall>);

impl SentControl {
    fn record(&self, call: ControlCall) {
        if let Err(mpsc::SendError(lost)) = self.0.send(call) {
            log::debug!("the test stopped recording before the call {lost:?}");
        }
    }
}

impl InputMethodControl for SentControl {
    fn restart_input(&self) {
        self.record(ControlCall::Restart);
    }

    fn show_soft_input(&self) {
        self.record(ControlCall::Show);
    }

    fn hide_soft_input(&self) {
        self.record(ControlCall::Hide);
    }

    fn update_selection(&self, selection: Range<u32>, composing: Option<Range<u32>>) {
        self.record(ControlCall::Selection(selection, composing));
    }

    fn update_cursor_anchor(&self, anchor: CursorAnchor) {
        self.record(ControlCall::Anchor(anchor));
    }
}

struct RecordedControl {
    sender: mpsc::Sender<ControlCall>,
    calls: mpsc::Receiver<ControlCall>,
}

impl RecordedControl {
    fn new() -> Self {
        let (sender, calls) = mpsc::channel();
        Self { sender, calls }
    }

    fn control(&self) -> SentControl {
        SentControl(self.sender.clone())
    }

    fn take(&self) -> Vec<ControlCall> {
        self.calls.try_iter().collect()
    }
}

fn take_calls_until(
    calls: &mpsc::Receiver<ControlCall>,
    last: &ControlCall,
) -> Result<Vec<ControlCall>, TestError> {
    let mut taken = Vec::new();
    while !taken.contains(last) {
        taken.push(calls.recv().map_err(TestError::Unanswered)?);
    }
    Ok(taken)
}

fn surrounding(text: &str, cursor: usize, anchor: usize) -> Result<FieldText, TestError> {
    Ok(FieldText::Surrounding(SurroundingText::new(
        text.into(),
        cursor,
        anchor,
    )?))
}

fn session(id: u64, presses: u64, text: FieldText) -> TextSession {
    TextSession {
        id: SessionId(id),
        presses: FieldPresses(presses),
        hints: TextHints::default(),
        multiline: false,
        text,
        caret_rect: None,
    }
}

fn caret(x: f64) -> Rect {
    Rect::new(Dp::new(x), Dp::new(2.0), Dp::new(1.0), Dp::new(5.0))
}

fn commit(text: &str) -> ImeEdit {
    ImeEdit::CommitText {
        text: text.to_owned(),
        new_cursor: 1,
    }
}

fn committed(text: &str) -> [TextCommand; 2] {
    [
        TextCommand::Commit(text.to_owned()),
        TextCommand::SetPreedit(None),
    ]
}

impl Host {
    fn attach(&mut self, control: &RecordedControl) -> Result<(), AospError> {
        let attached = FieldMessage::InputMethodAttached(Box::new(control.control()));
        self.on_main_screen(ScreenMessage::Field(attached))
    }

    fn publish(
        &mut self,
        surface: SurfaceId,
        session: Option<TextSession>,
    ) -> Result<(), AospError> {
        let request = TextInputRequest { surface, session };
        self.request(PlatformRequest::TextInput(request))
    }

    fn publish_first(&mut self, session: TextSession) -> Result<(), TestError> {
        Ok(self.publish(first_surface()?, Some(session))?)
    }

    fn connection(&mut self) -> Result<InputConnectionId, TestError> {
        let settings = self.settings()?.ok_or(TestError::NoEditorSettings)?;
        Ok(settings.connection)
    }

    fn ime(&mut self, edit: ImeEdit) -> Result<(), TestError> {
        let connection = self.connection()?;
        Ok(self.ime_through(connection, edit)?)
    }

    fn ime_through(
        &mut self,
        connection: InputConnectionId,
        edit: ImeEdit,
    ) -> Result<(), AospError> {
        let edited = FieldMessage::Edited(connection, edit);
        self.on_main_screen(ScreenMessage::Field(edited))
    }

    fn edited(&mut self) -> Result<Option<EditedText>, TestError> {
        let (reply, answer) = mpsc::sync_channel(1);
        self.on_main_screen(ScreenMessage::Field(FieldMessage::EditedTextAsked(reply)))?;
        answer.recv().map_err(TestError::Unanswered)
    }

    fn settings(&mut self) -> Result<Option<EditorSettings>, TestError> {
        let (reply, answer) = mpsc::sync_channel(1);
        self.on_main_screen(ScreenMessage::Field(FieldMessage::EditorSettingsAsked(
            reply,
        )))?;
        answer.recv().map_err(TestError::Unanswered)
    }

    fn texts(&self) -> Result<Vec<TextCommand>, TestError> {
        let sent = self.sent()?;
        let texts = texts_on(first_surface()?, &sent);
        assert_eq!(texts.len(), sent.len(), "{sent:?}");
        Ok(texts)
    }
}

fn texts_on(surface: SurfaceId, sent: &[Sent]) -> Vec<TextCommand> {
    (sent.iter())
        .filter_map(|sent| match sent {
            Sent::Surface(on, SurfaceEvent::Text(command)) if *on == surface => {
                Some(command.clone())
            }
            _ => None,
        })
        .collect()
}

fn editing(text: &str) -> Result<(Host, RecordedControl), TestError> {
    let mut host = shown()?;
    let control = RecordedControl::new();
    host.attach(&control)?;
    host.publish_first(session(1, 0, surrounding(text, text.len(), text.len())?))?;
    assert_eq!(control.take(), [ControlCall::Restart, ControlCall::Show]);
    Ok((host, control))
}

#[test]
fn the_host_offers_input_methods() {
    assert!(HostLink::capabilities().contains(&Capability::InputMethods));
}

#[test]
fn a_new_session_restarts_input_then_shows_the_keyboard_and_describes_the_field()
-> Result<(), TestError> {
    let (mut host, control) = editing("a🙂b")?;
    let connection = host.connection()?;
    let described = EditorSettings {
        connection,
        class: InputClass::Text {
            variation: TextVariation::Normal,
            flags: InputFlags::default(),
        },
        action: EditorAction::Unspecified,
        initial_text: Some(InitialText {
            text: "a🙂b".to_owned(),
            utf16_selection: 4..4,
        }),
    };
    assert_eq!(host.settings()?, Some(described));
    let edited = host.edited()?.ok_or(TestError::NoEditedText)?;
    assert_eq!((edited.text(), edited.selection()), ("a🙂b", 4..4));
    host.publish_first(session(2, 0, surrounding("", 0, 0)?))?;
    assert_eq!(control.take(), [ControlCall::Restart, ControlCall::Show]);
    assert_eq!(host.texts()?, []);
    Ok(())
}

#[test]
fn pressing_the_field_again_shows_the_keyboard_again() -> Result<(), TestError> {
    let (mut host, control) = editing("ab")?;
    host.publish_first(session(1, 0, surrounding("ab", 2, 2)?))?;
    assert_eq!(control.take(), []);
    host.publish_first(session(1, 1, surrounding("ab", 2, 2)?))?;
    assert_eq!(control.take(), [ControlCall::Show]);
    host.publish_first(session(1, 1, surrounding("ab", 2, 2)?))?;
    assert_eq!(control.take(), []);
    Ok(())
}

#[test]
fn edits_from_the_input_method_change_the_field_and_report_the_new_selection()
-> Result<(), TestError> {
    let (mut host, control) = editing("a")?;
    host.ime(commit("🙂"))?;
    assert_eq!(host.texts()?, committed("🙂"));
    assert_eq!(control.take(), [ControlCall::Selection(3..3, None)]);
    host.publish_first(session(1, 0, surrounding("a🙂", 5, 5)?))?;
    assert_eq!(control.take(), []);
    let edited = host.edited()?.ok_or(TestError::NoEditedText)?;
    assert_eq!((edited.text(), edited.selection()), ("a🙂", 3..3));
    Ok(())
}

#[test]
fn a_late_echo_of_an_earlier_edit_does_not_restart_input() -> Result<(), TestError> {
    let (mut host, control) = editing("")?;
    host.ime(commit("a"))?;
    host.ime(commit("b"))?;
    assert_eq!(host.texts()?.len(), 4);
    host.publish_first(session(1, 0, surrounding("a", 1, 1)?))?;
    host.publish_first(session(1, 0, surrounding("ab", 2, 2)?))?;
    let selections = [
        ControlCall::Selection(1..1, None),
        ControlCall::Selection(2..2, None),
    ];
    assert_eq!(control.take(), selections);
    Ok(())
}

#[test]
fn text_changed_by_the_app_restarts_input_from_the_text_of_the_app() -> Result<(), TestError> {
    let (mut host, control) = editing("ab")?;
    host.ime(compose("c"))?;
    assert_eq!(host.texts()?.len(), 1);
    host.publish_first(session(1, 0, surrounding("xyz", 1, 1)?))?;
    assert_eq!(host.texts()?, [TextCommand::SetPreedit(None)]);
    assert_eq!(
        control.take(),
        [
            ControlCall::Selection(3..3, Some(2..3)),
            ControlCall::Restart
        ]
    );
    let edited = host.edited()?.ok_or(TestError::NoEditedText)?;
    let rebuilt = (edited.text(), edited.selection(), edited.composing());
    assert_eq!(rebuilt, ("xyz", 1..1, None));
    Ok(())
}

fn compose(text: &str) -> ImeEdit {
    ImeEdit::SetComposingText {
        text: text.to_owned(),
        new_cursor: 1,
    }
}

#[test]
fn a_selection_moved_by_the_app_updates_the_selection_of_the_input_method() -> Result<(), TestError>
{
    let (mut host, control) = editing("a🙂b")?;
    host.publish_first(session(1, 0, surrounding("a🙂b", 1, 5)?))?;
    assert_eq!(
        control.take(),
        [ControlCall::Selection(Range { start: 3, end: 1 }, None)]
    );
    host.ime(commit("x"))?;
    assert_eq!(host.texts()?, committed("x"));
    assert_eq!(control.take(), [ControlCall::Selection(2..2, None)]);
    Ok(())
}

#[test]
fn edits_in_a_batch_change_the_field_once_the_outermost_batch_ends() -> Result<(), TestError> {
    let (mut host, control) = editing("")?;
    host.ime(ImeEdit::BeginBatchEdit)?;
    host.ime(ImeEdit::BeginBatchEdit)?;
    host.ime(commit("a"))?;
    host.ime(ImeEdit::EndBatchEdit)?;
    host.ime(commit("b"))?;
    assert_eq!(host.texts()?, []);
    assert_eq!(control.take(), []);
    let edited = host.edited()?.ok_or(TestError::NoEditedText)?;
    assert_eq!(edited.text(), "ab");
    host.ime(ImeEdit::EndBatchEdit)?;
    let both = [committed("a"), committed("b")].concat();
    assert_eq!(host.texts()?, both);
    assert_eq!(control.take(), [ControlCall::Selection(2..2, None)]);
    host.ime(ImeEdit::EndBatchEdit)?;
    assert_eq!(control.take(), []);
    Ok(())
}

#[test]
fn the_cursor_anchor_is_reported_at_once_and_while_monitored_when_it_moves() -> Result<(), TestError>
{
    let mut host = displayed(display(two_pixels_per_dp()?))?;
    host.created(window(&DisplaySurface::new(SIDE, SIDE)))?;
    host.execute(create(first_surface()?))?;
    assert!(host.sent()?.contains(&Sent::Attach(
        first_surface()?,
        SwapchainImageAccess::SampledSrgb,
    )));
    let control = RecordedControl::new();
    host.attach(&control)?;
    let at = |x, text: FieldText| TextSession {
        caret_rect: Some(caret(x)),
        ..session(1, 0, text)
    };
    host.publish_first(at(1.0, surrounding("ab", 2, 2)?))?;
    assert_eq!(control.take(), [ControlCall::Restart, ControlCall::Show]);
    host.ime(compose("c"))?;
    assert_eq!(control.take(), [ControlCall::Selection(3..3, Some(2..3))]);
    let updates = CursorUpdates {
        immediate: true,
        monitor: true,
    };
    host.ime(ImeEdit::RequestCursorUpdates(updates))?;
    let anchor = |left: f64| CursorAnchor {
        caret: WindowRect {
            left: Px::new(left),
            top: Px::new(4.0),
            right: Px::new(left + 2.0),
            bottom: Px::new(14.0),
        },
        selection: Some(AnchoredSelection {
            selection: 3..3,
            composing: Some(ComposingText {
                start: 2,
                text: "c".to_owned(),
            }),
        }),
    };
    assert_eq!(control.take(), [ControlCall::Anchor(anchor(2.0))]);
    host.publish_first(at(1.0, surrounding("ab", 2, 2)?))?;
    assert_eq!(control.take(), []);
    host.publish_first(at(3.0, surrounding("ab", 2, 2)?))?;
    assert_eq!(control.take(), [ControlCall::Anchor(anchor(6.0))]);
    host.ime(ImeEdit::RequestCursorUpdates(CursorUpdates::default()))?;
    host.publish_first(at(4.0, surrounding("ab", 2, 2)?))?;
    assert_eq!(control.take(), []);
    let preedit = Preedit::new("c".to_owned(), Some(1..1))?;
    assert_eq!(host.texts()?, [TextCommand::SetPreedit(Some(preedit))]);
    Ok(())
}

#[test]
fn a_hidden_surface_finishes_the_composition_and_closes_input_until_shown_again()
-> Result<(), TestError> {
    let (mut host, control) = editing("ab")?;
    host.ime(compose("c"))?;
    assert_eq!(host.texts()?.len(), 1);
    let waiter = host.destroyed()?;
    let hidden = [
        Sent::Surface(first_surface()?, SurfaceEvent::WindowLost),
        Sent::Surface(
            first_surface()?,
            SurfaceEvent::Text(TextCommand::Commit("c".to_owned())),
        ),
        Sent::Surface(
            first_surface()?,
            SurfaceEvent::Text(TextCommand::SetPreedit(None)),
        ),
    ];
    assert_eq!(host.sent()?, hidden);
    let closed = [
        ControlCall::Selection(3..3, Some(2..3)),
        ControlCall::Hide,
        ControlCall::Restart,
    ];
    assert_eq!(control.take(), closed);
    assert_eq!(host.settings()?, None);
    assert_eq!(host.edited()?, None);
    host.ime_through(InputConnectionId::default(), commit("x"))?;
    assert_eq!(host.sent()?, []);
    host.execute(SurfaceRequest::DetachWindow(first_surface()?))?;
    host.execute(SurfaceRequest::Release(first_surface()?))?;
    host.created(window(&DisplaySurface::new(SIDE, SIDE)))?;
    assert!(host.sent()?.contains(&Sent::Attach(
        first_surface()?,
        SwapchainImageAccess::SampledSrgb,
    )));
    assert_eq!(control.take(), [ControlCall::Restart]);
    let edited = host.edited()?.ok_or(TestError::NoEditedText)?;
    assert_eq!((edited.text(), edited.composing()), ("abc", None));
    assert!(host.destroy_returned(&waiter));
    Ok(())
}

#[test]
fn an_ended_session_hides_the_keyboard_and_describes_no_field() -> Result<(), TestError> {
    let (mut host, control) = editing("ab")?;
    host.publish(first_surface()?, None)?;
    assert_eq!(control.take(), [ControlCall::Hide, ControlCall::Restart]);
    assert_eq!(host.settings()?, None);
    host.ime_through(InputConnectionId::default(), commit("x"))?;
    assert_eq!(host.texts()?, []);
    host.publish(first_surface()?, None)?;
    assert_eq!(control.take(), []);
    Ok(())
}

#[test]
fn a_destroyed_surface_closes_input_and_its_successor_starts_a_new_session() -> Result<(), TestError>
{
    let (mut host, control) = editing("ab")?;
    host.execute(SurfaceRequest::Destroy(first_surface()?))?;
    assert_eq!(control.take(), [ControlCall::Hide, ControlCall::Restart]);
    host.execute(SurfaceRequest::Release(first_surface()?))?;
    host.execute(create(second_surface()?))?;
    assert!(host.sent()?.contains(&Sent::Attach(
        second_surface()?,
        SwapchainImageAccess::SampledSrgb,
    )));
    assert_eq!(control.take(), []);
    host.publish(
        second_surface()?,
        Some(session(1, 0, surrounding("", 0, 0)?)),
    )?;
    assert_eq!(control.take(), [ControlCall::Restart, ControlCall::Show]);
    Ok(())
}

#[test]
fn an_input_method_attached_during_a_session_restarts_input() -> Result<(), TestError> {
    let mut host = shown()?;
    host.publish_first(session(1, 0, surrounding("ab", 2, 2)?))?;
    let control = RecordedControl::new();
    host.attach(&control)?;
    assert_eq!(control.take(), [ControlCall::Restart]);
    Ok(())
}

#[test]
fn changed_hints_restart_input_with_the_new_editor_settings() -> Result<(), TestError> {
    let (mut host, control) = editing("ab")?;
    let searching = TextSession {
        hints: TextHints {
            action: Some(TextAction::Search),
            ..TextHints::default()
        },
        ..session(1, 0, surrounding("ab", 2, 2)?)
    };
    host.publish_first(searching)?;
    assert_eq!(control.take(), [ControlCall::Restart]);
    let action = host.settings()?.map(|settings| settings.action);
    assert_eq!(action, Some(EditorAction::Search));
    Ok(())
}

#[test]
fn a_protected_field_receives_edits_as_keys_and_reveals_no_text() -> Result<(), TestError> {
    let mut host = shown()?;
    let control = RecordedControl::new();
    host.attach(&control)?;
    host.publish_first(session(1, 0, FieldText::Protected))?;
    assert_eq!(control.take(), [ControlCall::Restart, ControlCall::Show]);
    let settings = host.settings()?.ok_or(TestError::NoEditedText)?;
    assert_eq!(
        (settings.class, settings.initial_text),
        (
            InputClass::Text {
                variation: TextVariation::Password,
                flags: InputFlags::new([InputFlag::NoSuggestions]),
            },
            None
        )
    );
    assert_eq!(host.edited()?, None);
    host.ime(commit("p"))?;
    assert_eq!(host.texts()?, committed("p"));
    host.ime(ImeEdit::DeleteSurrounding {
        before: 1,
        after: 0,
    })?;
    assert_eq!(host.texts()?, [TextCommand::DeleteBackward]);
    assert_eq!(control.take(), []);
    Ok(())
}

#[test]
fn a_served_host_screen_applies_edits_and_answers_questions_about_the_edited_field()
-> Result<(), TestError> {
    let (host, screen) = host_with(configuration(ColorScheme::Light))?;
    screen.surface_created(window(&DisplaySurface::new(SIDE, SIDE)));
    let (requests, received) = mailbox();
    requests.deliver(PlatformRequest::Surface(create(first_surface()?)))?;
    let (sender, sent) = mailbox();
    let reports = reports_sent_to(&sender, &KeptReports::default());
    drop(sender);
    let (control, calls) = mpsc::channel();
    let answers = thread::scope(|scope| {
        let serving = scope.spawn(move || {
            let links = PlatformLinks {
                reports,
                requests: received,
            };
            host.serve(|link| link.serve(links, None))
        });
        let mut taken = take_until(
            &sent,
            &Sent::Attach(first_surface()?, SwapchainImageAccess::SampledSrgb),
        )?;
        screen.attach_input_method(SentControl(control));
        let before = screen.edited_text();
        let request = TextInputRequest {
            surface: first_surface()?,
            session: Some(session(1, 0, surrounding("a", 1, 1)?)),
        };
        requests.deliver(PlatformRequest::TextInput(request))?;
        let started = take_calls_until(&calls, &ControlCall::Show)?;
        let connection = screen
            .editor_settings()?
            .ok_or(TestError::NoEditorSettings)?;
        screen.edit_text(connection.connection, commit("b"));
        let edited = screen.edited_text();
        let settings = screen.editor_settings();
        drop(screen);
        drop(requests);
        let served = (serving.join()).unwrap_or_else(|panicked| panic::resume_unwind(panicked));
        served??;
        taken.extend(sent.take_arrived()?);
        Ok::<_, TestError>((taken, before, started, edited, settings))
    })?;
    let (reported, before, started, edited, settings) = answers;
    assert_eq!(before?, None);
    assert_eq!(started, [ControlCall::Restart, ControlCall::Show]);
    let edited = edited?.ok_or(TestError::NoEditedText)?;
    assert_eq!(edited.text(), "ab");
    let described = settings?.and_then(|settings| settings.initial_text);
    assert_eq!(described.map(|initial| initial.text).as_deref(), Some("ab"));
    assert_eq!(texts_on(first_surface()?, &reported), committed("b"));
    assert_eq!(
        calls.iter().collect::<Vec<_>>(),
        [
            ControlCall::Selection(2..2, None),
            ControlCall::Hide,
            ControlCall::Restart
        ]
    );
    Ok(())
}

#[test]
fn an_echo_reported_again_while_a_batch_is_held_restarts_nothing() -> Result<(), TestError> {
    let (mut host, control) = editing("a")?;
    host.ime(commit("b"))?;
    assert_eq!(host.texts()?, committed("b"));
    assert_eq!(control.take(), [ControlCall::Selection(2..2, None)]);
    host.publish_first(session(1, 0, surrounding("ab", 2, 2)?))?;
    host.ime(ImeEdit::BeginBatchEdit)?;
    host.ime(commit("c"))?;
    host.publish_first(session(1, 0, surrounding("ab", 2, 2)?))?;
    assert_eq!(control.take(), []);
    host.ime(ImeEdit::EndBatchEdit)?;
    assert_eq!(host.texts()?, committed("c"));
    assert_eq!(control.take(), [ControlCall::Selection(3..3, None)]);
    Ok(())
}

#[test]
fn the_text_before_an_edit_reported_again_restarts_nothing() -> Result<(), TestError> {
    let (mut host, control) = editing("a")?;
    host.ime(commit("b"))?;
    assert_eq!(host.texts()?, committed("b"));
    host.publish_first(session(1, 0, surrounding("a", 1, 1)?))?;
    host.publish_first(session(1, 0, surrounding("ab", 2, 2)?))?;
    assert_eq!(control.take(), [ControlCall::Selection(2..2, None)]);
    Ok(())
}

#[test]
fn edits_through_a_connection_that_a_restart_replaced_are_dropped() -> Result<(), TestError> {
    let (mut host, control) = editing("ab")?;
    let replaced = host.connection()?;
    host.publish_first(session(1, 0, surrounding("xyz", 3, 3)?))?;
    assert_eq!(control.take(), [ControlCall::Restart]);
    assert_ne!(host.connection()?, replaced);
    host.ime_through(replaced, commit("c"))?;
    assert_eq!(host.texts()?, []);
    host.ime(commit("c"))?;
    assert_eq!(host.texts()?, committed("c"));
    Ok(())
}

#[test]
fn a_surface_hidden_during_a_batch_releases_the_held_edits_first() -> Result<(), TestError> {
    let (mut host, control) = editing("ab")?;
    host.ime(ImeEdit::BeginBatchEdit)?;
    host.ime(ImeEdit::DeleteSurrounding {
        before: 1,
        after: 0,
    })?;
    host.ime(compose("x"))?;
    assert_eq!(host.texts()?, []);
    let waiter = host.destroyed()?;
    let sent = host.sent()?;
    let preedit = Preedit::new("x".to_owned(), Some(1..1))?;
    let released = [
        TextCommand::DeleteSurrounding {
            before: 1,
            after: 0,
        },
        TextCommand::SetPreedit(Some(preedit)),
        TextCommand::Commit("x".to_owned()),
        TextCommand::SetPreedit(None),
    ];
    assert_eq!(texts_on(first_surface()?, &sent), released);
    assert_eq!(control.take(), [ControlCall::Hide, ControlCall::Restart]);
    host.execute(SurfaceRequest::DetachWindow(first_surface()?))?;
    host.execute(SurfaceRequest::Release(first_surface()?))?;
    assert!(host.destroy_returned(&waiter));
    Ok(())
}

#[test]
fn a_monitored_cursor_anchor_follows_composing_text_that_leaves_the_caret_in_place()
-> Result<(), TestError> {
    let mut host = displayed(display(two_pixels_per_dp()?))?;
    host.created(window(&DisplaySurface::new(SIDE, SIDE)))?;
    host.execute(create(first_surface()?))?;
    assert!(host.sent()?.contains(&Sent::Attach(
        first_surface()?,
        SwapchainImageAccess::SampledSrgb,
    )));
    let control = RecordedControl::new();
    host.attach(&control)?;
    let shown = TextSession {
        caret_rect: Some(caret(1.0)),
        ..session(1, 0, surrounding("", 0, 0)?)
    };
    host.publish_first(shown)?;
    assert_eq!(control.take(), [ControlCall::Restart, ControlCall::Show]);
    let updates = CursorUpdates {
        immediate: false,
        monitor: true,
    };
    host.ime(ImeEdit::RequestCursorUpdates(updates))?;
    host.ime(compose("x"))?;
    host.ime(compose("y"))?;
    let composing = |text: &str| ComposingText {
        start: 0,
        text: text.to_owned(),
    };
    let anchors: Vec<_> = (control.take().into_iter())
        .filter_map(|call| match call {
            ControlCall::Anchor(anchor) => anchor.selection.and_then(|anchored| anchored.composing),
            _ => None,
        })
        .collect();
    assert_eq!(anchors, [composing("x"), composing("y")]);
    Ok(())
}
