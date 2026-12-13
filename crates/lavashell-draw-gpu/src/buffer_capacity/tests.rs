// SPDX-License-Identifier: GPL-3.0-only
use super::{BufferGrowth, CapacityLimit, HeldBuffer};
use crate::error::GpuDrawError;
use std::num::NonZeroU64;
use std::sync::Arc;

#[derive(Debug, PartialEq, Eq)]
struct MadeBuffer {
    size: u64,
}

const WORD_ALIGNMENT: NonZeroU64 = match NonZeroU64::new(4) {
    Some(four_bytes) => four_bytes,
    None => NonZeroU64::MIN,
};

const fn limit(bytes: u64) -> CapacityLimit {
    CapacityLimit {
        bytes,
        alignment: WORD_ALIGNMENT,
    }
}

fn make() -> impl Fn(NonZeroU64) -> Result<Arc<MadeBuffer>, GpuDrawError> {
    |size| Ok(Arc::new(MadeBuffer { size: size.get() }))
}

fn sizes_after_uses(
    buffer: &mut HeldBuffer<MadeBuffer>,
    limit: Option<CapacityLimit>,
    uses: impl IntoIterator<Item = usize>,
) -> Result<Vec<(u64, BufferGrowth)>, GpuDrawError> {
    uses.into_iter()
        .map(|bytes| {
            let room = buffer.with_room(bytes, limit, make())?;
            Ok((room.buffer.size, room.growth))
        })
        .collect()
}

#[test]
fn a_buffer_grows_to_the_power_of_two_holding_the_requested_bytes() -> Result<(), GpuDrawError> {
    let sizes = sizes_after_uses(
        &mut HeldBuffer::new(16),
        Some(limit(1 << 20)),
        [1000, 1024, 1025],
    )?;
    assert_eq!(
        sizes,
        [
            (1024, BufferGrowth::Replaced),
            (1024, BufferGrowth::Kept),
            (2048, BufferGrowth::Replaced),
        ]
    );
    Ok(())
}

#[test]
fn a_buffer_holds_at_least_one_element() -> Result<(), GpuDrawError> {
    let sizes = sizes_after_uses(&mut HeldBuffer::new(16), Some(limit(1 << 20)), [0])?;
    assert_eq!(sizes, [(16, BufferGrowth::Replaced)]);
    Ok(())
}

#[test]
fn a_buffer_smaller_than_the_binding_alignment_grows_to_a_multiple_of_it()
-> Result<(), GpuDrawError> {
    let sizes = sizes_after_uses(&mut HeldBuffer::new(1), Some(limit(1 << 20)), [1])?;
    assert_eq!(sizes, [(4, BufferGrowth::Replaced)]);
    Ok(())
}

#[test]
fn growth_stops_at_the_limit_rounded_down_to_the_binding_alignment() -> Result<(), GpuDrawError> {
    let sizes = sizes_after_uses(&mut HeldBuffer::new(16), Some(limit(1002)), [600, 1000])?;
    assert_eq!(
        sizes,
        [(1000, BufferGrowth::Replaced), (1000, BufferGrowth::Kept)]
    );
    Ok(())
}

#[test]
fn requested_bytes_beyond_the_aligned_limit_fail_before_any_buffer_is_made() {
    let mut buffer = HeldBuffer::new(16);
    let refused = buffer.with_room(1001, Some(limit(1002)), make());
    assert!(matches!(
        refused,
        Err(GpuDrawError::BufferBeyondLimit {
            requested: 1001,
            limit: 1000,
        })
    ));
    assert!(buffer.current().is_none());
}

#[test]
fn growth_stops_at_the_tightest_of_the_device_bounds() -> Result<(), GpuDrawError> {
    let storage_binding_below_buffer_size =
        CapacityLimit::tightest([1 << 20, 2002], WORD_ALIGNMENT);
    let mut buffer = HeldBuffer::new(16);
    let sizes = sizes_after_uses(&mut buffer, storage_binding_below_buffer_size, [1500, 2000])?;
    assert_eq!(
        sizes,
        [(2000, BufferGrowth::Replaced), (2000, BufferGrowth::Kept)]
    );
    let refused = buffer.with_room(2001, storage_binding_below_buffer_size, make());
    assert!(matches!(
        refused,
        Err(GpuDrawError::BufferBeyondLimit {
            requested: 2001,
            limit: 2000,
        })
    ));
    Ok(())
}

#[test]
fn no_device_bound_leaves_growth_unlimited() {
    assert_eq!(CapacityLimit::tightest([], WORD_ALIGNMENT), None);
}

#[test]
fn a_buffer_without_a_binding_limit_grows_past_any_storage_limit() -> Result<(), GpuDrawError> {
    let sizes = sizes_after_uses(&mut HeldBuffer::new(0), None, [0, 3000])?;
    assert_eq!(
        sizes,
        [(1, BufferGrowth::Replaced), (4096, BufferGrowth::Replaced)]
    );
    Ok(())
}

#[test]
fn a_buffer_keeps_its_size_while_a_quarter_is_used_and_shrinks_with_double_headroom()
-> Result<(), GpuDrawError> {
    let sizes = sizes_after_uses(&mut HeldBuffer::new(0), None, [1000, 256, 255, 257])?;
    assert_eq!(
        sizes,
        [
            (1024, BufferGrowth::Replaced),
            (1024, BufferGrowth::Kept),
            (512, BufferGrowth::Replaced),
            (512, BufferGrowth::Kept),
        ]
    );
    Ok(())
}

