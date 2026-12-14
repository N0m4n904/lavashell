// SPDX-License-Identifier: GPL-3.0-only
use super::*;
use crate::failure::{DrawFailure, DrawingFailure};
use crate::test_programs::{DIMMED, register_dim};
use crate::test_surfaces::TestSurface;
use lavashell_core::effects::{Shadow, SourceFilter, SourceFilterId};
use lavashell_core::geometry::Size;
use lavashell_core::image::{Image, ImageFit, PixelFormat, StreamId, StreamImage};
use lavashell_core::scene::tree::{GroupScope, ImageLeaf, StreamLeaf};
use lavashell_core::shape::{Corners, RoundedRect};
use lavashell_core::units::NonNegativeDp;

fn fill_packet(rect: Rect, color: Color) -> Result<Packet, TestError> {
    Ok(Packet::new(Arc::from([DrawCommand::Fill {
        shape: rect.into(),
        brush: color.into(),
    }]))?)
}

fn insert_group(
    tree: &mut SceneTree,
    id: u64,
    parent: Option<u64>,
    index: u32,
    group: Group,
) -> Result<(), TestError> {
    tree.apply_change(
        SceneTree::ROOT,
        Change::Insert {
            id: SceneNodeId(id),
            parent: parent.map(SceneNodeId),
            index,
            node: Node::Group(group),
        },
    )?;
    Ok(())
}

fn insert_leaf(
    tree: &mut SceneTree,
    id: u64,
    parent: Option<u64>,
    index: u32,
    content: Content,
) -> Result<(), TestError> {
    tree.apply_change(
        SceneTree::ROOT,
        Change::Insert {
            id: SceneNodeId(id),
            parent: parent.map(SceneNodeId),
            index,
            node: Node::Leaf(content),
        },
    )?;
    Ok(())
}

fn set_scroll_y(tree: &mut SceneTree, id: u64, dy: f64) -> Result<(), TestError> {
    tree.apply_change(
        SceneTree::ROOT,
        Change::SetSlot {
            id: SceneNodeId(id),
            slot: SlotChange::Transform(Slot::Value(Affine::translate(Point::new(
                Dp::ZERO,
                Dp::new(dy),
            )))),
        },
    )?;
    Ok(())
}

#[test]
fn offscreen_packet_and_image_leaves_are_skipped_and_cached_leaves_survive_offscreen_scroll()
-> Result<(), TestError> {
    let mut tree = SceneTree::default();
    insert_group(&mut tree, 1, None, 0, Group::default())?;
    let packet = fill_packet(
        Rect::new(Dp::ZERO, Dp::new(200.0), Dp::new(40.0), Dp::new(20.0)),
        Color::WHITE,
    )?;
    let image = ImageLeaf::fitted(
        Image::from_pixels(
            vec![255; 8 * 8 * 4],
            TestSurface::new(8, 8).pixel_size(),
            PixelFormat::StraightSrgbRgba8,
        )?,
        Rect::new(Dp::ZERO, Dp::new(240.0), Dp::new(40.0), Dp::new(20.0)),
        ImageFit::Stretch,
        Size::new(Dp::new(100.0), Dp::new(100.0)),
    );
    insert_leaf(&mut tree, 2, Some(1), 0, Content::Packet(packet))?;
    insert_leaf(&mut tree, 3, Some(1), 1, Content::Image(image))?;

    let mut painter = test_painter()?;
    let surface = lavashell_test_fixtures::issued_surface_id(40)?;
    let offscreen_plan = paint_offscreen_case(&mut painter, surface, &tree, Affine::IDENTITY, 0)?;
    assert_eq!(offscreen_plan.leaves(), []);
    assert_eq!(painter.render_stats().cache_misses, 0);

    set_scroll_y(&mut tree, 1, -180.0)?;
    let onscreen_plan = paint_offscreen_case(&mut painter, surface, &tree, Affine::IDENTITY, 1)?;
    assert_eq!(onscreen_plan.leaves().len(), 2);
    let initial_resident = first_planned_leaf(&onscreen_plan)?.resident_id().clone();
    assert_eq!(
        (
            painter.render_stats().cache_misses,
            painter.render_stats().cache_hits
        ),
        (2, 0)
    );

    set_scroll_y(&mut tree, 1, 0.0)?;
    let back_offscreen = paint_offscreen_case(&mut painter, surface, &tree, Affine::IDENTITY, 2)?;
    assert_eq!(back_offscreen.leaves(), []);

    set_scroll_y(&mut tree, 1, -180.0)?;
    let returned = paint_offscreen_case(&mut painter, surface, &tree, Affine::IDENTITY, 3)?;
    assert_eq!(
        first_planned_leaf(&returned)?.resident_id(),
        &initial_resident
    );
    assert_eq!(
        (
            painter.render_stats().cache_misses,
            painter.render_stats().cache_hits
        ),
        (2, 2)
    );
    Ok(())
}

