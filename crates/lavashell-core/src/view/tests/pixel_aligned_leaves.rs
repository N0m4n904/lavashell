// SPDX-License-Identifier: GPL-3.0-only
use super::*;
use crate::geometry::{Axis, Color};
use crate::image::{Image, ImageFit};
use crate::scene::tree::{
    LeafContent, NamespaceId, NodeKey, PaintVisitor, PlacedGroup, PlacedLeaf,
};
use crate::scene::{Icon, IconPath, Segment};
use crate::ui::IconOptions;
use std::time::Duration;

static BAR: Icon = Icon {
    grid: Size::new(Dp::new(24.0), Dp::new(24.0)),
    paths: &[IconPath {
        start: Point::new(Dp::new(4.0), Dp::new(12.0)),
        segments: &[Segment::Line(Point::new(Dp::new(20.0), Dp::new(12.0)))],
        closed: false,
        stroke: Some(2.0),
    }],
};

#[derive(Debug, PartialEq)]
enum Leaf {
    Commands,
    Image,
}

#[derive(Debug, PartialEq)]
struct Enclosed {
    leaf: Leaf,
    pixel_aligned_at: Option<Point>,
}

#[derive(Default)]
struct Enclosures {
    open: Vec<Option<Point>>,
    leaves: Vec<Enclosed>,
}

impl<'a> PaintVisitor<'a> for Enclosures {
    type Saved = usize;

    fn group(&mut self, group: PlacedGroup) -> usize {
        let depth = self.open.len();
        let translation = group.values.transform.translation;
        self.open
            .push(group.snaps_translation.then_some(translation));
        depth
    }

    fn graft(&mut self, _: NodeKey, _: NamespaceId) -> usize {
        let depth = self.open.len();
        self.open.push(None);
        depth
    }

    fn leaf(&mut self, leaf: PlacedLeaf<'a>) {
        let leaf_kind = match leaf.content {
            LeafContent::Packet(_) => Leaf::Commands,
            LeafContent::Image(_) | LeafContent::Stream(_) => Leaf::Image,
        };
        self.leaves.push(Enclosed {
            leaf: leaf_kind,
            pixel_aligned_at: self.open.last().copied().flatten(),
        });
    }

    fn exit(&mut self, depth: usize) {
        self.open.truncate(depth);
    }
}

#[test]
fn icons_and_images_paint_inside_pixel_aligned_groups_where_they_are_laid_out() -> TestResult {
    let image = Image::encoded(Vec::new(), 40, 40);
    let mut view = View::new(crate::platform::fixture::facts(), move |ui| {
        let card = Modifier::new().background(Color::WHITE).padding(4.5.dp());
        ui.layout(Axis::Vertical, card, |ui| {
            let icon = IconOptions {
                size: Some(17.dp()),
                ..IconOptions::default()
            };
            ui.icon(&BAR, icon, Modifier::new());
            let size = Size::new(20.dp(), 10.dp());
            ui.image(image.clone(), size, ImageFit::Stretch, Modifier::new());
        });
    });
    let mut scene = Scene::default();
    advance(&mut scene, &mut view, WINDOW_SIZE, 0)?;
    let mut enclosures = Enclosures::default();
    let snapshot = scene.snapshot();
    snapshot
        .at(Duration::ZERO)
        .paint_order()
        .walk(&mut enclosures);
    assert_eq!(
        enclosures.leaves,
        [
            Enclosed {
                leaf: Leaf::Commands,
                pixel_aligned_at: None,
            },
            Enclosed {
                leaf: Leaf::Commands,
                pixel_aligned_at: Some(Point::new(4.5.dp(), 4.5.dp())),
            },
            Enclosed {
                leaf: Leaf::Image,
                pixel_aligned_at: Some(Point::new(4.5.dp(), 21.5.dp())),
            },
        ]
    );
    Ok(())
}
