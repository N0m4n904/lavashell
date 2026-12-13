// SPDX-License-Identifier: GPL-3.0-only
use super::*;

fn assert_grid_cleared(drawn: &DrawnPixels) -> Result<(), GridTestFailure> {
    let grid = grid_of(drawn)?;
    assert!(grid.links.is_empty());
    assert!(grid.levels.iter().all(|level| level.max_run.is_none()));
    assert!(
        grid.levels
            .iter()
            .all(|level| level.touched_words.is_empty())
    );
    assert!(
        grid.levels
            .iter()
            .all(|level| level.occupied.iter().all(|&word| word == 0))
    );
    Ok(())
}

fn head_tail_max_run(grid: &CellGrid, level: usize, cell: usize) -> Option<usize> {
    let head = grid.levels[level].heads[cell]?;
    Some(grid.links[head.link()].tail_max_run)
}

#[test]
fn clear_resets_touched_words_level_max_runs_and_head_tail_max_runs() -> Result<(), GridTestFailure>
{
    let packed_extent = PixelExtent::new(64, 64)?;
    let packed_side = cell_side(8)?;
    let mut packed = DrawnPixels::default();
    for run in 0..80 {
        add_rect(
            &mut packed,
            square((run % 8) * 8, (run / 8) * 6, 8)?,
            packed_extent,
            usize::try_from(run)? + 50,
        );
    }
    assert_eq!(
        query(&mut packed, square(0, 0, 64)?, packed_extent, packed_side)?,
        Some(129)
    );
    let packed_level = &grid_of(&packed)?.levels[0];
    assert_eq!(
        packed_level.touched_words.len(),
        packed_level.occupied.len()
    );
    packed.clear();
    assert_grid_cleared(&packed)?;
    add_rect(&mut packed, square(0, 0, 8)?, packed_extent, 2);
    assert_eq!(
        query(&mut packed, square(0, 0, 64)?, packed_extent, packed_side)?,
        Some(2)
    );
    assert_eq!(grid_of(&packed)?.levels[0].max_run, Some(2));
    assert_eq!(grid_of(&packed)?.levels[0].touched_words.len(), 1);
    assert_eq!(head_tail_max_run(grid_of(&packed)?, 0, 0), Some(2));
    add_rect(&mut packed, square(8, 0, 8)?, packed_extent, 0);
    assert_eq!(
        query(&mut packed, square(8, 0, 8)?, packed_extent, packed_side)?,
        Some(0)
    );
    assert_eq!(grid_of(&packed)?.levels[0].touched_words.len(), 1);
    assert_eq!(head_tail_max_run(grid_of(&packed)?, 0, 1), Some(0));

    let extent = PixelExtent::new(1024, 1024)?;
    let side = cell_side(2)?;
    let mut sparse = DrawnPixels::default();
    add_rect(&mut sparse, square(100, 100, 2)?, extent, 42);
    add_rect(&mut sparse, square(500, 500, 2)?, extent, 17);
    assert_eq!(
        query(&mut sparse, square(100, 100, 2)?, extent, side)?,
        Some(42)
    );
    assert_eq!(grid_of(&sparse)?.levels[0].touched_words.len(), 2);
    sparse.clear();
    assert_grid_cleared(&sparse)?;
    add_rect(&mut sparse, square(100, 100, 2)?, extent, 2);
    assert_eq!(
        query(&mut sparse, square(100, 100, 2)?, extent, side)?,
        Some(2)
    );
    let sparse_grid = grid_of(&sparse)?;
    let sparse_level = &sparse_grid.levels[0];
    assert_eq!(sparse_level.max_run, Some(2));
    assert_eq!(sparse_level.touched_words.len(), 1);
    assert_eq!(
        head_tail_max_run(sparse_grid, 0, 50 * sparse_level.columns + 50),
        Some(2)
    );
    assert_eq!(
        query(&mut sparse, square(500, 500, 2)?, extent, side)?,
        None
    );
    sparse.clear();
    assert_grid_cleared(&sparse)?;
    assert_eq!(
        query(&mut sparse, square(100, 100, 2)?, extent, side)?,
        None
    );
    Ok(())
}

