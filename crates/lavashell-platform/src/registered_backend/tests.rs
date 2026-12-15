// SPDX-License-Identifier: GPL-3.0-only
use super::*;
use crate::test_links::links_forwarding_attachments;
use crate::{SurfaceAlpha, SurfaceAttachment};
use lavashell_core::output::OutputRequest;
use lavashell_core::prelude::{FrameTime, PixelScale, Viewport};
use lavashell_enum_values::enum_with_values;
use lavashell_error_chain::next_step::{NamesNextStep, NextStep};
use lavashell_ids::IdsExhausted;
use lavashell_renderer::text::TextConfiguration;
use lavashell_renderer::{DamageMode, FrameTiming, PacketCaching, create_unregistered_fonts};
use lavashell_test_fixtures::issued_surface_id;
use raw_window_handle::{
    DisplayHandle, HandleError, HasDisplayHandle, HasWindowHandle, WindowHandle,
};
use std::collections::BTreeMap;
use std::convert::Infallible;

#[derive(Debug, thiserror::Error)]
enum TestError {
    #[error("the renderer failed")]
    Renderer(#[from] RendererFailure),
    #[error("the registered backend failed to start")]
    Start(#[from] RegisteredStartError),
    #[error("no more surface ids could be issued")]
    SurfaceIds(#[from] IdsExhausted),
}

impl<C, S> From<Box<AttachError<RendererFailure, C, S>>> for TestError {
    fn from(failed: Box<AttachError<RendererFailure, C, S>>) -> Self {
        Self::Renderer(failed.error)
    }
}

struct UnreachableWindow;

impl HasDisplayHandle for UnreachableWindow {
    fn display_handle(&self) -> Result<DisplayHandle<'_>, HandleError> {
        Err(HandleError::NotSupported)
    }
}

impl HasWindowHandle for UnreachableWindow {
    fn window_handle(&self) -> Result<WindowHandle<'_>, HandleError> {
        Err(HandleError::NotSupported)
    }
}

// SAFETY: The renderer under test takes only an `Arc<dyn NativeWindow>`, and the trait is unsafe. This window hands out
// no handle at all, so no surface or display has to stay valid.
unsafe impl NativeWindow for UnreachableWindow {}

#[derive(Debug, thiserror::Error)]
#[error("the test buffer is lost")]
struct BufferLost;

impl NamesNextStep for BufferLost {
    fn next_step(&self) -> NextStep {
        NextStep::FreeGpuMemory
    }
}

struct ForwardingControl {
    received: mpsc::Sender<u32>,
}

impl SurfaceControl for ForwardingControl {
    type Error = BufferLost;
    type Message = u32;

    fn receive(&mut self, message: u32) {
        let _a_finished_test_reads_nothing = self.received.send(message);
    }

    fn commit_state(&mut self, _: &SurfaceState) -> Result<CommitOutcome, BufferLost> {
        Err(BufferLost)
    }
}

enum_with_values! {
    #[derive(Debug, PartialEq)]
    enum Hook {
        Prepare,
        BeforePresent,
        AfterPresent,
        CommitState,
    }

    const ALL;
}

struct RecordingControl {
    reached: mpsc::Sender<Hook>,
    presented_at: Duration,
}

impl RecordingControl {
    fn reach(&self, hook: Hook) {
        let _a_finished_test_reads_nothing = self.reached.send(hook);
    }
}

impl SurfaceControl for RecordingControl {
    type Error = BufferLost;
    type Message = Infallible;

    fn receive(&mut self, message: Infallible) {
        match message {}
    }

    fn presentation_time(&self, _: &FrameTime) -> Option<Duration> {
        Some(self.presented_at)
    }

    fn prepare(&mut self, _: &PresentFrame) -> Result<(), BufferLost> {
        self.reach(Hook::Prepare);
        Ok(())
    }

    fn before_present(&mut self, _: &PresentFrame) {
        self.reach(Hook::BeforePresent);
    }

    fn after_present(&mut self, _: FrameOutcome) {
        self.reach(Hook::AfterPresent);
    }

    fn commit_state(&mut self, _: &SurfaceState) -> Result<CommitOutcome, BufferLost> {
        self.reach(Hook::CommitState);
        Ok(CommitOutcome::AwaitsFrame)
    }
}

struct ControlsOnlyRenderer<C> {
    attached: BTreeMap<SurfaceId, Attach<C, Arc<dyn NativeWindow>>>,
}

impl<C: SurfaceControl> SurfaceRenderer<C, Arc<dyn NativeWindow>, ()> for ControlsOnlyRenderer<C> {
    type Error = BufferLost;
    type DrawError = BufferLost;
    type CommitError = C::Error;
    type CarriedStreams = ();

