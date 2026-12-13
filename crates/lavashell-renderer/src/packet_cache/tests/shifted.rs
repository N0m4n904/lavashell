// SPDX-License-Identifier: GPL-3.0-only
use super::super::*;
use super::{fill_packet, node_key, packet_key, split_packet};
use crate::test_error::TestError;
use lavashell_core::geometry::{Color, Rect, Size};
use lavashell_core::image::{Image, ImageFit};
use lavashell_core::scene::tree::{ImageLeaf, Packet};
use lavashell_core::units::Dp;
use std::sync::Arc;

#[test]
fn shifted_live_images_rescue_matching_geometry_and_reject_resized_geometry()
-> Result<(), TestError> {
    let image_a = Image::encoded(Vec::new(), 8, 8);
    let image_b = Image::encoded(Vec::new(), 8, 8);
    let destination = Rect::new(Dp::ZERO, Dp::ZERO, Dp::new(20.0), Dp::new(20.0));
    let resized_destination = Rect::new(Dp::ZERO, Dp::ZERO, Dp::new(40.0), Dp::new(20.0));
    let viewport = Size::new(Dp::new(100.0), Dp::new(100.0));
    let leaf_a = ImageLeaf::fitted(image_a, destination, ImageFit::Stretch, viewport);
    let leaf_b = ImageLeaf::fitted(image_b.clone(), destination, ImageFit::Stretch, viewport);
    let retained_a = RetainedLeaf::record(|_| {})?;
    let retained_b = RetainedLeaf::record(|_| {})?;
    let b_id = retained_b.resident_id().clone();
    let surface = lavashell_test_fixtures::issued_surface_id(13)?;
    let placement = LeafPlacement { pixels_per_dp: 1.0 };
    let mut cache = PacketCache::new();
    {
        let mut frame = cache.surface(surface);
        frame.keep(
            node_key(1),
            &CacheKey::Image(&leaf_a),
            RecordedScale::Any,
            retained_a,
            Vec::new(),
        );
        frame.keep(
            node_key(2),
            &CacheKey::Image(&leaf_b),
            RecordedScale::Any,
            retained_b,
            Vec::new(),
        );
    }

    let resized_b = ImageLeaf::fitted(
        image_b.clone(),
        resized_destination,
        ImageFit::Stretch,
        viewport,
    );
    {
        let mut frame = cache.surface(surface);
        assert!(
            frame
                .leaf(node_key(1), &CacheKey::Image(&resized_b), placement)
                .is_none()
        );
    }

    let shifted_b = ImageLeaf::fitted(image_b, destination, ImageFit::Stretch, viewport);
    {
        let mut frame = cache.surface(surface);
        let hit = frame
            .leaf(node_key(1), &CacheKey::Image(&shifted_b), placement)
            .ok_or(TestError::Missing("shifted live image"))?;
        assert_eq!(hit.resident_id(), &b_id);
        frame.retain_live(|key| key == node_key(1));
    }
    assert_eq!((cache.stats.cache_misses, cache.stats.cache_hits), (1, 1));
    Ok(())
}

#[test]
fn shifted_live_inner_commands_rescue_matching_slice_and_reject_whole_packet_mismatch()
-> Result<(), TestError> {
    let first = fill_packet(Color::WHITE)?;
    let split = split_packet(20, Color::rgb(0x0011_4488))?;
    let split_commands = Arc::clone(split.commands());
    let split_outer = split
        .outer_rigid_transform()
        .ok_or(TestError::Missing("split outer rigid transform"))?;
    let retained_first = RetainedLeaf::record(|_| {})?;
    let retained_split = RetainedLeaf::record(|_| {})?;
    let split_id = retained_split.resident_id().clone();
    let surface = lavashell_test_fixtures::issued_surface_id(14)?;
    let placement = LeafPlacement { pixels_per_dp: 1.0 };
    let mut cache = PacketCache::new();
    {
        let mut frame = cache.surface(surface);
        frame.keep(
            node_key(1),
            &packet_key(&first),
            RecordedScale::Any,
            retained_first,
            Vec::new(),
        );
        frame.keep(
            node_key(2),
            &CacheKey::InnerCommands {
                generation: split.generation(),
                commands: split.commands(),
                outer: split_outer,
            },
            RecordedScale::Any,
            retained_split,
            Vec::new(),
        );
    }

    let as_whole = Packet::new(Arc::clone(&split_commands))?;
    {
        let mut frame = cache.surface(surface);
        assert!(
            frame
                .leaf(node_key(1), &packet_key(&as_whole), placement)
                .is_none()
        );
    }

    let shifted_split = Packet::new(split_commands)?;
    let shifted_outer = shifted_split
        .outer_rigid_transform()
        .ok_or(TestError::Missing("shifted outer rigid transform"))?;
    {
        let mut frame = cache.surface(surface);
        let hit = frame
            .leaf(
                node_key(1),
                &CacheKey::InnerCommands {
                    generation: shifted_split.generation(),
                    commands: shifted_split.commands(),
                    outer: shifted_outer,
                },
                placement,
            )
            .ok_or(TestError::Missing("shifted live inner commands"))?;
        assert_eq!(hit.resident_id(), &split_id);
        frame.retain_live(|key| key == node_key(1));
    }
    assert_eq!((cache.stats.cache_misses, cache.stats.cache_hits), (1, 1));
    Ok(())
}
