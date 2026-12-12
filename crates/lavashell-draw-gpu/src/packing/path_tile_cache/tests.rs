// SPDX-License-Identifier: GPL-3.0-only
use super::*;
use crate::error::GpuDrawError;
use crate::word_space::{WordSpace, narrow_to_f32, rect_edges};
use lavashell_draw::{
    AffineTransform, DrawError, FillRule, LoweringScope, Paint, PathCache, PathCommand,
    PathContour, PathData, PrimitiveCommand, PrimitiveOp, PrimitiveShape, ShapeArena, VectorPoint,
    WorkingColor,
};
use lavashell_draw_shaders::records::{CountedRecordHeader, Words, words_of};

#[derive(Debug, thiserror::Error)]
enum PathTileTestFailure {
    #[error(transparent)]
    Draw(#[from] DrawError),
    #[error(transparent)]
    Gpu(#[from] GpuDrawError),
    #[error("a test value is outside the integer range of the type it is converted to")]
    IntegerRange(#[from] std::num::TryFromIntError),
    #[error("a filled path lowered to no path shape")]
    NoPathShape,
    #[error("the tile cache of the packed surface holds other than one path")]
    NoSoleCachedPath,
}

mod drawn_frames;

const STAR: [[f64; 2]; 10] = [
    [50.25, 3.5],
    [61.0, 40.125],
    [97.5, 41.0],
    [68.75, 62.5],
    [79.0, 98.25],
    [50.0, 76.0],
    [20.5, 97.75],
    [31.25, 62.0],
    [2.0, 40.5],
    [38.5, 39.75],
];

fn trace_polygon(corners: &[[f64; 2]]) -> Result<Arc<PathData>, DrawError> {
    let mut commands = Vec::with_capacity(corners.len() + 1);
    for (index, &[x, y]) in corners.iter().enumerate() {
        let point = VectorPoint::new(x, y)?;
        commands.push(match index {
            0 => PathCommand::MoveTo(point),
            _ => PathCommand::LineTo(point),
        });
    }
    commands.push(PathCommand::Close);
    Ok(Arc::new(PathData::from_contours(vec![PathContour::new(
        commands,
    )])))
}

fn trace_curved_drop(scale: f64) -> Result<Arc<PathData>, DrawError> {
    let point = |x: f64, y: f64| VectorPoint::new(x * scale, y * scale);
    Ok(Arc::new(PathData::from_contours(vec![PathContour::new(
        vec![
            PathCommand::MoveTo(point(52.0, 6.0)?),
            PathCommand::QuadTo(point(98.0, 60.0)?, point(56.0, 94.0)?),
            PathCommand::QuadTo(point(4.0, 70.0)?, point(52.0, 6.0)?),
            PathCommand::Close,
        ],
    )])))
}

fn lower_fill(
    path: &Arc<PathData>,
    rule: FillRule,
    paths: &mut PathCache,
) -> Result<PathShape, PathTileTestFailure> {
    let command = PrimitiveCommand::FillPath {
        path: Arc::clone(path),
        rule,
        paint: Paint::solid(WorkingColor::from_srgb_u8(200, 40, 90, 255)),
    };
    let op = PrimitiveOp::lower(
        &command,
        LoweringScope::ROOT,
        &mut ShapeArena::default(),
        paths,
    )?;
    match op.as_ref().map(PrimitiveOp::shape) {
        Some(PrimitiveShape::Path(shape)) => Ok(shape.clone()),
        _ => Err(PathTileTestFailure::NoPathShape),
    }
}

fn flatten_outline(
    path: &Arc<PathData>,
    transform: AffineTransform,
) -> Result<PathShape, PathTileTestFailure> {
    PathShape::of_glyph_outline(path, transform)?.ok_or(PathTileTestFailure::NoPathShape)
}

fn bin_from_scratch(path: &PathShape) -> Result<PathTiles, GpuDrawError> {
    bin_segments_into_tiles(path.segments(), path.bounds())
}

fn pack_words(
    tiles: &PathTiles,
    expected_tile_pixels: u32,
) -> Result<Vec<Words>, PathTileTestFailure> {
    let mut words = WordSpace::default();
    let header_at = tiles.push_records(&mut words)?;
    let packed = words.as_slice();
    let header = usize::try_from(header_at)?;
    let table = header + words_of::<CountedRecordHeader>();
    assert_eq!(
        packed[header],
        narrow_to_f32(rect_edges(tiles.bounds))?.map(f32::to_bits)
    );
    assert_eq!(
        packed[header + 1],
        [
            u32::try_from(tiles.columns)?,
            u32::try_from(tiles.rows)?,
            expected_tile_pixels,
            0
        ]
    );
    assert_eq!(packed.len(), table + tiles.columns * tiles.rows);
    assert!(packed[table..].iter().all(|&[tile, ..]| tile < header_at));
    Ok(packed.to_vec())
}

#[test]
fn a_path_drawn_in_every_frame_keeps_the_tiles_binned_in_its_first_frame()
-> Result<(), PathTileTestFailure> {
    let mut paths = PathCache::default();
    let mut cache = PathTileCache::default();
    let star = trace_polygon(&STAR)?;
    let first = cache.tiles_of(&lower_fill(&star, FillRule::NonZero, &mut paths)?)?;
    cache.forget_unused();
    for _ in 1..4 {
        let drawn = cache.tiles_of(&lower_fill(&star, FillRule::NonZero, &mut paths)?)?;
        assert!(Arc::ptr_eq(&drawn, &first));
        cache.forget_unused();
    }
    Ok(())
}

#[test]
fn an_outline_flattened_again_in_each_frame_finds_the_tiles_of_its_equal_segments()
-> Result<(), PathTileTestFailure> {
    let mut cache = PathTileCache::default();
    let drop = trace_curved_drop(1.5)?;
    let placed = AffineTransform::translation(12.25, 30.5)?;
    let earlier = flatten_outline(&drop, placed)?;
    let first = cache.tiles_of(&earlier)?;
    cache.forget_unused();
    let later = flatten_outline(&drop, placed)?;
    assert!(!Arc::ptr_eq(
        earlier.shared_segments(),
        later.shared_segments()
    ));
    assert!(Arc::ptr_eq(&cache.tiles_of(&later)?, &first));
    assert_eq!(Arc::strong_count(earlier.shared_segments()), 1);
    assert_eq!(Arc::strong_count(later.shared_segments()), 2);
    assert!(
        !cache
            .by_ptr
            .contains_key(&Arc::as_ptr(earlier.shared_segments()).addr())
    );
    assert!(
        cache
            .by_ptr
            .contains_key(&Arc::as_ptr(later.shared_segments()).addr())
    );
    Ok(())
}

#[test]
fn a_path_left_undrawn_stays_cached_while_its_segments_live_and_evicts_once_dropped()
-> Result<(), PathTileTestFailure> {
    let mut cache = PathTileCache::default();
    let kept = flatten_outline(&trace_polygon(&STAR)?, AffineTransform::IDENTITY)?;
    let curve = trace_curved_drop(1.0)?;
    let dropped = flatten_outline(&curve, AffineTransform::IDENTITY)?;
    let kept_tiles = cache.tiles_of(&kept)?;
    let dropped_tiles = cache.tiles_of(&dropped)?;
    cache.forget_unused();
    assert_eq!(Arc::strong_count(&dropped_tiles), 2);
    assert_eq!(Arc::strong_count(dropped.shared_segments()), 2);

    assert!(Arc::ptr_eq(&cache.tiles_of(&kept)?, &kept_tiles));
    cache.forget_unused();
    assert_eq!(Arc::strong_count(&kept_tiles), 2);
    assert_eq!(Arc::strong_count(&dropped_tiles), 2);
    assert_eq!(Arc::strong_count(dropped.shared_segments()), 2);
    assert!(Arc::ptr_eq(&cache.tiles_of(&dropped)?, &dropped_tiles));
    cache.forget_unused();

    let dropped_ptr = Arc::as_ptr(dropped.shared_segments()).addr();
    drop(dropped);
    assert!(Arc::ptr_eq(&cache.tiles_of(&kept)?, &kept_tiles));
    cache.forget_unused();
    assert_eq!(Arc::strong_count(&kept_tiles), 2);
    assert_eq!(Arc::strong_count(&dropped_tiles), 1);
    assert!(!cache.by_ptr.contains_key(&dropped_ptr));

    let rebuilt = flatten_outline(&curve, AffineTransform::IDENTITY)?;
    let binned_again = cache.tiles_of(&rebuilt)?;
    assert!(!Arc::ptr_eq(&binned_again, &dropped_tiles));
    assert_eq!(*binned_again, *dropped_tiles);
    Ok(())
}

#[test]
fn a_frame_drawing_no_paths_evicts_only_paths_whose_external_segments_dropped()
-> Result<(), PathTileTestFailure> {
    let mut cache = PathTileCache::default();
    let drawn = flatten_outline(&trace_polygon(&STAR)?, AffineTransform::IDENTITY)?;
    let tiles = cache.tiles_of(&drawn)?;
    cache.forget_unused();
    cache.forget_unused();
    assert_eq!(cache.binned.len(), 1);
    assert_eq!(Arc::strong_count(&tiles), 2);
    assert_eq!(Arc::strong_count(drawn.shared_segments()), 2);

    drop(drawn);
    cache.forget_unused();
    assert!(cache.binned.is_empty());
    assert!(cache.by_ptr.is_empty());
    assert_eq!(Arc::strong_count(&tiles), 1);
    Ok(())
}

#[test]
fn paths_whose_segments_differ_in_one_bit_or_in_direction_never_share_tiles()
-> Result<(), PathTileTestFailure> {
    let mut cache = PathTileCache::default();
    let mut nudged = STAR;
    nudged[4][0] = nudged[4][0].next_up();
    let mut reversed = STAR;
    reversed.reverse();
    let shapes = [STAR, nudged, reversed]
        .iter()
        .map(|corners| flatten_outline(&trace_polygon(corners)?, AffineTransform::IDENTITY))
        .collect::<Result<Vec<_>, _>>()?;
    let tiles = (shapes.iter())
        .map(|shape| cache.tiles_of(shape))
        .collect::<Result<Vec<_>, _>>()?;
    for (index, (shape, binned)) in shapes.iter().zip(&tiles).enumerate() {
        assert_eq!(**binned, bin_from_scratch(shape)?);
        for other in &tiles[index + 1..] {
            assert!(!Arc::ptr_eq(binned, other));
        }
    }
    assert_ne!(*tiles[0], *tiles[2]);
    Ok(())
}

#[test]
fn both_fill_rules_of_one_path_share_tiles_because_binning_counts_windings_without_the_rule()
-> Result<(), PathTileTestFailure> {
    let mut paths = PathCache::default();
    let mut cache = PathTileCache::default();
    let star = trace_polygon(&STAR)?;
    let non_zero = lower_fill(&star, FillRule::NonZero, &mut paths)?;
    let even_odd = lower_fill(&star, FillRule::EvenOdd, &mut paths)?;
    assert_eq!(
        (non_zero.rule(), even_odd.rule()),
        (FillRule::NonZero, FillRule::EvenOdd)
    );
    let non_zero_tiles = cache.tiles_of(&non_zero)?;
    let even_odd_tiles = cache.tiles_of(&even_odd)?;
    assert!(Arc::ptr_eq(&non_zero_tiles, &even_odd_tiles));
    assert_eq!(*non_zero_tiles, bin_from_scratch(&non_zero)?);
    assert_eq!(*even_odd_tiles, bin_from_scratch(&even_odd)?);
    Ok(())
}

#[test]
fn packed_words_of_cached_tiles_equal_the_words_of_binning_from_scratch()
-> Result<(), PathTileTestFailure> {
    let mut paths = PathCache::default();
    let mut cache = PathTileCache::default();
    let star = trace_polygon(&STAR)?;
    let drop = trace_curved_drop(3.25)?;
    for _ in 0..3 {
        for (path, rule, expected_tile_pixels) in [
            (&star, FillRule::EvenOdd, 16_u32),
            (&drop, FillRule::NonZero, 16_u32),
        ] {
            let shape = lower_fill(path, rule, &mut paths)?;
            assert_eq!(
                pack_words(&*cache.tiles_of(&shape)?, expected_tile_pixels)?,
                pack_words(&bin_from_scratch(&shape)?, expected_tile_pixels)?
            );
        }
        cache.forget_unused();
    }
    Ok(())
}