#[test]
fn tail_max_run_tracks_chain_suffix_max_for_non_monotonic_insertions() -> Result<(), GridTestFailure>
{
    let extent = PixelExtent::new(128, 128)?;
    let side = cell_side(32)?;
    let mut drawn = DrawnPixels::default();
    let entries = [
        (square(0, 0, 4)?, 5_usize),
        (square(8, 0, 4)?, 10),
        (square(0, 0, 4)?, 2),
        (square(16, 0, 4)?, 8),
        (square(0, 8, 4)?, 1),
        (square(8, 8, 4)?, 7),
        (square(16, 8, 4)?, 3),
    ];
    for &(piece, run) in &entries {
        add_rect(&mut drawn, piece, extent, run);
    }

    assert_eq!(query(&mut drawn, square(0, 0, 4)?, extent, side)?, Some(5));
    assert_eq!(query(&mut drawn, square(8, 0, 4)?, extent, side)?, Some(10));
    assert_eq!(query(&mut drawn, square(16, 0, 4)?, extent, side)?, Some(8));
    assert_eq!(query(&mut drawn, square(0, 8, 4)?, extent, side)?, Some(1));
    assert_eq!(query(&mut drawn, square(8, 8, 4)?, extent, side)?, Some(7));
    assert_eq!(query(&mut drawn, square(16, 8, 4)?, extent, side)?, Some(3));
    assert_eq!(query(&mut drawn, square(24, 24, 4)?, extent, side)?, None);

    assert_eq!(
        query_many(
            &mut drawn,
            &[square(0, 0, 4)?],
            extent,
            side,
            RunQueryBounds::between(4, 9)
        )?,
        Some(5)
    );
    assert_eq!(
        query_many(
            &mut drawn,
            &[square(0, 0, 4)?],
            extent,
            side,
            RunQueryBounds::between(5, 9)
        )?,
        None
    );
    assert_eq!(
        query_many(
            &mut drawn,
            &[square(0, 8, 4)?],
            extent,
            side,
            RunQueryBounds::at_least(2)
        )?,
        None
    );
    assert_eq!(
        query_many(
            &mut drawn,
            &[square(8, 8, 4)?],
            extent,
            side,
            RunQueryBounds::at_least(7)
        )?,
        Some(7)
    );
    assert_eq!(
        query_many(
            &mut drawn,
            &[square(8, 8, 4)?],
            extent,
            side,
            RunQueryBounds {
                after: Some(usize::MAX),
                stop_at: usize::MAX,
            },
        )?,
        None
    );

    let grid = grid_of(&drawn)?;
    let level = &grid.levels[0];
    let mut chain = Vec::new();
    let mut cursor = level.heads[0];
    while let Some(id) = cursor {
        let entry = grid.links[id.link()];
        chain.push((entry.run, entry.tail_max_run));
        cursor = entry.next;
    }
    assert_eq!(
        chain,
        vec![
            (3, 10),
            (7, 10),
            (1, 10),
            (8, 10),
            (2, 10),
            (10, 10),
            (5, 5),
        ]
    );
    Ok(())
}

#[test]
fn sparse_touched_words_deduplicate_cells_in_the_same_word_and_clear_completely()
-> Result<(), GridTestFailure> {
    let extent = PixelExtent::new(1024, 512)?;
    let side = cell_side(2)?;
    let mut drawn = DrawnPixels::default();
    add_rect(&mut drawn, square(0, 0, 2)?, extent, 3);
    add_rect(&mut drawn, square(0, 0, 2)?, extent, 9);
    add_rect(&mut drawn, square(20, 0, 2)?, extent, 4);
    add_rect(&mut drawn, square(126, 0, 2)?, extent, 6);
    add_rect(&mut drawn, square(128, 0, 2)?, extent, 11);
    add_rect(&mut drawn, square(500, 400, 2)?, extent, 7);

    assert_eq!(query(&mut drawn, square(0, 0, 2)?, extent, side)?, Some(9));
    assert_eq!(
        query(&mut drawn, square(128, 0, 2)?, extent, side)?,
        Some(11)
    );
    assert_eq!(
        query(&mut drawn, square(500, 400, 2)?, extent, side)?,
        Some(7)
    );

    let level = &grid_of(&drawn)?.levels[0];
    assert_eq!(level.touched_words.len(), 3);

    drawn.clear();
    assert_grid_cleared(&drawn)?;

    add_rect(&mut drawn, square(0, 0, 2)?, extent, 1);
    assert_eq!(query(&mut drawn, square(0, 0, 2)?, extent, side)?, Some(1));
    assert_eq!(query(&mut drawn, square(128, 0, 2)?, extent, side)?, None);
    assert_eq!(query(&mut drawn, square(500, 400, 2)?, extent, side)?, None);
    assert_eq!(grid_of(&drawn)?.levels[0].touched_words.len(), 1);
    Ok(())
}