    fn attach(
        &mut self,
        attach: Attach<C, Arc<dyn NativeWindow>>,
    ) -> Result<(), Box<AttachError<BufferLost, C, Arc<dyn NativeWindow>>>> {
        drop(self.attached.insert(attach.surface, attach));
        Ok(())
    }

    fn into_reattachments(self) -> Vec<Reattach<C, Arc<dyn NativeWindow>>> {
        (self.attached.into_values())
            .map(|attach| Reattach {
                attach,
                outline: None,
            })
            .collect()
    }

    fn take_streams(&mut self) {}

    fn adopt_streams(&mut self, (): ()) {}

    fn retire(&mut self, surface: SurfaceId) -> Option<C> {
        (self.attached.remove(&surface)).map(|attach| attach.control)
    }

    fn control_mut(&mut self, surface: SurfaceId) -> Option<&mut C> {
        (self.attached.get_mut(&surface)).map(|attach| &mut attach.control)
    }

    fn set_outline(&mut self, _: SurfaceId, _: Option<PathData>) -> Result<(), BufferLost> {
        Ok(())
    }

    fn run_on_streams(&mut self, _: StreamTask<()>) {}

    fn scene_deadline(&self) -> Option<Duration> {
        None
    }

    fn advance_scene(&mut self, _: ScaledViewport, _: Duration) -> Result<(), BufferLost> {
        Ok(())
    }

    fn draw(
        &mut self,
        _: SurfaceId,
        _: PresentFrame<'_>,
        _: &SceneSnapshot,
    ) -> Result<Drawn, BufferLost> {
        Ok(Drawn::unmeasured(FrameOutcome::Shown))
    }

    fn contents(&self, _: SurfaceId, _: ScaledViewport) -> Result<SurfaceContents, BufferLost> {
        Ok(SurfaceContents::Current)
    }

    fn commit_state(
        &mut self,
        surface: SurfaceId,
        state: &SurfaceState,
    ) -> Result<CommitOutcome, C::Error> {
        (self.attached.get_mut(&surface)).map_or(Ok(CommitOutcome::Committed), |attach| {
            attach.control.commit_state(state)
        })
    }

    fn device_lost(&self) -> bool {
        false
    }

    fn has_finished_a_frame(&self) -> bool {
        false
    }
}

struct ControlsOnlyBackend;

impl Backend for ControlsOnlyBackend {
    type Surface = Arc<dyn NativeWindow>;
    type Streams = ();

    fn shows_scene(&self) -> bool {
        false
    }
}

impl<C: SurfaceControl> RendererBackend<C> for ControlsOnlyBackend {
    type Renderer = ControlsOnlyRenderer<C>;
    type StartError = BufferLost;

    fn start(
        &self,
        _: &RendererSetup,
        _: RendererStart,
    ) -> Result<ControlsOnlyRenderer<C>, BufferLost> {
        Ok(ControlsOnlyRenderer {
            attached: BTreeMap::new(),
        })
    }

