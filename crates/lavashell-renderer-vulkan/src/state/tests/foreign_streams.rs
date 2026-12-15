// SPDX-License-Identifier: GPL-3.0-only
use super::captured_frames::{CapturedFrames, capturing};
use super::*;
use crate::test_foreign::{ForeignPresentation, IMPORTED_COLOR};
use crate::vulkan::ForeignImporter;
use ash::vk;
use lavashell_core::prelude::{ImageFit, PixelSize, Point, StreamId, StreamImage};
use lavashell_core::scene::tree::{Change, Content, Node, Packet, SceneNodeId, StreamLeaf};
use lavashell_draw::{PixelExtent, PixelRange};
use lavashell_enum_values::enum_with_values;
use lavashell_renderer::BoundImport;
use lavashell_test_draw_reference::SampledImage;
use lavashell_test_fixtures::insert;
use lavashell_test_vulkan::{ExternalEncoding, ForeignProducer, ProducedForeignMemory};
use lavashell_vulkan::{ExternalSampling, ForeignMemory, ForeignSampling, Image, ResidentImage};
use std::rc::Rc;
use std::sync::Weak;

const STREAM_FRAME: PixelSize = PixelSize {
    width: 16,
    height: 12,
};

const STREAM_AREA: Rect = Rect::new(Dp::new(8.0), Dp::new(6.0), Dp::new(16.0), Dp::new(12.0));

const MARKED_CORNER: Rect = Rect::new(Dp::new(32.0), Dp::new(22.0), Dp::new(8.0), Dp::new(8.0));

const STREAM_LEAF: u64 = 2;

const MARKER_LEAF: u64 = 3;

const RED: [u8; 4] = [255, 0, 0, 255];

const BLUE: [u8; 4] = [0, 0, 255, 255];

struct BoundStreams {
    importer: ForeignImporter,
    frames: StreamFrames,
    imports: Vec<BoundImport<ForeignImport>>,
}

impl StreamBackend for BoundStreams {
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
        let imports = (self.imports.iter())
            .map(|bound| BoundImport {
                image: bound.image.clone(),
                import: Rc::clone(&bound.import),
            })
            .collect();
        let device = FrameDevice {
            gpu,
            painter,
            streams: &self.frames,
            imports,
        };
        (draw(device), Ok(()))
    }
}

impl RendererStreams for BoundStreams {
    type Carried = ();

    fn take_streams(&mut self) {}

    fn adopt_streams(&mut self, (): ()) {}
}

type StreamState = RendererState<NoControl, BoundStreams>;

fn stream_state() -> Result<StreamState, TestError> {
    let presentation = ForeignPresentation(HeadlessPresentation::with_surfaces());
    let mut state = RendererState::with_streams(
        &presentation,
        &registered(),
        &setup(),
        RendererStart::Initial,
        None,
        |gpu| {
            Ok(BoundStreams {
                importer: gpu.foreign_importer::<ProducedForeignMemory>()?,
                frames: StreamFrames::default(),
                imports: Vec::new(),
            })
        },
    )?;
    state.attach(Attach {
        surface: surface()?,
        window: Arc::new(HeadlessWindow),
        alpha: SurfaceAlpha::Opaque,
        output: OutputRequest::default(),
        hdr_metadata: None,
        control: NoControl,
    })?;
    Ok(state)
}

fn capturing_stream_state() -> Result<(StreamState, CapturedFrames), TestError> {
    let mut state = stream_state()?;
    let captured = capturing(&mut state, &registered())?;
    Ok((state, captured))
}

const PRODUCED_USAGE: vk::ImageUsageFlags = vk::ImageUsageFlags::from_raw(
    vk::ImageUsageFlags::SAMPLED.as_raw() | vk::ImageUsageFlags::TRANSFER_DST.as_raw(),
);

fn filled_import(state: &StreamState, color: [u8; 4]) -> Result<ForeignImport, TestError> {
    let extent = vk::Extent2D {
        width: STREAM_FRAME.width,
        height: STREAM_FRAME.height,
    };
    let texels = usize::try_from(u64::from(extent.width) * u64::from(extent.height))?;
    let filled = color.repeat(texels);
    let mut foreign = ForeignProducer::on_device_of(state.gpu.device())?;
    let memory = foreign.produce(ExternalEncoding::Rgba8, extent, PRODUCED_USAGE, &[&filled])?;
    let importable = memory
        .description()
        .importable(ForeignSampling::ReportedFormat)
        .map_err(Error::ImportForeign)?;
    let resident = ResidentImage::import_foreign(
        state.gpu.device(),
        &memory,
        &importable,
        PRODUCED_USAGE,
        vk::ImageLayout::SHADER_READ_ONLY_OPTIMAL,
    )
    .map_err(Error::ImportForeign)?;
    Ok(state
        .streams
        .importer
        .adopt_resident(resident, ExternalSampling::Rgba)?)
}