#[test]
fn grid_reuses_levels_across_coarser_and_finer_cell_sides_on_the_same_extent()
-> Result<(), GridTestFailure> {
    let extent = PixelExtent::new(512, 512)?;
    let mut drawn = DrawnPixels::default();

    add_rect(&mut drawn, square(10, 10, 20)?, extent, 4);
    assert_eq!(
        query(&mut drawn, square(15, 15, 4)?, extent, cell_side(64)?)?,
        Some(4)
    );
    let side_64_ptr = grid_of(&drawn)?.levels[0].occupied.as_ptr();
    let side_256_ptr = grid_of(&drawn)?.levels[2].occupied.as_ptr();
    assert_eq!(grid_of(&drawn)?.start_level, 0);

    drawn.clear();
    add_rect(&mut drawn, square(100, 100, 40)?, extent, 7);
    assert_eq!(
        query(&mut drawn, square(110, 110, 8)?, extent, cell_side(256)?)?,
        Some(7)
    );
    assert_eq!(grid_of(&drawn)?.levels[0].occupied.as_ptr(), side_64_ptr);
    assert_eq!(grid_of(&drawn)?.levels[2].occupied.as_ptr(), side_256_ptr);
    assert_eq!(grid_of(&drawn)?.start_level, 2);
    assert_eq!(grid_of(&drawn)?.levels[0].max_run, None);
    assert_eq!(grid_of(&drawn)?.levels[1].max_run, None);
    assert_eq!(grid_of(&drawn)?.levels[0].touched_words, [0_u32; 0]);

    drawn.clear();
    add_rect(&mut drawn, square(200, 200, 40)?, extent, 12);
    assert_eq!(
        query(&mut drawn, square(210, 210, 8)?, extent, cell_side(2048)?)?,
        Some(12)
    );
    assert_eq!(grid_of(&drawn)?.levels[0].occupied.as_ptr(), side_64_ptr);
    assert_eq!(
        grid_of(&drawn)?.start_level,
        grid_of(&drawn)?.levels.len() - 1
    );

    drawn.clear();
    add_rect(&mut drawn, square(30, 30, 10)?, extent, 5);
    assert_eq!(
        query(&mut drawn, square(32, 32, 4)?, extent, cell_side(16)?)?,
        Some(5)
    );
    assert_eq!(grid_of(&drawn)?.start_level, 0);
    assert_eq!(grid_of(&drawn)?.levels[0].cell_side, cell_side(16)?);
    assert_eq!(grid_of(&drawn)?.levels[2].cell_side, cell_side(64)?);
    assert_eq!(grid_of(&drawn)?.levels[2].occupied.as_ptr(), side_64_ptr);
    assert_eq!(grid_of(&drawn)?.levels[4].occupied.as_ptr(), side_256_ptr);
    Ok(())
}