    fn start_error_is_device_lost(&self, BufferLost: &BufferLost) -> bool {
        false
    }
}

fn started() -> Result<RegisteredRenderer, RegisteredStartError> {
    let setup = RendererSetup {
        fonts: create_unregistered_fonts(lavashell_renderer::SystemFonts::default()),
        text: TextConfiguration::QUARTER_PIXEL,
        frame_timing: FrameTiming::Off,
        damage: DamageMode::Tracked,
        packet_caching: PacketCaching::Enabled,
        cache_store: None,
        cache_writers: crate::CacheOutlets::default(),
        exported_surfaces: None,
        gpu_progress: None,
    };
    RegisteredBackend::new(ControlsOnlyBackend, |window| window)
        .start(&setup, RendererStart::Initial)
}

fn attach(
    surface: SurfaceId,
    received: mpsc::Sender<u32>,
) -> Attach<ForwardingControl, Arc<dyn NativeWindow>> {
    Attach {
        surface,
        window: Arc::new(UnreachableWindow),
        alpha: SurfaceAlpha::Opaque,
        output: OutputRequest::default(),
        hdr_metadata: None,
        control: ForwardingControl { received },
    }
}

fn attach_erased(
    surface: SurfaceId,
    received: mpsc::Sender<u32>,
    message: u32,
) -> Attach<AnyControl, Arc<dyn NativeWindow>> {
    attach(surface, received).map_control(|control| {
        let (control, messages) = AnyControl::with_messages(control);
        let _the_control_holds_the_receiver = messages.send(message);
        control
    })
}

#[test]
fn a_lost_renderer_hands_back_each_surface_with_its_control() -> Result<(), TestError> {
    let surface = issued_surface_id(1)?;
    let (received, delivered) = mpsc::channel();
    let mut renderer = started()?;
    renderer.attach(attach_erased(surface, received, 3))?;

    let reattached: Vec<_> = (renderer.into_reattachments().into_iter())
        .map(|Reattach { mut attach, .. }| {
            attach.control.receive(QueuedMessage);
            attach.surface
        })
        .collect();

    assert_eq!(reattached, [surface]);
    assert_eq!(delivered.try_iter().collect::<Vec<_>>(), [3]);
    Ok(())
}

#[test]
fn a_failed_control_returns_its_next_step_through_the_renderer() -> Result<(), TestError> {
    let surface = issued_surface_id(1)?;
    let (received, _delivered) = mpsc::channel();
    let mut renderer = started()?;
    renderer.attach(attach_erased(surface, received, 3))?;

    let failure = renderer
        .commit_state(surface, &SurfaceState::default())
        .err();

    assert_eq!(
        failure.as_ref().map(NamesNextStep::next_step),
        Some(NextStep::FreeGpuMemory)
    );
    assert_eq!(
        failure.map(|failure| failure.to_string()).as_deref(),
        Some("the test buffer is lost")
    );
    Ok(())
}

#[test]
fn the_registered_renderer_delivers_a_message_of_a_display_to_its_control() -> Result<(), TestError>
{
    let surface = issued_surface_id(1)?;
    let (received, delivered) = mpsc::channel();
    let (links, attachments) = links_forwarding_attachments();
    let reports = erase_controls_in::<ForwardingControl>(links.reports);
    let mut renderer = started()?;

    reports.attach(SurfaceAttachment::Attach(Box::new(attach(
        surface, received,
    ))));
    reports.attach(SurfaceAttachment::Control {
        surface,
        message: 3,
    });
    reports.attach(SurfaceAttachment::Detach(surface));
    drop(reports);
    let mut retired = None;
    for attachment in attachments {
        match attachment {
            SurfaceAttachment::Attach(attach) => renderer.attach(*attach)?,
            SurfaceAttachment::Control { surface, message } => {
                if let Some(control) = renderer.control_mut(surface) {
                    control.receive(message);
                }
            }
            SurfaceAttachment::Detach(surface) => retired = renderer.retire(surface),
        }
    }

    assert!(retired.is_some());
    assert_eq!(delivered.try_iter().collect::<Vec<_>>(), [3]);
    Ok(())
}

#[test]
fn a_message_of_a_display_for_a_surface_without_a_control_reaches_the_renderer()
-> Result<(), TestError> {
    let surface = issued_surface_id(1)?;
    let (links, attachments) = links_forwarding_attachments();
    let reports = erase_controls_in::<ForwardingControl>(links.reports);

    reports.attach(SurfaceAttachment::Control {
        surface,
        message: 3,
    });
    drop(reports);

    assert!(matches!(
        attachments.iter().collect::<Vec<_>>().as_slice(),
        [SurfaceAttachment::Control { surface: reached, .. }] if *reached == surface
    ));
    Ok(())
}

#[test]
fn every_hook_of_an_erased_control_reaches_the_control() {
    let state = SurfaceState::default();
    let frame = PresentFrame {
        time: FrameTime::default(),
        scaled_viewport: ScaledViewport {
            viewport: Viewport::default(),
            scale: PixelScale::SQUARE,
        },
        present_at: None,
        state: &state,
    };
    let presented_at = Duration::from_millis(16);
    let (reached, hooks) = mpsc::channel();
    let (mut control, _no_messages) = AnyControl::with_messages(RecordingControl {
        reached,
        presented_at,
    });

    let presentation_time = control.presentation_time(&FrameTime::default());
    let called = Hook::ALL.map(|hook| match hook {
        Hook::Prepare => control.prepare(&frame),
        Hook::BeforePresent => {
            control.before_present(&frame);
            Ok(())
        }
        Hook::AfterPresent => {
            control.after_present(FrameOutcome::Shown);
            Ok(())
        }
        Hook::CommitState => (control.commit_state(&state)).map(|outcome| {
            assert_eq!(outcome, CommitOutcome::AwaitsFrame);
        }),
    });

    assert_eq!(presentation_time, Some(presented_at));
    assert!(called.iter().all(Result::is_ok));
    assert_eq!(hooks.try_iter().collect::<Vec<_>>(), Hook::ALL);
}

mod direct;
