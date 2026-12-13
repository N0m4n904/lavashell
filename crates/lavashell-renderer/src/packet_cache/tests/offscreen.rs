// SPDX-License-Identifier: GPL-3.0-only
use super::super::*;
use super::{fill_packet, node_key, packet_key, split_packet};
use crate::test_error::TestError;
use lavashell_core::geometry::{Color, Rect, Size};
use lavashell_core::image::{Image, ImageFit};
use lavashell_core::scene::DrawCommand;
use lavashell_core::scene::tree::{ImageLeaf, Packet};
use lavashell_core::units::Dp;
use std::sync::Arc;

#[test]
fn scrolled_off_packet_and_inner_commands_hit_under_new_node_keys_and_prune_when_dropped()
-> Result<(), TestError> {
    let plain_commands: Arc<[DrawCommand]> = Arc::from([DrawCommand::Fill {
        shape: Rect::new(Dp::ZERO, Dp::ZERO, Dp::new(12.0), Dp::new(12.0)).into(),
        brush: Color::WHITE.into(),
    }]);
    let split = split_packet(25, Color::WHITE)?;
    let split_commands = Arc::clone(split.commands());
    let split_outer = split
        .outer_rigid_transform()
        .ok_or(TestError::Missing("split outer rigid transform"))?;
    let initial_plain = Packet::new(Arc::clone(&plain_commands))?;
    let plain_leaf = RetainedLeaf::record(|_| {})?;
    let split_leaf = RetainedLeaf::record(|_| {})?;
    let (plain_resident, split_resident) = (
        plain_leaf.resident_id().clone(),
        split_leaf.resident_id().clone(),
    );
    let surface = lavashell_test_fixtures::issued_surface_id(8)?;
    let placement = LeafPlacement { pixels_per_dp: 2.0 };

    let mut cache = PacketCache::new();
    cache.surface(surface).keep(
        node_key(10),
        &packet_key(&initial_plain),
        RecordedScale::PixelsPerDp(2.0),
        plain_leaf,
        Vec::new(),
    );
    cache.surface(surface).keep(
        node_key(11),
        &CacheKey::InnerCommands {
            generation: split.generation(),
            commands: split.commands(),
            outer: split_outer,
        },
        RecordedScale::PixelsPerDp(2.0),
        split_leaf,
        Vec::new(),
    );
    drop(initial_plain);
    drop(split);

    cache.surface(surface).retain_live(|_| false);
    assert!(cache.surfaces.get(&surface).is_some_and(|entries| {
        entries.leaves.is_empty() && entries.offscreen_packets.len() == 2
    }));

    let returning_plain = Packet::new(Arc::clone(&plain_commands))?;
    let returning_split = Packet::new(Arc::clone(&split_commands))?;
    let returning_outer = returning_split
        .outer_rigid_transform()
        .ok_or(TestError::Missing("returning split outer rigid transform"))?;
    let hit_plain = cache
        .surface(surface)
        .leaf(node_key(90), &packet_key(&returning_plain), placement)
        .ok_or(TestError::Missing("returning plain packet"))?;
    let hit_split = cache
        .surface(surface)
        .leaf(
            node_key(91),
            &CacheKey::InnerCommands {
                generation: returning_split.generation(),
                commands: returning_split.commands(),
                outer: returning_outer,
            },
            placement,
        )
        .ok_or(TestError::Missing("returning split packet"))?;
    assert_eq!(hit_plain.resident_id(), &plain_resident);
    assert_eq!(hit_split.resident_id(), &split_resident);
    assert_eq!((cache.stats.cache_misses, cache.stats.cache_hits), (0, 2));

    drop(returning_plain);
    drop(returning_split);
    drop(plain_commands);
    drop(split_commands);
    cache.surface(surface).retain_live(|_| false);
    assert!(
        cache
            .surfaces
            .get(&surface)
            .is_some_and(|entries| entries.offscreen_packets.is_empty())
    );
    Ok(())
}

