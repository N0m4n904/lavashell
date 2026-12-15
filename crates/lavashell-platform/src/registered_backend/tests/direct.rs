// SPDX-License-Identifier: GPL-3.0-only
use super::*;

#[derive(Clone, Debug, PartialEq, Eq)]
struct CanvasSurface(u32);

#[derive(Debug, PartialEq, Eq)]
struct BackendSurface(u32);

#[derive(Default)]
struct DirectControl;

impl SurfaceControl for DirectControl {
    type Error = BufferLost;
    type Message = ();

    fn receive(&mut self, (): ()) {}
}

struct DirectRenderer {
    attached: BTreeMap<SurfaceId, Attach<DirectControl, BackendSurface>>,
}

impl SurfaceRenderer<DirectControl, BackendSurface, ()> for DirectRenderer {
    type Error = BufferLost;
    type DrawError = BufferLost;
    type CommitError = BufferLost;
    type CarriedStreams = ();

    fn attach(
        &mut self,
        attach: Attach<DirectControl, BackendSurface>,
    ) -> Result<(), Box<AttachError<BufferLost, DirectControl, BackendSurface>>> {
        assert!(self.attached.insert(attach.surface, attach).is_none());
        Ok(())
    }

    fn into_reattachments(self) -> Vec<Reattach<DirectControl, BackendSurface>> {
        (self.attached.into_values())
            .map(|attach| Reattach {
                attach,
                outline: None,
            })
            .collect()
    }

    fn take_streams(&mut self) {}

    fn adopt_streams(&mut self, (): ()) {}

    fn retire(&mut self, surface: SurfaceId) -> Option<DirectControl> {
        (self.attached.remove(&surface)).map(|attach| attach.control)
    }

    fn control_mut(&mut self, surface: SurfaceId) -> Option<&mut DirectControl> {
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
        _: SurfaceId,
        _: &SurfaceState,
    ) -> Result<CommitOutcome, BufferLost> {
        Ok(CommitOutcome::Committed)
    }

    fn device_lost(&self) -> bool {
        false
    }

    fn has_finished_a_frame(&self) -> bool {
        false
    }
}

struct DirectBackend;

impl Backend for DirectBackend {
    type Surface = BackendSurface;
    type Streams = ();

    fn shows_scene(&self) -> bool {
        true
    }
}

impl RendererBackend<DirectControl> for DirectBackend {
    type Renderer = DirectRenderer;
    type StartError = BufferLost;

    fn start(&self, _: &RendererSetup, _: RendererStart) -> Result<DirectRenderer, BufferLost> {
        Ok(DirectRenderer {
            attached: BTreeMap::new(),
        })
    }

    fn start_error_is_device_lost(&self, BufferLost: &BufferLost) -> bool {
        false
    }
}

#[test]
fn a_registered_surface_backend_preserves_custom_surfaces_across_reattachment()
-> Result<(), TestError> {
    let surface = issued_surface_id(2)?;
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
    let backend = RegisteredSurfaceBackend::<DirectControl, CanvasSurface>::new(
        DirectBackend,
        |canvas: CanvasSurface| BackendSurface(canvas.0 + 100),
    );
    assert!(backend.shows_scene());
    let mut renderer = backend.start(&setup, RendererStart::Initial)?;
    renderer.attach(Attach {
        surface,
        window: CanvasSurface(7),
        alpha: SurfaceAlpha::Transparent,
        output: OutputRequest::default(),
        hdr_metadata: None,
        control: DirectControl,
    })?;
    let reattached = renderer.into_reattachments();
    assert_eq!(reattached.len(), 1);
    assert_eq!(reattached[0].attach.surface, surface);
    assert_eq!(reattached[0].attach.window, CanvasSurface(7));
    Ok(())
}