#[test]
fn fluctuations_near_a_quarter_capacity_do_not_reallocate_after_shrinking()
-> Result<(), GpuDrawError> {
    let sizes = sizes_after_uses(&mut HeldBuffer::new(0), None, [135_712, 64_368, 72_288])?;
    assert_eq!(
        sizes,
        [
            (262_144, BufferGrowth::Replaced),
            (131_072, BufferGrowth::Replaced),
            (131_072, BufferGrowth::Kept),
        ]
    );
    Ok(())
}

#[test]
fn a_one_shot_spike_shrinks_in_one_step_to_double_the_steady_demand() -> Result<(), GpuDrawError> {
    let sizes = sizes_after_uses(
        &mut HeldBuffer::new(0),
        None,
        [16 << 20, 64 << 10, 64 << 10],
    )?;
    assert_eq!(
        sizes,
        [
            (16 << 20, BufferGrowth::Replaced),
            (128 << 10, BufferGrowth::Replaced),
            (128 << 10, BufferGrowth::Kept),
        ]
    );
    Ok(())
}

#[test]
fn shrinking_from_a_clamped_limit_keeps_double_headroom_below_the_held_size()
-> Result<(), GpuDrawError> {
    let sizes = sizes_after_uses(
        &mut HeldBuffer::new(16),
        Some(limit(1002)),
        [600, 250, 200, 251],
    )?;
    assert_eq!(
        sizes,
        [
            (1000, BufferGrowth::Replaced),
            (1000, BufferGrowth::Kept),
            (512, BufferGrowth::Replaced),
            (512, BufferGrowth::Kept),
        ]
    );
    Ok(())
}

#[test]
fn shrinking_keeps_a_buffer_already_at_its_minimum_or_alignment_floor() -> Result<(), GpuDrawError>
{
    let at_smallest = sizes_after_uses(
        &mut HeldBuffer::new(16),
        Some(limit(1 << 20)),
        [0, 0, 64, 0, 0],
    )?;
    assert_eq!(
        at_smallest,
        [
            (16, BufferGrowth::Replaced),
            (16, BufferGrowth::Kept),
            (64, BufferGrowth::Replaced),
            (16, BufferGrowth::Replaced),
            (16, BufferGrowth::Kept),
        ]
    );

    let at_alignment = sizes_after_uses(
        &mut HeldBuffer::new(0),
        Some(limit(1 << 20)),
        [0, 0, 16, 0, 0],
    )?;
    assert_eq!(
        at_alignment,
        [
            (4, BufferGrowth::Replaced),
            (4, BufferGrowth::Kept),
            (16, BufferGrowth::Replaced),
            (4, BufferGrowth::Replaced),
            (4, BufferGrowth::Kept),
        ]
    );

    let unaligned_zero = sizes_after_uses(&mut HeldBuffer::new(0), None, [16, 0, 0])?;
    assert_eq!(
        unaligned_zero,
        [
            (16, BufferGrowth::Replaced),
            (1, BufferGrowth::Replaced),
            (1, BufferGrowth::Kept),
        ]
    );
    Ok(())
}

#[test]
fn shrinking_under_a_tighter_limit_clamps_double_headroom_without_rejecting_a_valid_request()
-> Result<(), GpuDrawError> {
    let mut buffer = HeldBuffer::new(0);
    let initial = buffer.with_room(10_000, None, make())?;
    assert_eq!(
        (initial.buffer.size, initial.growth),
        (16_384, BufferGrowth::Replaced)
    );
    let shrunk = buffer.with_room(600, Some(limit(1002)), make())?;
    assert_eq!(
        (shrunk.buffer.size, shrunk.growth),
        (1000, BufferGrowth::Replaced)
    );
    Ok(())
}

#[test]
fn a_never_shrinking_buffer_keeps_the_size_of_its_largest_use() -> Result<(), GpuDrawError> {
    let mut buffer = HeldBuffer::new(0).never_shrinking();
    let sizes = sizes_after_uses(&mut buffer, None, [4000, 0, 100, 4097, 1, 255])?;
    assert_eq!(
        sizes,
        [
            (4096, BufferGrowth::Replaced),
            (4096, BufferGrowth::Kept),
            (4096, BufferGrowth::Kept),
            (8192, BufferGrowth::Replaced),
            (8192, BufferGrowth::Kept),
            (8192, BufferGrowth::Kept),
        ]
    );
    Ok(())
}

#[test]
fn reserved_space_carries_only_from_the_buffer_it_replaces() -> Result<(), GpuDrawError> {
    let mut buffer = HeldBuffer::new(0).never_shrinking();
    let first = buffer.reserve(100, None, make())?;
    assert!(first.carried_from.is_none());
    let kept = buffer.reserve(120, None, make())?;
    assert!(kept.carried_from.is_none());
    assert!(Arc::ptr_eq(&first.buffer, &kept.buffer));
    let grown = buffer.reserve(200, None, make())?;
    assert!(
        (grown.carried_from).is_some_and(|carried_from| Arc::ptr_eq(&carried_from, &first.buffer))
    );
    assert_eq!(grown.buffer.size, 256);
    Ok(())
}