#[test]
fn changing_cell_side_without_clearing_preserves_previously_indexed_pieces()
-> Result<(), GridTestFailure> {
    let extent = PixelExtent::new(256, 256)?;
    let mut drawn = DrawnPixels::default();
    let mut expected = Vec::new();

    let first = square(10, 10, 6)?;
    add_rect(&mut drawn, first, extent, 2);
    expected.push((first, 2));
    assert_eq!(
        query(&mut drawn, square(12, 12, 4)?, extent, cell_side(32)?)?,
        Some(2)
    );

    let second = square(12, 12, 6)?;
    add_rect(&mut drawn, second, extent, 5);
    expected.push((second, 5));
    assert_eq!(
        query(&mut drawn, square(11, 11, 2)?, extent, cell_side(128)?)?,
        linear_last_run_over(&expected, square(11, 11, 2)?, extent)
    );

    let third = square(100, 100, 6)?;
    add_rect(&mut drawn, third, extent, 9);
    expected.push((third, 9));
    assert_eq!(
        query(&mut drawn, square(11, 11, 2)?, extent, cell_side(8)?)?,
        linear_last_run_over(&expected, square(11, 11, 2)?, extent)
    );
    assert_eq!(
        query(&mut drawn, square(101, 101, 2)?, extent, cell_side(8)?)?,
        linear_last_run_over(&expected, square(101, 101, 2)?, extent)
    );
    assert_eq!(
        query(&mut drawn, square(11, 11, 2)?, extent, cell_side(64)?)?,
        linear_last_run_over(&expected, square(11, 11, 2)?, extent)
    );

    drawn.clear();
    assert_grid_cleared(&drawn)?;
    assert_eq!(
        query(&mut drawn, square(11, 11, 2)?, extent, cell_side(8)?)?,
        None
    );
    Ok(())
}

#[test]
fn pixel_box_handles_u32_coordinates_beyond_u16_max() {
    let wide = PixelBox::from_range(&PixelRange {
        columns: 70_000..70_012,
        rows: 80_000..80_025,
    });
    assert_eq!(wide.longest_side(), 25);
    assert!(wide.overlaps(PixelBox::from_range(&PixelRange {
        columns: 70_010..70_020,
        rows: 80_020..80_030,
    })));
    assert!(!wide.overlaps(PixelBox::from_range(&PixelRange {
        columns: 70_012..70_020,
        rows: 80_020..80_030,
    })));
}

#[test]
fn word_max_run_tracks_per_word_maximum_prunes_and_resets_after_clear()
-> Result<(), GridTestFailure> {
    let extent = PixelExtent::new(512, 32)?;
    let side = cell_side(2)?;
    let mut drawn = DrawnPixels::default();
    add_rect(&mut drawn, square(0, 0, 2)?, extent, 10);
    add_rect(&mut drawn, square(4, 0, 2)?, extent, 4);
    add_rect(&mut drawn, square(128, 0, 2)?, extent, 30);
    add_rect(&mut drawn, square(132, 0, 2)?, extent, 20);
    add_rect(&mut drawn, square(256, 0, 2)?, extent, 15);

    assert_eq!(
        query(&mut drawn, rect_at(0, 0, 512, 2)?, extent, side)?,
        Some(30)
    );
    let level = &grid_of(&drawn)?.levels[0];
    assert_eq!(level.word_max_run[0], 10);
    assert_eq!(level.word_max_run[1], 30);
    assert_eq!(level.word_max_run[2], 15);

    assert_eq!(
        query_many(
            &mut drawn,
            &[rect_at(0, 0, 128, 2)?],
            extent,
            side,
            RunQueryBounds::between(10, 40)
        )?,
        None
    );
    assert_eq!(
        query_many(
            &mut drawn,
            &[rect_at(0, 0, 256, 2)?],
            extent,
            side,
            RunQueryBounds::between(10, 40)
        )?,
        Some(30)
    );
    assert_eq!(
        query_many(
            &mut drawn,
            &[rect_at(0, 0, 384, 2)?],
            extent,
            side,
            RunQueryBounds::between(29, 40)
        )?,
        Some(30)
    );

    drawn.clear();
    assert_grid_cleared(&drawn)?;
    add_rect(&mut drawn, square(0, 0, 2)?, extent, 1);
    add_rect(&mut drawn, square(128, 0, 2)?, extent, 2);
    assert_eq!(
        query(&mut drawn, rect_at(0, 0, 128, 2)?, extent, side)?,
        Some(1)
    );
    assert_eq!(
        query(&mut drawn, rect_at(128, 0, 128, 2)?, extent, side)?,
        Some(2)
    );
    let level = &grid_of(&drawn)?.levels[0];
    assert_eq!(level.word_max_run[0], 1);
    assert_eq!(level.word_max_run[1], 2);
    assert_eq!(
        query_many(
            &mut drawn,
            &[rect_at(0, 0, 256, 2)?],
            extent,
            side,
            RunQueryBounds::between(2, 40)
        )?,
        None
    );
    Ok(())
}