#[test]
fn offscreen_packet_scale_change_competition_and_overwrite_maintain_distinct_leaves()
-> Result<(), TestError> {
    let commands: Arc<[DrawCommand]> = Arc::from([DrawCommand::Fill {
        shape: Rect::new(Dp::ZERO, Dp::ZERO, Dp::new(10.0), Dp::new(10.0)).into(),
        brush: Color::WHITE.into(),
    }]);
    let surface = lavashell_test_fixtures::issued_surface_id(10)?;
    let mut cache = PacketCache::new();
    let first_leaf = RetainedLeaf::record(|_| {})?;
    let second_leaf = RetainedLeaf::record(|_| {})?;
    let second_resident = second_leaf.resident_id().clone();

    let p1 = Packet::new(Arc::clone(&commands))?;
    let p2 = Packet::new(Arc::clone(&commands))?;
    cache.surface(surface).keep(
        node_key(1),
        &packet_key(&p1),
        RecordedScale::PixelsPerDp(1.0),
        first_leaf,
        Vec::new(),
    );
    cache.surface(surface).retain_live(|_| false);
    cache.surface(surface).keep(
        node_key(2),
        &packet_key(&p2),
        RecordedScale::PixelsPerDp(2.0),
        second_leaf,
        Vec::new(),
    );
    cache.surface(surface).retain_live(|_| false);
    assert!(
        cache
            .surfaces
            .get(&surface)
            .is_some_and(|entries| entries.offscreen_packets.len() == 1)
    );

    let mismatch = Packet::new(Arc::clone(&commands))?;
    assert!(
        cache
            .surface(surface)
            .leaf(
                node_key(3),
                &packet_key(&mismatch),
                LeafPlacement { pixels_per_dp: 1.0 },
            )
            .is_none()
    );
    assert!(
        cache
            .surfaces
            .get(&surface)
            .is_some_and(|entries| entries.offscreen_packets.is_empty())
    );

    let re_stashed = RetainedLeaf::record(|_| {})?;
    let re_stashed_resident = re_stashed.resident_id().clone();
    assert_ne!(re_stashed_resident, second_resident);
    cache.surface(surface).keep(
        node_key(3),
        &packet_key(&mismatch),
        RecordedScale::PixelsPerDp(1.0),
        re_stashed,
        Vec::new(),
    );
    cache.surface(surface).retain_live(|_| false);

    let contender_a = Packet::new(Arc::clone(&commands))?;
    let contender_b = Packet::new(Arc::clone(&commands))?;
    let hit_a = cache
        .surface(surface)
        .leaf(
            node_key(4),
            &packet_key(&contender_a),
            LeafPlacement { pixels_per_dp: 1.0 },
        )
        .ok_or(TestError::Missing("first contender hits stash"))?;
    assert_eq!(hit_a.resident_id(), &re_stashed_resident);
    assert!(
        cache
            .surface(surface)
            .leaf(
                node_key(5),
                &packet_key(&contender_b),
                LeafPlacement { pixels_per_dp: 1.0 },
            )
            .is_none()
    );
    let fresh_b = RetainedLeaf::record(|_| {})?;
    assert_ne!(fresh_b.resident_id(), hit_a.resident_id());
    Ok(())
}

