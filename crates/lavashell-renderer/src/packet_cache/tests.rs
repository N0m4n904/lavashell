// SPDX-License-Identifier: GPL-3.0-only
mod offscreen;
mod recent;
mod shifted;

use super::*;
use crate::test_error::TestError;
use lavashell_core::geometry::{Color, Point, Rect};
use lavashell_core::scene::tree::{Packet, SceneNodeId, SceneTree};
use lavashell_core::scene::{Affine, DrawCommand};
use lavashell_core::units::{Dp, RadiansExt};
use std::sync::Arc;

pub(super) fn split_packet(degrees: i32, color: Color) -> Result<Packet, TestError> {
    let fill = DrawCommand::Fill {
        shape: Rect::new(Dp::ZERO, Dp::ZERO, Dp::new(8.0), Dp::new(8.0)).into(),
        brush: color.into(),
    };
    let commands: Arc<[DrawCommand]> = Arc::from([
        DrawCommand::Save,
        DrawCommand::Transform(Affine::rotate_about(
            Point::new(Dp::new(4.0), Dp::new(4.0)),
            degrees.deg(),
        )),
        fill,
        DrawCommand::Restore,
    ]);
    Ok(Packet::new(commands)?)
}

pub(super) fn fill_packet(color: Color) -> Result<Packet, TestError> {
    Ok(Packet::new(Arc::from([DrawCommand::Fill {
        shape: Rect::new(Dp::ZERO, Dp::ZERO, Dp::new(8.0), Dp::new(8.0)).into(),
        brush: color.into(),
    }]))?)
}

pub(super) fn node_key(id: u64) -> NodeKey {
    NodeKey::new(SceneTree::ROOT, SceneNodeId(id))
}

pub(super) fn packet_key(packet: &Packet) -> CacheKey<'_> {
    CacheKey::Packet {
        generation: packet.generation(),
        commands: packet.commands(),
    }
}

#[test]
fn recorded_scale_fits_within_rotation_tolerance_and_rejects_real_changes_and_non_finite() {
    for base in [1.0, 1.25, 2.625, 3.0] {
        let recorded = RecordedScale::PixelsPerDp(base);
        assert!(recorded.fits(LeafPlacement {
            pixels_per_dp: base,
        }));
        assert!(recorded.fits(LeafPlacement {
            pixels_per_dp: base + base * (2.0 * f64::EPSILON),
        }));
        assert!(recorded.fits(LeafPlacement {
            pixels_per_dp: base - base * (4.0 * f64::EPSILON),
        }));
        assert!(!recorded.fits(LeafPlacement {
            pixels_per_dp: base + base * (5.0 * f64::EPSILON),
        }));
        assert!(!recorded.fits(LeafPlacement {
            pixels_per_dp: base - base * (5.0 * f64::EPSILON),
        }));
    }
    for invalid in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
        assert!(!RecordedScale::PixelsPerDp(2.0).fits(LeafPlacement {
            pixels_per_dp: invalid,
        }));
        assert!(!RecordedScale::PixelsPerDp(invalid).fits(LeafPlacement { pixels_per_dp: 2.0 }));
        assert!(!RecordedScale::PixelsPerDp(invalid).fits(LeafPlacement {
            pixels_per_dp: invalid,
        }));
        assert!(RecordedScale::Any.fits(LeafPlacement {
            pixels_per_dp: invalid,
        }));
    }
}

#[test]
fn inner_command_hit_replaces_cached_command_buffer() -> Result<(), TestError> {
    let first = split_packet(10, Color::WHITE)?;
    let second = split_packet(40, Color::WHITE)?;
    let first_commands = Arc::clone(first.commands());
    let retained = RetainedLeaf::record(|_| {})?;
    let surface = lavashell_test_fixtures::issued_surface_id(7)?;
    let key = node_key(1);
    let placement = LeafPlacement { pixels_per_dp: 1.0 };
    let mut cache = PacketCache::new();
    let first_outer = first
        .outer_rigid_transform()
        .ok_or(TestError::Missing("first outer rigid transform"))?;
    let second_outer = second
        .outer_rigid_transform()
        .ok_or(TestError::Missing("second outer rigid transform"))?;
    cache.surface(surface).keep(
        key,
        &CacheKey::InnerCommands {
            generation: first.generation(),
            commands: first.commands(),
            outer: first_outer,
        },
        RecordedScale::Any,
        retained,
        Vec::new(),
    );
    drop(first);
    assert_eq!(Arc::strong_count(&first_commands), 2);
    let hit = cache.surface(surface).leaf(
        key,
        &CacheKey::InnerCommands {
            generation: second.generation(),
            commands: second.commands(),
            outer: second_outer,
        },
        placement,
    );
    assert!(hit.is_some());
    assert_eq!(Arc::strong_count(&first_commands), 1);
    Ok(())
}

