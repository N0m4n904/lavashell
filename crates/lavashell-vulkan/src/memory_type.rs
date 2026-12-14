// SPDX-License-Identifier: GPL-3.0-only
use crate::Device;
use ash::vk;

#[derive(Clone, Copy, Debug)]
pub(crate) struct MemoryNeeds {
    pub required: vk::MemoryPropertyFlags,
    pub preferred: vk::MemoryPropertyFlags,
}

impl MemoryNeeds {
    pub(crate) const fn preferring_device_local(required: vk::MemoryPropertyFlags) -> Self {
        Self {
            required,
            preferred: vk::MemoryPropertyFlags::DEVICE_LOCAL,
        }
    }
}

const FEATURE_GATED_MEMORY_FLAGS: vk::MemoryPropertyFlags = vk::MemoryPropertyFlags::from_raw(
    vk::MemoryPropertyFlags::PROTECTED.as_raw()
        | vk::MemoryPropertyFlags::DEVICE_COHERENT_AMD.as_raw()
        | vk::MemoryPropertyFlags::DEVICE_UNCACHED_AMD.as_raw()
        | vk::MemoryPropertyFlags::RDMA_CAPABLE_NV.as_raw(),
);

fn memory_types_matching(
    memory_types: &[vk::MemoryType],
    allowed_types: u32,
    needs: MemoryNeeds,
) -> Vec<u32> {
    let disallowed = FEATURE_GATED_MEMORY_FLAGS & !needs.required;
    let preferred_flags = needs.required | needs.preferred;
    let mut preferred = Vec::new();
    let mut fallback = Vec::new();
    for (index, memory_type) in (0_u32..).zip(memory_types) {
        let allowed = allowed_types
            .checked_shr(index)
            .is_some_and(|bits| bits & 1 == 1);
        if !allowed
            || !memory_type.property_flags.contains(needs.required)
            || memory_type.property_flags.intersects(disallowed)
        {
            continue;
        }
        if !needs.preferred.is_empty() && memory_type.property_flags.contains(preferred_flags) {
            preferred.push(index);
        } else {
            fallback.push(index);
        }
    }
    preferred.extend(fallback);
    preferred
}

pub(crate) fn memory_types_for_device(
    device: &Device,
    allowed_types: u32,
    needs: MemoryNeeds,
) -> Vec<u32> {
    let memory = device.physical_device().memory_properties();
    memory_types_matching(memory.memory_types_as_slice(), allowed_types, needs)
}

pub(crate) fn find_memory_type(
    device: &Device,
    allowed_types: u32,
    needs: MemoryNeeds,
) -> Option<u32> {
    memory_types_for_device(device, allowed_types, needs)
        .into_iter()
        .next()
}