#[test]
fn clipped_offscreen_group_skips_its_entire_subtree() -> Result<(), TestError> {
    let mut tree = SceneTree::default();
    insert_group(&mut tree, 1, None, 0, offscreen_clipped_group())?;
    let inside_viewport = fill_packet(
        Rect::new(Dp::ZERO, Dp::ZERO, Dp::new(50.0), Dp::new(50.0)),
        Color::WHITE,
    )?;
    insert_leaf(&mut tree, 2, Some(1), 0, Content::Packet(inside_viewport))?;

    let mut painter = test_painter()?;
    let surface = lavashell_test_fixtures::issued_surface_id(41)?;
    let plan = paint_offscreen_case(&mut painter, surface, &tree, Affine::IDENTITY, 0)?;
    assert_eq!(plan.leaves(), []);
    assert_eq!(painter.render_stats().cache_misses, 0);
    Ok(())
}

#[test]
fn shadow_blur_effect_and_rotated_leaves_reaching_into_viewport_are_not_culled()
-> Result<(), TestError> {
    let mut tree = SceneTree::default();
    let shadow_packet = Packet::new(Arc::from([DrawCommand::Shadow {
        shape: Rect::new(Dp::new(10.0), Dp::new(106.0), Dp::new(30.0), Dp::new(20.0)).into(),
        shadow: Shadow::new(
            Color::WHITE,
            Dp::new(8.0),
            Point::new(Dp::ZERO, Dp::new(-12.0)),
        )?,
    }]))?;
    insert_leaf(&mut tree, 1, None, 0, Content::Packet(shadow_packet))?;

    insert_group(
        &mut tree,
        2,
        None,
        1,
        effect_group(
            Rect::new(Dp::ZERO, Dp::ZERO, Dp::new(100.0), Dp::new(140.0)),
            NonNegativeDp::try_new(Dp::new(10.0))?,
            None,
        ),
    )?;
    let blurred_child = fill_packet(
        Rect::new(Dp::new(10.0), Dp::new(104.0), Dp::new(20.0), Dp::new(10.0)),
        Color::WHITE,
    )?;
    insert_leaf(&mut tree, 3, Some(2), 0, Content::Packet(blurred_child))?;

    insert_group(
        &mut tree,
        4,
        None,
        2,
        Group {
            transform: Slot::Value(Affine::rotate_about(
                Point::new(Dp::new(50.0), Dp::new(90.0)),
                90.deg(),
            )),
            ..Group::default()
        },
    )?;
    let rotated_child = fill_packet(
        Rect::new(Dp::new(20.0), Dp::new(105.0), Dp::new(30.0), Dp::new(10.0)),
        Color::WHITE,
    )?;
    insert_leaf(&mut tree, 5, Some(4), 0, Content::Packet(rotated_child))?;

    let mut painter = test_painter()?;
    let surface = lavashell_test_fixtures::issued_surface_id(42)?;
    let plan = paint_offscreen_case(&mut painter, surface, &tree, Affine::IDENTITY, 0)?;
    assert_eq!(painter.render_stats().cache_misses, 3);
    assert_ne!(plan.ops(), []);
    Ok(())
}