#[test]
fn inner_command_change_and_key_kind_switches_miss_the_cache() -> Result<(), TestError> {
    let first = split_packet(30, Color::WHITE)?;
    let changed = split_packet(30, Color::rgb(0x0010_2030))?;
    let whole = fill_packet(Color::WHITE)?;
    let first_outer = first
        .outer_rigid_transform()
        .ok_or(TestError::Missing("first outer rigid transform"))?;
    let changed_outer = changed
        .outer_rigid_transform()
        .ok_or(TestError::Missing("changed outer rigid transform"))?;
    let retained = RetainedLeaf::record(|_| {})?;
    let surface = lavashell_test_fixtures::issued_surface_id(7)?;
    let key = node_key(1);
    let placement = LeafPlacement { pixels_per_dp: 1.0 };
    let mut cache = PacketCache::new();

    cache.surface(surface).keep(
        key,
        &CacheKey::InnerCommands {
            generation: first.generation(),
            commands: first.commands(),
            outer: first_outer,
        },
        RecordedScale::Any,
        retained.clone(),
        Vec::new(),
    );
    assert!(
        cache
            .surface(surface)
            .leaf(
                key,
                &CacheKey::InnerCommands {
                    generation: changed.generation(),
                    commands: changed.commands(),
                    outer: changed_outer,
                },
                placement,
            )
            .is_none()
    );
    assert!(
        cache
            .surface(surface)
            .leaf(key, &packet_key(&whole), placement)
            .is_none()
    );

    cache.surface(surface).keep(
        key,
        &packet_key(&whole),
        RecordedScale::Any,
        retained,
        Vec::new(),
    );
    assert!(
        cache
            .surface(surface)
            .leaf(
                key,
                &CacheKey::InnerCommands {
                    generation: first.generation(),
                    commands: first.commands(),
                    outer: first_outer,
                },
                placement,
            )
            .is_none()
    );
    assert_eq!((cache.stats.cache_misses, cache.stats.cache_hits), (3, 0));
    Ok(())
}

#[test]
fn retain_live_keeps_nodes_in_scene_tree_and_evicts_dropped_removed_nodes() -> Result<(), TestError>
{
    let kept_packet = fill_packet(Color::WHITE)?;
    let removed_packet = fill_packet(Color::rgb(0x0010_2030))?;
    let removed_generation = removed_packet.generation().clone();
    let retained = RetainedLeaf::record(|_| {})?;
    let surface = lavashell_test_fixtures::issued_surface_id(7)?;
    let placement = LeafPlacement { pixels_per_dp: 1.0 };
    let mut tree = SceneTree::default();
    let (kept_id, removed_id) = (SceneNodeId(1), SceneNodeId(2));
    let (kept_key, removed_key) = (node_key(1), node_key(2));
    for (index, (id, packet)) in [(kept_id, &kept_packet), (removed_id, &removed_packet)]
        .into_iter()
        .enumerate()
    {
        tree.apply_change(
            SceneTree::ROOT,
            lavashell_core::scene::tree::Change::Insert {
                id,
                parent: None,
                index: u32::try_from(index).unwrap_or(0),
                node: lavashell_core::scene::tree::Node::Leaf(
                    lavashell_core::scene::tree::Content::Packet(packet.clone()),
                ),
            },
        )?;
    }

    let mut cache = PacketCache::new();
    cache.surface(surface).keep(
        kept_key,
        &packet_key(&kept_packet),
        RecordedScale::Any,
        retained.clone(),
        Vec::new(),
    );
    cache.surface(surface).keep(
        removed_key,
        &packet_key(&removed_packet),
        RecordedScale::Any,
        retained,
        Vec::new(),
    );

    tree.apply_change(
        SceneTree::ROOT,
        lavashell_core::scene::tree::Change::Remove { id: removed_id },
    )?;
    drop(removed_packet);
    let snapshot = tree.snapshot();
    let presented = snapshot.at(std::time::Duration::ZERO);
    cache
        .surface(surface)
        .retain_live(|key| presented.contains_node(key));

    assert!(
        cache
            .surface(surface)
            .leaf(kept_key, &packet_key(&kept_packet), placement)
            .is_some()
    );
    let replacement_packet = fill_packet(Color::rgb(0x0010_2030))?;
    assert!(
        cache
            .surface(surface)
            .leaf(
                removed_key,
                &CacheKey::Packet {
                    generation: &removed_generation,
                    commands: replacement_packet.commands(),
                },
                placement,
            )
            .is_none()
    );
    assert!(
        cache
            .surfaces
            .get(&surface)
            .is_some_and(|entries| entries.offscreen_packets.is_empty())
    );
    Ok(())
}

