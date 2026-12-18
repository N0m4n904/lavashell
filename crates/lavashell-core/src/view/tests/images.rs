// SPDX-License-Identifier: GPL-3.0-only
use super::*;
use crate::geometry::{Axis, Color, PixelSize};
use crate::image::{Image, ImageFit, StreamId, StreamImage};
use crate::scene::tree::{GroupScope, LeafContent};
use std::time::Duration;

#[derive(Debug, PartialEq)]
enum Painted {
    Commands,
    Image { destination: Rect, frame: Rect },
    Stream { destination: Rect, generation: u64 },
}

fn painted(scene: &Scene) -> Vec<Painted> {
    (scene.snapshot().at(Duration::ZERO).paint_order().leaves())
        .map(|leaf| match leaf.content {
            LeafContent::Packet(_) => Painted::Commands,
            LeafContent::Image(image) => Painted::Image {
                destination: leaf.world.map_rect(image.destination()),
                frame: image.frame(),
            },
            LeafContent::Stream(stream) => Painted::Stream {
                destination: leaf.world.map_rect(stream.destination()),
                generation: stream.image().generation,
            },
        })
        .collect()
}

fn frame_of(generation: u64) -> StreamImage {
    StreamImage {
        stream: StreamId::default(),
        generation,
        size: PixelSize::new(64, 32),
    }
}

#[test]
fn an_image_and_a_stream_paint_as_leaves_of_their_own_where_they_are_laid_out() -> TestResult {
    let image = Image::encoded(Vec::new(), 40, 40);
    let frame = State::new(frame_of(1));
    let shown = frame.clone();
    let mut view = View::new(crate::platform::fixture::facts(), move |ui| {
        let card = Modifier::new().background(Color::WHITE).padding(4.dp());
        ui.layout(Axis::Vertical, card, |ui| {
            let size = Size::new(20.dp(), 10.dp());
            ui.image(image.clone(), size, ImageFit::cover(), Modifier::new());
            ui.stream(shown.get(), size, ImageFit::Stretch, Modifier::new());
        });
    });
    let mut scene = Scene::default();
    advance(&mut scene, &mut view, WINDOW_SIZE, 0)?;
    let image_box = Rect::new(4.dp(), 4.dp(), 20.dp(), 10.dp());
    let stream_box = Rect::new(4.dp(), 14.dp(), 20.dp(), 10.dp());
    let leaves = |generation| {
        [
            Painted::Commands,
            Painted::Image {
                destination: image_box,
                frame: Rect::new(0.dp(), (-5).dp(), 20.dp(), 20.dp()),
            },
            Painted::Stream {
                destination: stream_box,
                generation,
            },
        ]
    };
    assert_eq!(painted(&scene), leaves(1));
    frame.set(frame_of(2));
    advance(&mut scene, &mut view, WINDOW_SIZE, 16)?;
    assert_eq!(painted(&scene), leaves(2));
    Ok(())
}

#[test]
fn an_image_inside_a_blur_paints_inside_a_group_scoped_by_the_blur() -> TestResult {
    let image = Image::encoded(Vec::new(), 40, 40);
    let mut view = View::new(crate::platform::fixture::facts(), move |ui| {
        let size = Size::new(40.dp(), 20.dp());
        let blurred = Modifier::new().blur(2.dp());
        ui.layout(Axis::Vertical, blurred, |ui| {
            ui.image(image.clone(), size, ImageFit::Stretch, Modifier::new());
        });
    });
    let mut scene = Scene::default();
    advance(&mut scene, &mut view, WINDOW_SIZE, 0)?;
    let scopes = (scene.groups().into_iter())
        .filter_map(|group| group.scope)
        .collect::<Vec<_>>();
    assert!(
        matches!(&scopes[..], [scope] if matches!(**scope, GroupScope::Effect { .. })),
        "{scopes:?}"
    );
    let image_box = Rect::new(0.dp(), 0.dp(), 40.dp(), 20.dp());
    assert_eq!(
        painted(&scene),
        [Painted::Image {
            destination: image_box,
            frame: Rect::from_size(image_box.size()),
        }]
    );
    Ok(())
}