const OFFSCREEN_RECT: Rect = Rect::new(Dp::ZERO, Dp::new(200.0), Dp::new(50.0), Dp::new(50.0));

fn offscreen_clipped_group() -> Group {
    Group {
        clip: Some(Slot::Value(RoundedRect::new(
            OFFSCREEN_RECT,
            Corners::all(Dp::ZERO),
        ))),
        ..Group::default()
    }
}

fn effect_group(bounds: Rect, blur: NonNegativeDp, filter: Option<SourceFilter>) -> Group {
    Group {
        scope: Some(
            GroupScope::Effect {
                bounds,
                blur,
                filter,
            }
            .into(),
        ),
        ..Group::default()
    }
}

fn paint_offscreen_case(
    painter: &mut Painter,
    surface: SurfaceId,
    tree: &SceneTree,
    dp_to_output: Affine,
    sequence: u64,
) -> Result<ExecutionPlan, TestError> {
    paint_plan_at(
        painter,
        surface,
        tree.snapshot().at(Duration::ZERO),
        PixelExtent::new(100, 100)?,
        dp_to_output,
        sequence,
    )
}

#[test]
fn stream_leaves_are_never_culled_even_inside_an_offscreen_clipped_group() -> Result<(), TestError>
{
    let mut tree = SceneTree::default();
    insert_group(&mut tree, 1, None, 0, offscreen_clipped_group())?;
    let stream = StreamLeaf::fitted(
        StreamImage {
            stream: StreamId::default(),
            generation: 1,
            size: TestSurface::new(8, 8).pixel_size(),
        },
        OFFSCREEN_RECT,
        ImageFit::Stretch,
        Size::new(Dp::new(100.0), Dp::new(100.0)),
    );
    insert_leaf(&mut tree, 2, Some(1), 0, Content::Stream(stream))?;

    let mut painter = test_painter()?;
    let surface = lavashell_test_fixtures::issued_surface_id(43)?;
    drop(paint_offscreen_case(
        &mut painter,
        surface,
        &tree,
        Affine::IDENTITY,
        0,
    )?);
    assert_eq!(painter.render_stats().uncached_leaves, 1);
    let failures = painter.take_draw_failures();
    assert_eq!(
        (failures.count(DrawFailure::StreamUnbound), failures.total()),
        (1, 1)
    );
    Ok(())
}

#[test]
fn effect_groups_with_a_filter_are_never_culled() -> Result<(), TestError> {
    let mut store = Store::default();
    crate::register::register(&mut store);
    register_dim(&mut store);
    let fonts = crate::test_font::no_system_fonts();
    let mut painter = Painter::new(&store, &fonts, TextConfiguration::QUARTER_PIXEL)?;

    let mut tree = SceneTree::default();
    insert_group(&mut tree, 1, None, 0, offscreen_clipped_group())?;
    let dimmed = SourceFilter {
        id: DIMMED,
        parameters: vec![0.5],
        outset: NonNegativeDp::ZERO,
    };
    insert_group(
        &mut tree,
        2,
        Some(1),
        0,
        effect_group(OFFSCREEN_RECT, NonNegativeDp::ZERO, Some(dimmed)),
    )?;
    insert_leaf(
        &mut tree,
        3,
        Some(2),
        0,
        Content::Packet(fill_packet(OFFSCREEN_RECT, Color::WHITE)?),
    )?;
    let missing = SourceFilter {
        id: SourceFilterId(99),
        parameters: Vec::new(),
        outset: NonNegativeDp::ZERO,
    };
    insert_group(
        &mut tree,
        4,
        Some(1),
        1,
        effect_group(OFFSCREEN_RECT, NonNegativeDp::ZERO, Some(missing)),
    )?;

    let surface = lavashell_test_fixtures::issued_surface_id(44)?;
    drop(paint_offscreen_case(
        &mut painter,
        surface,
        &tree,
        Affine::IDENTITY,
        0,
    )?);
    assert_eq!(painter.render_stats().cache_misses, 1);
    let failures = painter.take_draw_failures();
    assert_eq!(
        (
            failures.count(DrawFailure::UnregisteredSourceFilter),
            failures.total()
        ),
        (1, 1)
    );
    Ok(())
}