#[test]
fn scrolled_off_image_reuses_matching_geometry_and_evicts_on_scale_change() -> Result<(), TestError>
{
    let image = Image::encoded(Vec::new(), 8, 8);
    let destination = Rect::new(Dp::ZERO, Dp::ZERO, Dp::new(20.0), Dp::new(20.0));
    let viewport = Size::new(Dp::new(100.0), Dp::new(100.0));
    let first_leaf = ImageLeaf::fitted(image.clone(), destination, ImageFit::Stretch, viewport);
    let retained = RetainedLeaf::record(|_| {})?;
    let original_resident = retained.resident_id().clone();
    let surface = lavashell_test_fixtures::issued_surface_id(9)?;
    let mut cache = PacketCache::new();

    cache.surface(surface).keep(
        node_key(20),
        &CacheKey::Image(&first_leaf),
        RecordedScale::PixelsPerDp(1.0),
        retained,
        Vec::new(),
    );
    cache.surface(surface).retain_live(|_| false);

    let resized_leaf = ImageLeaf::fitted(
        image,
        Rect::new(Dp::ZERO, Dp::ZERO, Dp::new(40.0), Dp::new(40.0)),
        ImageFit::Stretch,
        viewport,
    );
    assert!(
        cache
            .surface(surface)
            .leaf(
                node_key(21),
                &CacheKey::Image(&resized_leaf),
                LeafPlacement { pixels_per_dp: 1.0 },
            )
            .is_none()
    );
    assert!(
        cache
            .surfaces
            .get(&surface)
            .is_some_and(|entries| entries.offscreen_images.len() == 1)
    );

    let hit = cache
        .surface(surface)
        .leaf(
            node_key(21),
            &CacheKey::Image(&first_leaf),
            LeafPlacement { pixels_per_dp: 1.0 },
        )
        .ok_or(TestError::Missing("returning offscreen image"))?;
    assert_eq!(hit.resident_id(), &original_resident);

    cache.surface(surface).retain_live(|_| false);
    assert!(
        cache
            .surface(surface)
            .leaf(
                node_key(22),
                &CacheKey::Image(&first_leaf),
                LeafPlacement { pixels_per_dp: 2.0 },
            )
            .is_none()
    );
    assert!(
        cache
            .surfaces
            .get(&surface)
            .is_some_and(|entries| entries.offscreen_images.is_empty())
    );
    Ok(())
}

#[test]
fn offscreen_image_cache_cleans_up_on_forget_surface_clear_and_drop() -> Result<(), TestError> {
    let image = Image::encoded(Vec::new(), 8, 8);
    let destination = Rect::new(Dp::ZERO, Dp::ZERO, Dp::new(20.0), Dp::new(20.0));
    let viewport = Size::new(Dp::new(100.0), Dp::new(100.0));
    let first_leaf = ImageLeaf::fitted(image, destination, ImageFit::Stretch, viewport);
    let surface = lavashell_test_fixtures::issued_surface_id(11)?;
    let mut cache = PacketCache::new();

    cache.surface(surface).keep(
        node_key(22),
        &CacheKey::Image(&first_leaf),
        RecordedScale::Any,
        RetainedLeaf::record(|_| {})?,
        Vec::new(),
    );
    cache.surface(surface).retain_live(|_| false);
    cache.forget_surface(surface);
    assert!(!cache.surfaces.contains_key(&surface));

    cache.surface(surface).keep(
        node_key(23),
        &CacheKey::Image(&first_leaf),
        RecordedScale::Any,
        RetainedLeaf::record(|_| {})?,
        Vec::new(),
    );
    cache.surface(surface).retain_live(|_| false);
    cache.clear();
    assert!(cache.surfaces.is_empty());

    let transient_image = Image::encoded(Vec::new(), 4, 4);
    let transient_leaf = ImageLeaf::fitted(
        transient_image.clone(),
        destination,
        ImageFit::Stretch,
        viewport,
    );
    let sentinel = fill_packet(Color::WHITE)?;
    cache.surface(surface).keep(
        node_key(30),
        &CacheKey::Image(&transient_leaf),
        RecordedScale::Any,
        RetainedLeaf::record(|_| {})?,
        Vec::new(),
    );
    cache.surface(surface).keep(
        node_key(31),
        &packet_key(&sentinel),
        RecordedScale::Any,
        RetainedLeaf::record(|_| {})?,
        Vec::new(),
    );
    cache
        .surface(surface)
        .retain_live(|key| key == node_key(31));
    assert!(
        cache
            .surfaces
            .get(&surface)
            .is_some_and(|entries| entries.offscreen_images.len() == 1)
    );
    drop(transient_leaf);
    drop(transient_image);
    cache.surface(surface).retain_live(|_| false);
    assert!(
        cache
            .surfaces
            .get(&surface)
            .is_some_and(|entries| entries.offscreen_images.is_empty())
    );
    Ok(())
}

