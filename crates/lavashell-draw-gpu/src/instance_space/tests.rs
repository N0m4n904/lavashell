// SPDX-License-Identifier: GPL-3.0-only
use super::InstanceSpace;
use crate::buffer_capacity::{HeldBuffer, ReservedSpace};
use crate::error::GpuDrawError;
use lavashell_test_draw_gpu::StandInSampling;
use std::num::NonZeroU64;
use std::sync::Arc;

#[derive(Debug, PartialEq, Eq)]
struct MadeBuffer {
    size: u64,
}

type HeldInstances = InstanceSpace<StandInSampling, HeldBuffer<MadeBuffer>>;

fn carried_instance_space() -> HeldInstances {
    InstanceSpace::new(HeldBuffer::new(0).never_shrinking())
}

fn reserve(
    space: &mut HeldInstances,
    bytes: usize,
) -> Result<ReservedSpace<MadeBuffer>, GpuDrawError> {
    space
        .drawing_buffer()
        .reserve(bytes, None, |size: NonZeroU64| {
            Ok::<_, GpuDrawError>(Arc::new(MadeBuffer { size: size.get() }))
        })
}

#[test]
fn released_blocks_are_reused_by_the_first_hole_that_fits_and_shrink_the_space_at_its_end() {
    let mut space = InstanceSpace::<StandInSampling, ()>::new(());
    let [first, second, third] = [2, 3, 4].map(|blocks| space.allocate(blocks));
    assert_eq!([first, second, third], [0, 2, 5]);
    space.release(second..second + 3);
    assert_eq!(space.allocate(2), second);
    let after_the_third = space.allocate(2);
    assert_eq!(after_the_third, third + 4);
    space.release(third..third + 4);
    assert_eq!(space.end(), after_the_third + 2);
    space.release(after_the_third..after_the_third + 2);
    assert_eq!(space.end(), second + 2);
}

#[test]
fn committed_frames_of_alternating_demand_keep_the_buffer_reserved_for_the_largest_frame()
-> Result<(), GpuDrawError> {
    let mut space = carried_instance_space();
    let mut buffers = Vec::new();
    for bytes in [4000, 100].repeat(4) {
        space.start_frame();
        let reserved = reserve(&mut space, bytes)?;
        assert!(reserved.carried_from.is_none());
        buffers.push(reserved.buffer);
        space.commit_frame();
    }
    assert!(buffers.iter().all(|buffer| buffer.size == 4096));
    assert!(
        (buffers.iter().zip(buffers.iter().skip(1)))
            .all(|(earlier, later)| Arc::ptr_eq(earlier, later))
    );
    Ok(())
}

#[test]
fn a_frame_that_grew_its_buffer_and_was_never_committed_leaves_the_submitted_buffer_held()
-> Result<(), GpuDrawError> {
    let mut space = carried_instance_space();
    space.start_frame();
    let submitted = reserve(&mut space, 100)?.buffer;
    space.commit_frame();
    space.start_frame();
    let abandoned = reserve(&mut space, 4000)?;
    assert!((abandoned.carried_from).is_some_and(|carried| Arc::ptr_eq(&carried, &submitted)));
    space.start_frame();
    let retried = reserve(&mut space, 100)?;
    assert!(Arc::ptr_eq(&retried.buffer, &submitted));
    assert!(retried.carried_from.is_none());
    Ok(())
}

#[test]
fn preferred_block_picks_the_largest_hole_or_the_end_and_allocate_preferring_uses_or_falls_back() {
    let mut space = InstanceSpace::<StandInSampling, ()>::new(());
    assert_eq!(space.preferred_block(), 0);
    let [first, small_hole, divider, large_hole, tail] =
        [1, 2, 1, 5, 1].map(|blocks| space.allocate(blocks));
    assert_eq!(
        [first, small_hole, divider, large_hole, tail],
        [0, 1, 3, 4, 9]
    );
    assert_eq!(space.preferred_block(), space.end());
    space.release(small_hole..small_hole + 2);
    space.release(large_hole..large_hole + 5);
    assert_eq!(space.preferred_block(), large_hole);
    assert_eq!(space.allocate_preferring(large_hole, 3), large_hole);
    assert_eq!(space.preferred_block(), large_hole + 3);
    assert_eq!(space.allocate_preferring(large_hole + 3, 2), large_hole + 3);
    assert_eq!(space.preferred_block(), small_hole);
    assert_eq!(space.allocate_preferring(small_hole, 3), space.end() - 3);
    assert_eq!(space.allocate_preferring(first, 2), small_hole);
    assert_eq!(space.preferred_block(), space.end());
}

#[test]
fn allocate_preferring_saves_layout_for_rollback_when_a_frame_is_abandoned() {
    let mut space = InstanceSpace::<StandInSampling, ()>::new(());
    space.start_frame();
    let [first, hole, tail] = [1, 4, 1].map(|blocks| space.allocate(blocks));
    assert_eq!([first, hole, tail], [0, 1, 5]);
    space.release(hole..hole + 4);
    space.commit_frame();
    let committed_end = space.end();
    assert_eq!(space.preferred_block(), hole);

    space.start_frame();
    assert_eq!(space.allocate_preferring(hole, 4), hole);
    assert_eq!(space.preferred_block(), committed_end);

    space.start_frame();
    assert_eq!(space.end(), committed_end);
    assert_eq!(space.preferred_block(), hole);
    assert_eq!(space.allocate_preferring(hole, 4), hole);
}
