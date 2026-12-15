// SPDX-License-Identifier: GPL-3.0-only
use super::*;
use lavashell_core::gradient::{Gradient, GradientKind};
use lavashell_core::prelude::{
    Brush, Color, Density, Dp, DrawCommand, FrameTime, OutputRequest, PixelScale, Point, Rect,
    Size, Viewport,
};
use lavashell_core::scene::tree::ApplyError;
use lavashell_draw_fonts::SystemFonts;
use lavashell_ids::IdsExhausted;
use lavashell_platform::SurfaceAlpha;
use lavashell_renderer::text::TextConfiguration;
use lavashell_renderer::{FrameTiming, PacketCaching, create_unregistered_fonts};
use lavashell_test_fixtures::{issued_surface_id, tree_with_leaf};

#[derive(Debug, thiserror::Error)]
#[error("the test control refuses the pixels of its first frame")]
struct PixelsRefused;

impl NamesNextStep for PixelsRefused {
    fn next_step(&self) -> NextStep {
        NextStep::ReportTheFailure
    }
}

#[derive(Default)]
struct RefusingFirstPixels {
    refused: bool,
}

impl SurfaceControl for RefusingFirstPixels {
    type Error = PixelsRefused;
    type Message = Infallible;

    fn receive(&mut self, message: Infallible) {
        match message {}
    }
}

impl HostFrameControl for RefusingFirstPixels {
    fn painted(&mut self, _: &PresentFrame, _: &HostTarget) -> Result<(), PixelsRefused> {
        if self.refused {
            return Ok(());
        }
        self.refused = true;
        Err(PixelsRefused)
    }
}

#[derive(Debug, thiserror::Error)]
enum TestError {
    #[error("the host backend did not start")]
    NoBackend,
    #[error(transparent)]
    Start(#[from] HostStartError),
    #[error(transparent)]
    Renderer(#[from] HostRendererError<PixelsRefused>),
    #[error(transparent)]
    Scene(#[from] ApplyError),
    #[error("no more surface ids could be issued")]
    SurfaceIds(#[from] IdsExhausted),
}

impl<C, S> From<Box<AttachError<HostRendererError<PixelsRefused>, C, S>>> for TestError {
    fn from(failed: Box<AttachError<HostRendererError<PixelsRefused>, C, S>>) -> Self {
        Self::Renderer(failed.error)
    }
}

fn viewport() -> Viewport {
    Viewport::new(Size::new(Dp::new(40.0), Dp::new(30.0)), Density::ONE)
}

fn frame(sequence: u64, state: &SurfaceState) -> PresentFrame<'_> {
    PresentFrame {
        time: FrameTime {
            sequence,
            ..FrameTime::default()
        },
        scaled_viewport: ScaledViewport {
            viewport: viewport(),
            scale: PixelScale::SQUARE,
        },
        present_at: None,
        state,
    }
}

fn filled(brush: Brush) -> Result<SceneSnapshot, ApplyError> {
    let fill = DrawCommand::Fill {
        shape: Rect::from_size(viewport().size).into(),
        brush,
    };
    Ok(tree_with_leaf([fill])?.snapshot())
}

#[test]
fn a_failed_frame_leaves_the_draws_left_out_of_it_to_no_later_frame() -> Result<(), TestError> {
    let registered = crate::registered_store();
    let fonts = create_unregistered_fonts(SystemFonts::registered_in(&registered));
    let backend = HostBackend::create(registered).ok_or(TestError::NoBackend)?;
    let surface = issued_surface_id(0)?;
    let setup = RendererSetup {
        fonts,
        text: TextConfiguration::QUARTER_PIXEL,
        frame_timing: FrameTiming::Off,
        damage: DamageMode::Tracked,
        packet_caching: PacketCaching::Enabled,
        cache_store: None,
        cache_writers: lavashell_platform::CacheOutlets::default(),
        exported_surfaces: None,
        gpu_progress: None,
    };
    let mut renderer: HostRenderer<RefusingFirstPixels> =
        backend.start(&setup, RendererStart::Initial)?;
    renderer.attach(Attach {
        surface,
        window: (),
        alpha: SurfaceAlpha::Opaque,
        output: OutputRequest::default(),
        hdr_metadata: None,
        control: RefusingFirstPixels::default(),
    })?;
    let stopless = Gradient::new(
        GradientKind::Linear {
            from: Point::new(Dp::ZERO, Dp::ZERO),
            to: Point::new(Dp::new(8.0), Dp::ZERO),
        },
        Vec::new(),
    );
    let state = SurfaceState::default();

    let failed = renderer.draw(surface, frame(1, &state), &filled(stopless.into())?);
    let drawn = renderer.draw(surface, frame(2, &state), &filled(Color::WHITE.into())?);

    assert!(
        matches!(failed, Err(HostRendererError::TakePixels(PixelsRefused))),
        "{failed:?}"
    );
    let reported = (drawn.as_ref()).map(|drawn| (drawn.outcome, drawn.draw_failures.total()));
    assert!(
        matches!(reported, Ok((FrameOutcome::Shown, 0))),
        "{reported:?}"
    );
    Ok(())
}