fn stream_image(stream: &StreamId, generation: u64) -> StreamImage {
    StreamImage {
        stream: stream.clone(),
        generation,
        size: STREAM_FRAME,
    }
}

fn stream_extent() -> Result<PixelExtent, TestError> {
    Ok(PixelExtent::new(STREAM_FRAME.width, STREAM_FRAME.height)?)
}

fn stream_crop() -> Result<PixelRange, TestError> {
    Ok(stream_extent()?.pixel_range())
}

fn bind(
    state: &mut StreamState,
    image: &StreamImage,
    import: ForeignImport,
) -> Result<(), TestError> {
    let streams = &mut state.streams;
    let id = (streams.frames).bind(image, stream_crop()?, import.sampled_color(IMPORTED_COLOR));
    streams.imports = vec![BoundImport {
        image: id,
        import: Rc::new(import),
    }];
    Ok(())
}

fn leaf(commands: impl Into<Arc<[DrawCommand]>>) -> Result<Node, TestError> {
    Ok(Node::Leaf(Content::Packet(Packet::new(commands.into())?)))
}

fn stream_content(image: StreamImage) -> Content {
    let stretched = ImageFit::Stretch;
    Content::Stream(StreamLeaf::fitted(
        image,
        STREAM_AREA,
        stretched,
        STREAM_AREA.size(),
    ))
}

fn scene_with_stream(image: StreamImage) -> Result<SceneTree, TestError> {
    let background = DrawCommand::Fill {
        shape: Rect::from_size(viewport().size).into(),
        brush: Brush::Solid(Color::WHITE),
    };
    let mut tree = SceneTree::default();
    let changes = [
        insert(1, None, 0, leaf([background])?),
        insert(STREAM_LEAF, None, 1, Node::Leaf(stream_content(image))),
    ];
    for change in changes {
        tree.apply_change(SceneTree::ROOT, change)?;
    }
    Ok(tree)
}

fn mark_corner(tree: &mut SceneTree) -> Result<(), TestError> {
    let marker = DrawCommand::Fill {
        shape: MARKED_CORNER.into(),
        brush: Brush::Solid(Color::rgb(0x0000_0000)),
    };
    tree.apply_change(
        SceneTree::ROOT,
        insert(MARKER_LEAF, None, 2, leaf([marker])?),
    )?;
    Ok(())
}

struct DrawnStreams {
    drawn: Drawn,
    working: WorkingImage,
}

fn drawn(state: &mut StreamState, sequence: u64, tree: &SceneTree) -> Result<Drawn, TestError> {
    let surface_state = SurfaceState::default();
    Ok(state.draw(
        surface()?,
        frame(sequence, &surface_state),
        &tree.snapshot(),
    )?)
}

fn drawn_and_captured(
    state: &mut StreamState,
    captured: &CapturedFrames,
    sequence: u64,
    tree: &SceneTree,
) -> Result<DrawnStreams, TestError> {
    let drawn = drawn(state, sequence, tree)?;
    Ok(DrawnStreams {
        drawn,
        working: captured.last()?,
    })
}

fn reference_frame(
    tree: &SceneTree,
    image: &StreamImage,
    color: [u8; 4],
) -> Result<ReferenceFrame, TestError> {
    let mut streams = StreamFrames::default();
    let bound = streams.bind(image, stream_crop()?, IMPORTED_COLOR);
    let texel = color.map(|code| f64::from(code) / f64::from(u8::MAX));
    let sampled = Arc::new(SampledImage::filled(stream_extent()?, texel));
    let external = [(bound, sampled)].into_iter().collect();
    ReferenceRequest {
        setup: &setup(),
        scaled_viewport: scaled_viewport(viewport()),
        snapshot: &tree.snapshot(),
        streams: &streams,
        external,
        outline: None,
    }
    .render()
}

fn pixel_center_inside(area: Rect, x: u32, y: u32) -> bool {
    let center = |pixel: u32| viewport().pixel() * (f64::from(pixel) + 0.5);
    area.contains(Point::new(center(x), center(y)))
}

fn inside_stream_area(x: u32, y: u32) -> bool {
    pixel_center_inside(STREAM_AREA, x, y)
}

#[test]
fn an_imported_foreign_buffer_draws_through_the_presenter_like_the_reference()
-> Result<(), TestError> {
    let (mut state, captured) = capturing_stream_state()?;
    let image = stream_image(&StreamId::default(), 1);
    let red = filled_import(&state, RED)?;
    bind(&mut state, &image, red)?;
    let tree = scene_with_stream(image.clone())?;
    let DrawnStreams { drawn, working } = drawn_and_captured(&mut state, &captured, 1, &tree)?;
    assert_eq!(drawn.outcome, FrameOutcome::Shown);
    assert_eq!(drawn.draw_failures.total(), 0, "{:?}", drawn.draw_failures);
    let beyond = pixels_beyond_the_reference(&working, &reference_frame(&tree, &image, RED)?);
    assert!(beyond.is_empty(), "{beyond:?}");
    Ok(())
}

