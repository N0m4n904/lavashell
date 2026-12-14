// SPDX-License-Identifier: GPL-3.0-only
use super::super::*;
use super::{fill_packet, node_key, packet_key, split_packet};
use crate::test_error::TestError;
use lavashell_core::geometry::Color;

#[test]
fn dropped_evicted_packets_rescue_newly_built_equal_commands_and_evict_after_unused_frame()
-> Result<(), TestError> {
    let first_plain = fill_packet(Color::rgb(0x0033_6699))?;
    let first_split = split_packet(15, Color::rgb(0x0044_77aa))?;
    let first_split_outer = first_split
        .outer_rigid_transform()
        .ok_or(TestError::Missing("first split outer transform"))?;
    let plain_leaf = RetainedLeaf::record(|_| {})?;
    let split_leaf = RetainedLeaf::record(|_| {})?;
    let (plain_resident, split_resident) = (
        plain_leaf.resident_id().clone(),
        split_leaf.resident_id().clone(),
    );
    let surface = lavashell_test_fixtures::issued_surface_id(15)?;
    let placement = LeafPlacement { pixels_per_dp: 2.0 };
    let mut cache = PacketCache::new();

    {
        let mut frame = cache.surface(surface);
        frame.keep(
            node_key(1),
            &packet_key(&first_plain),
            RecordedScale::PixelsPerDp(2.0),
            plain_leaf,
            Vec::new(),
        );
        frame.keep(
            node_key(2),
            &CacheKey::InnerCommands {
                generation: first_split.generation(),
                commands: first_split.commands(),
                outer: first_split_outer,
            },
            RecordedScale::PixelsPerDp(2.0),
            split_leaf,
            Vec::new(),
        );
    }
    drop(first_plain);
    drop(first_split);
    cache.surface(surface).retain_live(|_| false);

    let rebuilt_plain = fill_packet(Color::rgb(0x0033_6699))?;
    let rebuilt_split = split_packet(75, Color::rgb(0x0044_77aa))?;
    let rebuilt_outer = rebuilt_split
        .outer_rigid_transform()
        .ok_or(TestError::Missing("rebuilt split outer transform"))?;
    {
        let mut frame = cache.surface(surface);
        let hit_plain = frame
            .leaf(node_key(10), &packet_key(&rebuilt_plain), placement)
            .ok_or(TestError::Missing("rescued plain packet"))?;
        let hit_split = frame
            .leaf(
                node_key(20),
                &CacheKey::InnerCommands {
                    generation: rebuilt_split.generation(),
                    commands: rebuilt_split.commands(),
                    outer: rebuilt_outer,
                },
                placement,
            )
            .ok_or(TestError::Missing("rescued split packet"))?;
        assert_eq!(hit_plain.resident_id(), &plain_resident);
        assert_eq!(hit_split.resident_id(), &split_resident);
    }
    assert_eq!((cache.stats.cache_misses, cache.stats.cache_hits), (0, 2));

    drop(rebuilt_plain);
    drop(rebuilt_split);
    cache.surface(surface).retain_live(|_| false);
    cache.surface(surface).retain_live(|_| true);
    let late_plain = fill_packet(Color::rgb(0x0033_6699))?;
    assert!(
        cache
            .surface(surface)
            .leaf(node_key(30), &packet_key(&late_plain), placement)
            .is_none()
    );
    Ok(())
}

#[test]
fn same_node_plain_packet_with_new_equal_commands_refreshes_in_place() -> Result<(), TestError> {
    let first = fill_packet(Color::rgb(0x0055_88bb))?;
    let rebuilt = fill_packet(Color::rgb(0x0055_88bb))?;
    let different = fill_packet(Color::rgb(0x0066_99cc))?;
    let retained = RetainedLeaf::record(|_| {})?;
    let resident = retained.resident_id().clone();
    let surface = lavashell_test_fixtures::issued_surface_id(16)?;
    let key = node_key(1);
    let placement = LeafPlacement { pixels_per_dp: 1.0 };
    let mut cache = PacketCache::new();

    cache.surface(surface).keep(
        key,
        &packet_key(&first),
        RecordedScale::Any,
        retained,
        Vec::new(),
    );
    let hit = cache
        .surface(surface)
        .leaf(key, &packet_key(&rebuilt), placement)
        .ok_or(TestError::Missing("refreshed plain packet"))?;
    assert_eq!(hit.resident_id(), &resident);
    assert!(
        cache
            .surface(surface)
            .leaf(key, &packet_key(&different), placement)
            .is_none()
    );
    assert_eq!((cache.stats.cache_misses, cache.stats.cache_hits), (1, 1));
    Ok(())
}
