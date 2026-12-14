// SPDX-License-Identifier: GPL-3.0-only
use super::{Allocation, AllocationCandidates, Error, allocate_image_memory};
use ash::vk;

#[test]
fn allocate_image_memory_records_fallback_memory_type_after_out_of_device_memory() {
    let candidates = AllocationCandidates {
        size: 4096,
        memory_types: vec![2, 5],
    };
    let mut tried = Vec::new();
    let result = allocate_image_memory(&candidates, |memory_type| {
        tried.push(memory_type);
        if memory_type == 2 {
            Err(Error::AllocateMemory(
                vk::Result::ERROR_OUT_OF_DEVICE_MEMORY,
            ))
        } else {
            Ok(memory_type)
        }
    });
    assert_eq!(tried, vec![2, 5]);
    assert!(matches!(
        result,
        Ok((
            Allocation {
                size: 4096,
                memory_type: 5,
            },
            5
        ))
    ));
}

#[test]
fn allocate_image_memory_stops_on_non_oom_error_and_reports_empty_candidates() {
    let candidates = AllocationCandidates {
        size: 1024,
        memory_types: vec![2, 5],
    };
    let mut tried = Vec::new();
    let host_oom = allocate_image_memory(&candidates, |memory_type| {
        tried.push(memory_type);
        Err::<u32, Error>(Error::AllocateMemory(vk::Result::ERROR_OUT_OF_HOST_MEMORY))
    });
    assert_eq!(tried, vec![2]);
    assert!(matches!(
        host_oom,
        Err(Error::AllocateMemory(vk::Result::ERROR_OUT_OF_HOST_MEMORY))
    ));

    let empty = AllocationCandidates {
        size: 1024,
        memory_types: Vec::new(),
    };
    let mut called = false;
    let missing = allocate_image_memory(&empty, |memory_type| {
        called = true;
        Ok(memory_type)
    });
    assert!(!called);
    assert!(matches!(missing, Err(Error::NoMemoryType)));
}
