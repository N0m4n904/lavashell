// SPDX-License-Identifier: GPL-3.0-only
use super::SetPool;
use crate::error::VulkanDrawError;
use crate::pipelines::SetLayouts;
use crate::test_device::{DeviceTestFailure, open_test_device};
use lavashell_vulkan::DescriptorSet;
use std::sync::Arc;

#[test]
fn reserving_no_sets_creates_no_pool_and_allocates_nothing() -> Result<(), DeviceTestFailure> {
    let device = open_test_device()?;
    let layouts = SetLayouts::new(&device)?;
    let mut pool = SetPool::new(Arc::clone(&layouts.textures));
    let refused = pool.reserve(0)?.allocate().err();
    assert!(pool.pool.is_none());
    assert!(
        matches!(refused, Some(VulkanDrawError::UnreservedDescriptorSet)),
        "{refused:?}"
    );
    Ok(())
}

#[test]
fn a_reservation_allocates_exactly_the_sets_it_reserved_from_a_pool_kept_until_more_are_needed()
-> Result<(), DeviceTestFailure> {
    let device = open_test_device()?;
    let layouts = SetLayouts::new(&device)?;
    let mut pool = SetPool::new(Arc::clone(&layouts.textures));
    let mut reserved = pool.reserve(3)?;
    let mut allocated: Vec<DescriptorSet> = (0..3)
        .map(|_| reserved.allocate())
        .collect::<Result<_, _>>()?;
    let beyond = reserved.allocate().err();
    assert!(
        matches!(beyond, Some(VulkanDrawError::UnreservedDescriptorSet)),
        "{beyond:?}"
    );
    let kept_set = allocated.pop();
    drop(allocated);
    let capacity = |pool: &SetPool| pool.pool.as_ref().map(|sized| sized.capacity.get());
    assert_eq!(capacity(&pool), Some(4));
    assert!(pool.reserve(4)?.unallocated.is_some());
    assert!(pool.reset().is_err());
    assert!(pool.reserve(5)?.unallocated.is_some());
    assert_eq!(capacity(&pool), Some(8));
    pool.reset()?;
    drop(kept_set);
    Ok(())
}