#[test]
fn shifted_live_packets_rescue_without_misses_or_resident_aliasing() -> Result<(), TestError> {
    let make = |hex: u32| -> Result<(Arc<[DrawCommand]>, RetainedLeaf), TestError> {
        let commands: Arc<[DrawCommand]> = Arc::from([DrawCommand::Fill {
            shape: Rect::new(Dp::ZERO, Dp::ZERO, Dp::new(10.0), Dp::new(10.0)).into(),
            brush: Color::rgb(hex).into(),
        }]);
        Ok((commands, RetainedLeaf::record(|_| {})?))
    };
    let (a_cmds, a_leaf) = make(0x0011_1111)?;
    let (b_cmds, b_leaf) = make(0x0022_2222)?;
    let (c_cmds, c_leaf) = make(0x0033_3333)?;
    let (a_id, b_id, c_id) = (
        a_leaf.resident_id().clone(),
        b_leaf.resident_id().clone(),
        c_leaf.resident_id().clone(),
    );
    let surface = lavashell_test_fixtures::issued_surface_id(12)?;
    let placement = LeafPlacement { pixels_per_dp: 1.0 };
    let mut cache = PacketCache::new();
    {
        let mut frame = cache.surface(surface);
        for (node, cmds, leaf) in [
            (1, &a_cmds, a_leaf),
            (2, &b_cmds, b_leaf),
            (3, &c_cmds, c_leaf),
        ] {
            let packet = Packet::new(Arc::clone(cmds))?;
            frame.keep(
                node_key(node),
                &packet_key(&packet),
                RecordedScale::Any,
                leaf,
                Vec::new(),
            );
        }
    }

    let (b_shifted, c_shifted) = (
        Packet::new(Arc::clone(&b_cmds))?,
        Packet::new(Arc::clone(&c_cmds))?,
    );
    {
        let mut frame = cache.surface(surface);
        let hit_b = frame
            .leaf(node_key(1), &packet_key(&b_shifted), placement)
            .ok_or(TestError::Missing("shifted b"))?;
        let hit_c = frame
            .leaf(node_key(2), &packet_key(&c_shifted), placement)
            .ok_or(TestError::Missing("shifted c"))?;
        assert_eq!(hit_b.resident_id(), &b_id);
        assert_eq!(hit_c.resident_id(), &c_id);
        frame.retain_live(|key| key == node_key(1) || key == node_key(2));
    }
    assert_eq!((cache.stats.cache_misses, cache.stats.cache_hits), (0, 2));

    let (a_back, b_back, c_back) = (
        Packet::new(Arc::clone(&a_cmds))?,
        Packet::new(Arc::clone(&b_cmds))?,
        Packet::new(Arc::clone(&c_cmds))?,
    );
    {
        let mut frame = cache.surface(surface);
        let hit_a = frame
            .leaf(node_key(1), &packet_key(&a_back), placement)
            .ok_or(TestError::Missing("returned a"))?;
        let hit_b = frame
            .leaf(node_key(2), &packet_key(&b_back), placement)
            .ok_or(TestError::Missing("returned b"))?;
        let hit_c = frame
            .leaf(node_key(3), &packet_key(&c_back), placement)
            .ok_or(TestError::Missing("returned c"))?;
        assert_eq!(hit_a.resident_id(), &a_id);
        assert_eq!(hit_b.resident_id(), &b_id);
        assert_eq!(hit_c.resident_id(), &c_id);
        assert_ne!(hit_a.resident_id(), hit_b.resident_id());
        assert_ne!(hit_b.resident_id(), hit_c.resident_id());
        frame.retain_live(|key| key == node_key(1) || key == node_key(2) || key == node_key(3));
    }
    assert_eq!((cache.stats.cache_misses, cache.stats.cache_hits), (0, 5));

    let duplicate_a = Packet::new(Arc::clone(&a_cmds))?;
    {
        let mut frame = cache.surface(surface);
        let kept_a = frame
            .leaf(node_key(1), &packet_key(&a_back), placement)
            .ok_or(TestError::Missing("live a"))?;
        assert_eq!(kept_a.resident_id(), &a_id);
        assert!(
            frame
                .leaf(node_key(4), &packet_key(&duplicate_a), placement)
                .is_none()
        );
    }
    assert_eq!((cache.stats.cache_misses, cache.stats.cache_hits), (1, 6));
    Ok(())
}
