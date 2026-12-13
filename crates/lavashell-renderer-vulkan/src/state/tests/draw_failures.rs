// SPDX-License-Identifier: GPL-3.0-only
use super::*;
use crate::test_foreign::IMPORTED_COLOR;
use lavashell_core::gradient::{Gradient, GradientKind};
use lavashell_core::prelude::Point;
use lavashell_core::prelude::{ImageFit, PixelSize, StreamId, StreamImage};
use lavashell_core::scene::tree::{Content, Packet, StreamLeaf};
use lavashell_draw::PixelExtent;
use lavashell_renderer::DrawFailure;
use lavashell_test_fixtures::tree_of_leaves;

struct UnimportedStream {
    frames: StreamFrames,
}

impl StreamBackend for UnimportedStream {
    type Gpu = VulkanRenderer;
    type Import = ForeignImport;
    type Error = Error;

    fn draw<T>(
        &mut self,
        gpu: &mut Self::Gpu,
        painter: &mut Painter,
        _: Presented<'_>,
        draw: impl FnOnce(FrameDevice<'_, Self::Gpu, Self::Import>) -> T,
    ) -> (T, Result<(), Error>) {
        let device = FrameDevice {
            gpu,
            painter,
            streams: &self.frames,
            imports: Vec::new(),
        };
        (draw(device), Ok(()))
    }
}

impl RendererStreams for UnimportedStream {
    type Carried = ();

    fn take_streams(&mut self) {}

    fn adopt_streams(&mut self, (): ()) {}
}

const UNIMPORTED_FRAME: PixelSize = PixelSize {
    width: 4,
    height: 4,
};

fn unimported_stream_image() -> Result<(StreamFrames, Content), TestError> {
    let image = StreamImage {
        stream: StreamId::default(),
        generation: 1,
        size: UNIMPORTED_FRAME,
    };
    let crop = PixelExtent::new(UNIMPORTED_FRAME.width, UNIMPORTED_FRAME.height)?.pixel_range();
    let mut frames = StreamFrames::default();
    let _bound_without_an_import = frames.bind(&image, crop, IMPORTED_COLOR);
    let area = Rect::new(Dp::new(2.0), Dp::new(2.0), Dp::new(4.0), Dp::new(4.0));
    let drawn = StreamLeaf::fitted(image, area, ImageFit::Stretch, area.size());
    Ok((frames, Content::Stream(drawn)))
}

fn stopless_fill(viewport: Viewport) -> DrawCommand {
    let stopless = Gradient::new(
        GradientKind::Linear {
            from: Point::new(Dp::ZERO, Dp::ZERO),
            to: Point::new(Dp::new(8.0), Dp::ZERO),
        },
        Vec::new(),
    );
    DrawCommand::Fill {
        shape: Rect::from_size(viewport.size).into(),
        brush: stopless.into(),
    }
}

#[test]
fn a_drawn_frame_counts_each_kind_of_draw_the_renderer_left_out_of_it() -> Result<(), TestError> {
    let mut state: RendererState<NoControl> = RendererState::new(
        &HeadlessPresentation::with_surfaces(),
        &registered(),
        &setup(),
    )?;
    state.attach(Attach {
        surface: surface()?,
        window: Arc::new(HeadlessWindow),
        alpha: SurfaceAlpha::Opaque,
        output: OutputRequest::default(),
        hdr_metadata: None,
        control: NoControl,
    })?;
    let surface_state = SurfaceState::default();
    let first = frame(1, &surface_state);
    let snapshot = tree_with_leaf([stopless_fill(viewport())])?.snapshot();

    let drawn = state.draw(surface()?, first, &snapshot)?;

    assert_eq!(drawn.outcome, FrameOutcome::Shown);
    assert_eq!(
        drawn.draw_failures.count(DrawFailure::GradientWithoutStops),
        1
    );
    assert_eq!(drawn.draw_failures.total(), 1);
    Ok(())
}

#[test]
fn a_failed_frame_leaves_the_draws_left_out_of_it_to_no_later_frame() -> Result<(), TestError> {
    let (frames, unimported) = unimported_stream_image()?;
    let presentation = HeadlessPresentation::with_surfaces();
    let mut state: RendererState<NoControl, UnimportedStream> = RendererState::with_streams(
        &presentation,
        &registered(),
        &setup(),
        RendererStart::Initial,
        None,
        |_| Ok(UnimportedStream { frames }),
    )?;
    state.attach(Attach {
        surface: surface()?,
        window: Arc::new(HeadlessWindow),
        alpha: SurfaceAlpha::Opaque,
        output: OutputRequest::default(),
        hdr_metadata: None,
        control: NoControl,
    })?;
    let surface_state = SurfaceState::default();
    let stopless = Content::Packet(Packet::new(Arc::from([stopless_fill(viewport())]))?);
    let failing = tree_of_leaves([stopless, unimported])?.snapshot();
    let white = Brush::Solid(Color::WHITE);
    let drawable = DrawCommand::Fill {
        shape: Rect::from_size(viewport().size).into(),
        brush: white,
    };
    let drawable = tree_with_leaf([drawable])?.snapshot();

    let failed = state.draw(surface()?, frame(1, &surface_state), &failing);
    let drawn = state.draw(surface()?, frame(2, &surface_state), &drawable);

    assert!(
        matches!(
            failed,
            Err(DrawError::Frame(FrameError::Draw(Error::DrawFrame(
                lavashell_draw::DrawError::UnboundExternalImage(_)
            ))))
        ),
        "{failed:?}"
    );
    let reported = (drawn.as_ref()).map(|drawn| (drawn.outcome, drawn.draw_failures.total()));
    assert!(
        matches!(reported, Ok((FrameOutcome::Shown, 0))),
        "{reported:?}"
    );
    Ok(())
}

#[test]
fn a_draw_failure_does_not_queue_before_present_surface_state() -> Result<(), TestError> {
    let (frames, unimported) = unimported_stream_image()?;
    let events = RecordedEvents::default();
    let presentation = HeadlessPresentation::with_surfaces();
    let mut state: RendererState<RecordingControl, UnimportedStream> = RendererState::with_streams(
        &presentation,
        &registered(),
        &setup(),
        RendererStart::Initial,
        None,
        |_| Ok(UnimportedStream { frames }),
    )?;
    attach_recording(&mut state, &events)?;
    let surface_state = SurfaceState::default();
    let failing = tree_of_leaves([unimported])?.snapshot();
    let failed = state.draw(surface()?, frame(1, &surface_state), &failing);
    assert!(
        matches!(
            failed,
            Err(DrawError::Frame(FrameError::Draw(Error::DrawFrame(
                lavashell_draw::DrawError::UnboundExternalImage(_)
            ))))
        ),
        "{failed:?}"
    );
    assert_eq!(events.take(), [Event::Prepare(viewport())]);
    Ok(())
}