#[test]
fn empty_groups_are_dropped_while_failing_groups_including_scaled_blur_overflow_and_underflow_report()
-> Result<(), TestError> {
    let surface = lavashell_test_fixtures::issued_surface_id(45)?;
    let mut painter = test_painter()?;

    let mut empty_tree = SceneTree::default();
    insert_group(&mut empty_tree, 1, None, 0, offscreen_clipped_group())?;
    let empty_plan = paint_offscreen_case(&mut painter, surface, &empty_tree, Affine::IDENTITY, 0)?;
    assert_eq!(empty_plan.ops(), []);
    assert_eq!(painter.take_draw_failures().total(), 0);

    let mut overflow_tree = SceneTree::default();
    insert_group(
        &mut overflow_tree,
        1,
        None,
        0,
        Group {
            opacity: Slot::Value(f64::NAN),
            ..offscreen_clipped_group()
        },
    )?;
    insert_group(
        &mut overflow_tree,
        2,
        None,
        1,
        effect_group(
            OFFSCREEN_RECT,
            NonNegativeDp::try_new(Dp::new(1e308))?,
            None,
        ),
    )?;
    drop(paint_offscreen_case(
        &mut painter,
        surface,
        &overflow_tree,
        Affine::scale(2.0, 2.0),
        1,
    )?);
    let overflow_failures = painter.take_draw_failures();
    assert_eq!(
        (
            overflow_failures.count(DrawFailure::NumberRange),
            overflow_failures.total()
        ),
        (2, 2)
    );

    let mut underflow_tree = SceneTree::default();
    insert_group(
        &mut underflow_tree,
        1,
        None,
        0,
        effect_group(
            OFFSCREEN_RECT,
            NonNegativeDp::try_new(Dp::new(f64::from_bits(1)))?,
            None,
        ),
    )?;
    drop(paint_offscreen_case(
        &mut painter,
        surface,
        &underflow_tree,
        Affine::scale(0.25, 0.25),
        2,
    )?);
    let underflow_failures = painter.take_draw_failures();
    assert_eq!(
        (
            underflow_failures.count(DrawFailure::Drawing(DrawingFailure::NumberOutsideItsBounds)),
            underflow_failures.total()
        ),
        (1, 1)
    );
    Ok(())
}

#[test]
fn non_finite_transform_inside_an_offscreen_clipped_group_still_reports_its_failure()
-> Result<(), TestError> {
    let mut tree = SceneTree::default();
    insert_group(&mut tree, 1, None, 0, offscreen_clipped_group())?;
    insert_group(
        &mut tree,
        2,
        Some(1),
        0,
        Group {
            transform: Slot::Value(Affine::translate(Point::new(Dp::new(f64::NAN), Dp::ZERO))),
            ..Group::default()
        },
    )?;
    insert_leaf(
        &mut tree,
        3,
        Some(2),
        0,
        Content::Packet(fill_packet(OFFSCREEN_RECT, Color::WHITE)?),
    )?;

    let mut painter = test_painter()?;
    let surface = lavashell_test_fixtures::issued_surface_id(46)?;
    drop(paint_offscreen_case(
        &mut painter,
        surface,
        &tree,
        Affine::IDENTITY,
        0,
    )?);
    let failures = painter.take_draw_failures();
    assert_eq!(
        (failures.count(DrawFailure::NumberRange), failures.total()),
        (1, 1)
    );
    Ok(())
}
