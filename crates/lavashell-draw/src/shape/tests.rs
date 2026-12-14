// SPDX-License-Identifier: GPL-3.0-only
use super::*;
use crate::geometry::{AffineTransform, RoundedRect};
use crate::placement::Placement;
use std::collections::{HashMap, HashSet};

fn sharp_clip(shapes: &mut ShapeArena, edges: [f64; 4]) -> Result<Option<ClipStack>, DrawError> {
    let [min_x, min_y, max_x, max_y] = edges;
    let rect = RoundedRect::sharp(PixelRect::from_edges(min_x, min_y, max_x, max_y)?);
    Ok(shapes.clip_within(
        None,
        RoundedRectShape::new(rect, AffineTransform::IDENTITY)?,
    ))
}

#[test]
fn sharp_clips_at_one_place_in_the_arena_differ_by_their_bounds() -> Result<(), DrawError> {
    let mut shapes = ShapeArena::default();
    let left = sharp_clip(&mut shapes, [0.0, 0.0, 8.0, 8.0])?;
    let right = sharp_clip(&mut shapes, [8.0, 0.0, 16.0, 8.0])?;
    let left_again = sharp_clip(&mut shapes, [0.0, 0.0, 8.0, 8.0])?;
    assert!(left.is_some_and(|clip| shapes.clip_shapes(clip) == Some(&[][..])));
    assert_ne!(left, right);
    assert_eq!(left, left_again);
    let clips: HashMap<_, _> = [(left, "left"), (right, "right")].into_iter().collect();
    assert_eq!(clips.get(&left_again), Some(&"left"));
    assert_eq!(clips.get(&right), Some(&"right"));
    Ok(())
}

#[test]
fn leaves_placed_at_one_offset_under_different_sharp_clips_take_distinct_placements()
-> Result<(), DrawError> {
    let mut shapes = ShapeArena::default();
    let clips = [
        sharp_clip(&mut shapes, [0.0, 0.0, 8.0, 8.0])?,
        sharp_clip(&mut shapes, [8.0, 0.0, 16.0, 8.0])?,
    ];
    let placements: HashSet<_> = (clips.into_iter())
        .map(|clip| Ok(Placement::of_leaf(AffineTransform::IDENTITY, clip)?.0))
        .collect::<Result<_, DrawError>>()?;
    assert_eq!(placements.len(), 2);
    Ok(())
}

#[test]
fn shape_arena_snapshot_matches_identical_shapes_and_clips_at_shifted_indices()
-> Result<(), DrawError> {
    let rounded = RoundedRect::new(
        PixelRect::from_edges(0.0, 0.0, 20.0, 12.0)?,
        crate::geometry::CornerRadii::uniform(4.0)?,
    );
    let shape = RoundedRectShape::new(rounded, AffineTransform::IDENTITY)?;
    let different = RoundedRectShape::new(
        RoundedRect::new(
            PixelRect::from_edges(0.0, 0.0, 24.0, 12.0)?,
            crate::geometry::CornerRadii::uniform(4.0)?,
        ),
        AffineTransform::IDENTITY,
    )?;

    let mut first_arena = ShapeArena::default();
    let filler_a = first_arena.push(different);
    let filler_b = first_arena.push(different);
    assert_ne!(filler_a, filler_b);
    let start_shape = first_arena.shape_count();
    let start_outline = first_arena.outline_clip_count();
    let first_id = first_arena.push(shape);
    let first_clip = first_arena.clip_within(None, shape);
    let snapshot = first_arena
        .snapshot(
            start_shape..first_arena.shape_count(),
            start_outline..first_arena.outline_clip_count(),
        )
        .ok_or(DrawError::MissingShape)?;
    assert!(
        first_arena
            .snapshot(
                start_shape..first_arena.shape_count() + 1,
                start_outline..first_arena.outline_clip_count(),
            )
            .is_none()
    );

    let mut second_arena = ShapeArena::default();
    let second_id = second_arena.push(shape);
    let second_clip = second_arena.clip_within(None, shape);
    let other_id = second_arena.push(different);
    let other_clip = second_arena.clip_within(None, different);

    assert_ne!(first_id, second_id);
    assert_ne!(first_clip, second_clip);
    assert!(snapshot.same_shape(first_id, &second_arena, second_id));
    assert!(!snapshot.same_shape(first_id, &second_arena, other_id));
    assert!(snapshot.same_clip(first_clip, &second_arena, second_clip));
    assert!(!snapshot.same_clip(first_clip, &second_arena, other_clip));
    Ok(())
}