enum_with_values! {
    #[derive(Clone, Copy, Debug)]
    enum Unbinding {
        Rebind,
        Retire,
    }

    const ALL;
}

struct Unbound {
    outlived: bool,
    next: Drawn,
    tree: SceneTree,
    first: StreamImage,
}

fn unbound_while_a_frame_is_in_flight(
    state: &mut StreamState,
    unbinding: Unbinding,
) -> Result<Unbound, TestError> {
    let stream = StreamId::default();
    let first = stream_image(&stream, 1);
    let red = filled_import(state, RED)?;
    let read_by_the_frame: Weak<Image> = Arc::downgrade(red.bound().image().image());
    bind(state, &first, red)?;
    let mut tree = scene_with_stream(first.clone())?;
    let in_flight = drawn(state, 1, &tree)?;
    assert_eq!(in_flight.outcome, FrameOutcome::Shown);
    match unbinding {
        Unbinding::Rebind => {
            let blue = filled_import(state, BLUE)?;
            bind(state, &stream_image(&stream, 2), blue)?;
        }
        Unbinding::Retire => {
            state.streams.frames.retire(&stream);
            state.streams.imports.clear();
        }
    }
    let outlived = read_by_the_frame.upgrade().is_some();
    mark_corner(&mut tree)?;
    let next = drawn(state, 2, &tree)?;
    Ok(Unbound {
        outlived,
        next,
        tree,
        first,
    })
}

#[test]
fn an_import_bound_into_a_frame_in_flight_outlives_a_rebind_or_retire() -> Result<(), TestError> {
    for unbinding in Unbinding::ALL {
        let unbound = unbound_while_a_frame_is_in_flight(&mut stream_state()?, unbinding)?;
        assert!(
            unbound.outlived,
            "the image read by the frame in flight was freed by the {unbinding:?}"
        );
        assert_eq!(unbound.next.outcome, FrameOutcome::Shown);
    }
    Ok(())
}

#[test]
fn a_frame_after_a_rebind_or_retire_keeps_what_the_frame_in_flight_read() -> Result<(), TestError> {
    for unbinding in Unbinding::ALL {
        let (mut state, captured) = capturing_stream_state()?;
        let unbound = unbound_while_a_frame_is_in_flight(&mut state, unbinding)?;
        assert_eq!(unbound.next.outcome, FrameOutcome::Shown);
        let reference = reference_frame(&unbound.tree, &unbound.first, RED)?;
        let beyond = pixels_beyond_the_reference(&captured.last()?, &reference);
        assert!(beyond.is_empty(), "after a {unbinding:?}: {beyond:?}");
    }
    Ok(())
}

#[test]
fn a_rebound_stream_frame_repaints_its_area_and_leaves_the_rest() -> Result<(), TestError> {
    let (mut state, captured) = capturing_stream_state()?;
    let stream = StreamId::default();
    let first = stream_image(&stream, 1);
    let red = filled_import(&state, RED)?;
    bind(&mut state, &first, red)?;
    let mut tree = scene_with_stream(first)?;
    let DrawnStreams {
        drawn: shown_first,
        working: first_working,
    } = drawn_and_captured(&mut state, &captured, 1, &tree)?;
    let second = stream_image(&stream, 2);
    let blue = filled_import(&state, BLUE)?;
    bind(&mut state, &second, blue)?;
    let rebound = Change::SetContent {
        id: SceneNodeId(STREAM_LEAF),
        content: stream_content(second.clone()),
    };
    tree.apply_change(SceneTree::ROOT, rebound)?;
    let DrawnStreams {
        drawn: shown_second,
        working: second_working,
    } = drawn_and_captured(&mut state, &captured, 2, &tree)?;
    let beyond =
        pixels_beyond_the_reference(&second_working, &reference_frame(&tree, &second, BLUE)?);
    assert!(beyond.is_empty(), "{beyond:?}");
    let repainted = shown_second.stats.damaged_pixels - shown_first.stats.damaged_pixels;
    let changed_leaf_damage = STREAM_AREA.outset(viewport().pixel());
    let covered = (second_working.extent().pixels())
        .filter(|&(x, y)| pixel_center_inside(changed_leaf_damage, x, y))
        .count();
    assert_eq!(repainted, u64::try_from(covered)?);
    let changed_outside: Vec<_> = (second_working.extent().pixels())
        .filter(|&(x, y)| !inside_stream_area(x, y))
        .filter(|&(x, y)| second_working.pixel(x, y) != first_working.pixel(x, y))
        .collect();
    assert!(changed_outside.is_empty(), "{changed_outside:?}");
    Ok(())
}