#[test]
fn retain_live_skips_liveness_checks_when_every_leaf_was_seen_and_deduplicates_hits_per_frame()
-> Result<(), TestError> {
    let first_packet = fill_packet(Color::WHITE)?;
    let second_packet = fill_packet(Color::rgb(0x0010_2030))?;
    let retained = RetainedLeaf::record(|_| {})?;
    let surface = lavashell_test_fixtures::issued_surface_id(7)?;
    let (first_key, second_key) = (node_key(1), node_key(2));
    let placement = LeafPlacement { pixels_per_dp: 1.0 };
    let mut cache = PacketCache::new();
    {
        let mut frame = cache.surface(surface);
        frame.keep(
            first_key,
            &packet_key(&first_packet),
            RecordedScale::Any,
            retained.clone(),
            Vec::new(),
        );
        frame.keep(
            second_key,
            &packet_key(&second_packet),
            RecordedScale::Any,
            retained,
            Vec::new(),
        );
    }

    let mut checks = Vec::new();
    {
        let mut frame = cache.surface(surface);
        assert!(
            frame
                .leaf(first_key, &packet_key(&first_packet), placement)
                .is_some()
        );
        assert!(
            frame
                .leaf(first_key, &packet_key(&first_packet), placement)
                .is_some()
        );
        assert!(
            frame
                .leaf(second_key, &packet_key(&second_packet), placement)
                .is_some()
        );
        frame.retain_live(|key| {
            checks.push(key);
            false
        });
    }
    assert_eq!(checks, Vec::new());

    {
        let mut frame = cache.surface(surface);
        assert!(
            frame
                .leaf(first_key, &packet_key(&first_packet), placement)
                .is_some()
        );
        assert!(
            frame
                .leaf(first_key, &packet_key(&first_packet), placement)
                .is_some()
        );
        frame.retain_live(|key| {
            checks.push(key);
            false
        });
    }
    assert_eq!(checks, [second_key]);
    assert_eq!(
        cache
            .surfaces
            .get(&surface)
            .map(|entries| entries.leaves.contains_key(&first_key)),
        Some(true)
    );
    assert_eq!(
        cache
            .surfaces
            .get(&surface)
            .map(|entries| entries.leaves.contains_key(&second_key)),
        Some(false)
    );
    Ok(())
}

#[test]
fn frame_stamp_wrap_resets_stale_stamps_before_eviction() -> Result<(), TestError> {
    let stale_packet = fill_packet(Color::WHITE)?;
    let live_packet = fill_packet(Color::rgb(0x0010_2030))?;
    let retained = RetainedLeaf::record(|_| {})?;
    let surface = lavashell_test_fixtures::issued_surface_id(7)?;
    let (stale_key, live_key) = (node_key(1), node_key(2));
    let placement = LeafPlacement { pixels_per_dp: 1.0 };
    let mut cache = PacketCache::new();
    {
        let mut frame = cache.surface(surface);
        frame.keep(
            stale_key,
            &packet_key(&stale_packet),
            RecordedScale::Any,
            retained.clone(),
            Vec::new(),
        );
        frame.keep(
            live_key,
            &packet_key(&live_packet),
            RecordedScale::Any,
            retained,
            Vec::new(),
        );
    }
    let entries = cache
        .surfaces
        .get_mut(&surface)
        .ok_or(TestError::Missing("surface entries"))?;
    entries.frame = u64::MAX;
    if let Some(stale) = entries.leaves.get_mut(&stale_key) {
        stale.last_seen = 1;
    }
    if let Some(live) = entries.leaves.get_mut(&live_key) {
        live.last_seen = u64::MAX;
    }

    let mut checked = Vec::new();
    {
        let mut frame = cache.surface(surface);
        assert_eq!(frame.frame, 1);
        assert!(
            frame
                .leaf(live_key, &packet_key(&live_packet), placement)
                .is_some()
        );
        frame.retain_live(|key| {
            checked.push(key);
            false
        });
    }
    assert_eq!(checked, [stale_key]);
    let entries = cache
        .surfaces
        .get(&surface)
        .ok_or(TestError::Missing("surface entries"))?;
    assert!(!entries.leaves.contains_key(&stale_key));
    assert_eq!(
        entries.leaves.get(&live_key).map(|leaf| leaf.last_seen),
        Some(1)
    );
    Ok(())
}