pub(crate) fn allocate_from_memory_types<T, E>(
    candidates: &[u32],
    no_memory_type: impl FnOnce() -> E,
    mut allocate: impl FnMut(u32) -> Result<T, E>,
    is_out_of_device_memory: impl Fn(&E) -> bool,
) -> Result<T, E> {
    let mut last_out_of_device_memory = None;
    for &memory_type in candidates {
        match allocate(memory_type) {
            Ok(allocated) => return Ok(allocated),
            Err(failure) if is_out_of_device_memory(&failure) => {
                last_out_of_device_memory = Some(failure);
            }
            Err(failure) => return Err(failure),
        }
    }
    Err(last_out_of_device_memory.unwrap_or_else(no_memory_type))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn memory_type(property_flags: vk::MemoryPropertyFlags) -> vk::MemoryType {
        vk::MemoryType {
            property_flags,
            heap_index: 0,
        }
    }

    #[test]
    fn memory_types_matching_orders_device_local_first_and_excludes_incompatible_types() {
        let host_coherent =
            vk::MemoryPropertyFlags::HOST_VISIBLE | vk::MemoryPropertyFlags::HOST_COHERENT;
        let types = [
            memory_type(host_coherent),
            memory_type(vk::MemoryPropertyFlags::DEVICE_LOCAL),
            memory_type(vk::MemoryPropertyFlags::DEVICE_LOCAL | host_coherent),
            memory_type(vk::MemoryPropertyFlags::HOST_VISIBLE),
            memory_type(vk::MemoryPropertyFlags::DEVICE_LOCAL),
        ];

        assert_eq!(
            memory_types_matching(
                &types,
                0b0_1111,
                MemoryNeeds::preferring_device_local(vk::MemoryPropertyFlags::empty()),
            ),
            vec![1, 2, 0, 3]
        );
        assert_eq!(
            memory_types_matching(
                &types,
                0b1_1111,
                MemoryNeeds::preferring_device_local(host_coherent),
            ),
            vec![2, 0]
        );
        assert_eq!(
            memory_types_matching(
                &types,
                0b1_1111,
                MemoryNeeds {
                    required: host_coherent,
                    preferred: vk::MemoryPropertyFlags::empty(),
                },
            ),
            vec![0, 2]
        );
    }

    #[test]
    fn memory_types_matching_excludes_feature_gated_types_unless_required() {
        let device_local = vk::MemoryPropertyFlags::DEVICE_LOCAL;
        let host_coherent =
            vk::MemoryPropertyFlags::HOST_VISIBLE | vk::MemoryPropertyFlags::HOST_COHERENT;
        let types = [
            memory_type(device_local | vk::MemoryPropertyFlags::DEVICE_COHERENT_AMD),
            memory_type(device_local | vk::MemoryPropertyFlags::DEVICE_UNCACHED_AMD),
            memory_type(device_local | vk::MemoryPropertyFlags::PROTECTED),
            memory_type(device_local | vk::MemoryPropertyFlags::RDMA_CAPABLE_NV),
            memory_type(host_coherent),
            memory_type(device_local),
        ];

        assert_eq!(
            memory_types_matching(
                &types,
                0b11_1111,
                MemoryNeeds::preferring_device_local(vk::MemoryPropertyFlags::empty()),
            ),
            vec![5, 4]
        );
        assert_eq!(
            memory_types_matching(
                &types,
                0b11_1111,
                MemoryNeeds {
                    required: vk::MemoryPropertyFlags::PROTECTED,
                    preferred: vk::MemoryPropertyFlags::DEVICE_LOCAL,
                },
            ),
            vec![2]
        );
    }

    #[test]
    fn allocate_from_memory_types_falls_back_on_out_of_device_memory_only() {
        let host_coherent =
            vk::MemoryPropertyFlags::HOST_VISIBLE | vk::MemoryPropertyFlags::HOST_COHERENT;
        let types = [
            memory_type(host_coherent),
            memory_type(vk::MemoryPropertyFlags::DEVICE_LOCAL),
        ];
        let candidates = memory_types_matching(
            &types,
            0b11,
            MemoryNeeds::preferring_device_local(vk::MemoryPropertyFlags::empty()),
        );
        assert_eq!(candidates, vec![1, 0]);

        let mut tried = Vec::new();
        let fallback = allocate_from_memory_types(
            &candidates,
            || vk::Result::ERROR_UNKNOWN,
            |memory_type| {
                tried.push(memory_type);
                if memory_type == 1 {
                    Err(vk::Result::ERROR_OUT_OF_DEVICE_MEMORY)
                } else {
                    Ok(memory_type)
                }
            },
            |&result| result == vk::Result::ERROR_OUT_OF_DEVICE_MEMORY,
        );
        assert_eq!(fallback, Ok(0));
        assert_eq!(tried, vec![1, 0]);

        let mut stopped = Vec::new();
        let host_oom = allocate_from_memory_types(
            &candidates,
            || vk::Result::ERROR_UNKNOWN,
            |memory_type| {
                stopped.push(memory_type);
                Err::<u32, vk::Result>(vk::Result::ERROR_OUT_OF_HOST_MEMORY)
            },
            |&result| result == vk::Result::ERROR_OUT_OF_DEVICE_MEMORY,
        );
        assert_eq!(host_oom, Err(vk::Result::ERROR_OUT_OF_HOST_MEMORY));
        assert_eq!(stopped, vec![1]);

        let mut exhausted = Vec::new();
        let all_oom = allocate_from_memory_types(
            &candidates,
            || vk::Result::ERROR_UNKNOWN,
            |memory_type| {
                exhausted.push(memory_type);
                Err::<u32, vk::Result>(vk::Result::ERROR_OUT_OF_DEVICE_MEMORY)
            },
            |&result| result == vk::Result::ERROR_OUT_OF_DEVICE_MEMORY,
        );
        assert_eq!(all_oom, Err(vk::Result::ERROR_OUT_OF_DEVICE_MEMORY));
        assert_eq!(exhausted, vec![1, 0]);

        let empty = allocate_from_memory_types(
            &[],
            || vk::Result::ERROR_FEATURE_NOT_PRESENT,
            Ok,
            |&result| result == vk::Result::ERROR_OUT_OF_DEVICE_MEMORY,
        );
        assert_eq!(empty, Err(vk::Result::ERROR_FEATURE_NOT_PRESENT));
    }
}
