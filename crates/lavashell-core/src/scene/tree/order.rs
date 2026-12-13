// SPDX-License-Identifier: GPL-3.0-only
use super::slot::GroupValuesRef;
use super::{
    BTreeMap, Content, ContentGeneration, DrawCommand, Group, GroupValues, ImageLeaf, Namespace,
    NamespaceId, Namespaces, NodeKey, Packet, SceneNodeId, SceneTree, StoredKind, StreamLeaf,
};
use crate::scene::Affine;
use std::time::Duration;

pub trait PaintVisitor<'a> {
    type Saved;

    fn group(&mut self, group: PlacedGroup) -> Self::Saved;

    fn graft(&mut self, key: NodeKey, namespace: NamespaceId) -> Self::Saved;

    fn leaf(&mut self, leaf: PlacedLeaf<'a>);

    fn exit(&mut self, saved: Self::Saved);
}

pub(super) struct StoredGroup<'a> {
    pub key: NodeKey,
    pub placed: u64,
    pub values: GroupValuesRef<'a>,
    pub world: Affine,
    pub snaps_translation: bool,
}

pub(super) struct StoredGraft {
    pub key: NodeKey,
    pub placed: u64,
    pub namespace: NamespaceId,
}

pub(super) struct StoredLeaf<'a> {
    pub placed: u64,
    pub leaf: PlacedLeaf<'a>,
}

pub(super) trait StoredVisitor<'a> {
    type Saved;

    fn group(&mut self, group: StoredGroup<'a>) -> Self::Saved;

    fn graft(&mut self, graft: StoredGraft) -> Self::Saved;

    fn leaf(&mut self, leaf: StoredLeaf<'a>);

    fn exit(&mut self, saved: Self::Saved);
}

pub struct PlacedGroup {
    pub key: NodeKey,
    pub values: GroupValues,
    pub world: Affine,
    pub snaps_translation: bool,
}

pub struct PlacedLeaf<'a> {
    pub key: NodeKey,
    pub content: LeafContent<'a>,
    pub world: Affine,
}

#[derive(Clone, Copy)]
pub enum LeafContent<'a> {
    Packet(&'a Packet),
    Image(&'a ImageLeaf),
    Stream(&'a StreamLeaf),
}

impl<'a> LeafContent<'a> {
    #[must_use]
    pub const fn generation(self) -> &'a ContentGeneration {
        match self {
            Self::Packet(packet) => packet.generation(),
            Self::Image(image) => image.generation(),
            Self::Stream(stream) => stream.generation(),
        }
    }

    #[must_use]
    pub fn commands(self) -> &'a [DrawCommand] {
        match self {
            Self::Packet(packet) => packet.commands(),
            Self::Image(_) | Self::Stream(_) => &[],
        }
    }
}

pub struct PaintOrder<'a> {
    namespaces: &'a BTreeMap<NamespaceId, Namespace>,
    now: Duration,
}

struct Level<'a> {
    namespace: NamespaceId,
    nodes: &'a Namespace,
    children: std::slice::Iter<'a, SceneNodeId>,
    world: Affine,
}

enum NodeEntry<'a> {
    Group {
        key: NodeKey,
        placed: u64,
        group: &'a Group,
        children: &'a [SceneNodeId],
        world: Affine,
    },
    Graft {
        key: NodeKey,
        placed: u64,
        namespace: NamespaceId,
        entered: Level<'a>,
    },
    Leaf {
        placed: u64,
        leaf: PlacedLeaf<'a>,
    },
}

struct TreeWalker<'a, S> {
    namespaces: &'a BTreeMap<NamespaceId, Namespace>,
    current: Option<Level<'a>>,
    stack: Vec<(Level<'a>, S)>,
}

impl<'a, S> TreeWalker<'a, S> {
    fn new(namespaces: &'a BTreeMap<NamespaceId, Namespace>) -> Self {
        Self {
            current: namespace_level(namespaces, SceneTree::ROOT, Affine::IDENTITY),
            namespaces,
            stack: Vec::new(),
        }
    }

    fn next_entry(&mut self, mut on_exit: impl FnMut(S)) -> Option<NodeEntry<'a>> {
        loop {
            let level = self.current.as_mut()?;
            let Some(&id) = level.children.next() else {
                let Some((parent, saved)) = self.stack.pop() else {
                    self.current = None;
                    return None;
                };
                on_exit(saved);
                self.current = Some(parent);
                continue;
            };
            let Some(node) = level.nodes.node(id) else {
                continue;
            };
            let key = NodeKey::new(level.namespace, id);
            let placed = node.placed;
            let world = level.world;
            match &node.kind {
                StoredKind::Group { group, children } => {
                    return Some(NodeEntry::Group {
                        key,
                        placed,
                        group,
                        children,
                        world,
                    });
                }
                StoredKind::Leaf(content) => {
                    let content = match content {
                        Content::Packet(packet) => LeafContent::Packet(packet),
                        Content::Image(image) => LeafContent::Image(image),
                        Content::Stream(stream) => LeafContent::Stream(stream),
                        Content::Graft(grafted) => {
                            if let Some(entered) = namespace_level(self.namespaces, *grafted, world)
                            {
                                return Some(NodeEntry::Graft {
                                    key,
                                    placed,
                                    namespace: *grafted,
                                    entered,
                                });
                            }
                            continue;
                        }
                    };
                    return Some(NodeEntry::Leaf {
                        placed,
                        leaf: PlacedLeaf {
                            key,
                            content,
                            world,
                        },
                    });
                }
            }
        }
    }

    fn push_level(&mut self, next: Level<'a>, saved: S, on_exit: impl FnOnce(S)) {
        if next.children.as_slice().is_empty() {
            on_exit(saved);
        } else if let Some(parent) = self.current.replace(next) {
            self.stack.push((parent, saved));
        }
    }

    fn push_children(
        &mut self,
        children: &'a [SceneNodeId],
        world: Affine,
        saved: S,
        on_exit: impl FnOnce(S),
    ) {
        if children.is_empty() {
            on_exit(saved);
        } else if let Some(current) = self.current.as_ref() {
            let next = Level {
                namespace: current.namespace,
                nodes: current.nodes,
                children: children.iter(),
                world,
            };
            self.push_level(next, saved, on_exit);
        }
    }
}

#[derive(Clone, Copy)]
pub struct Presented<'a> {
    pub(super) namespaces: &'a Namespaces,
    pub now: Duration,
}

impl Namespaces {
    pub(super) fn at(&self, now: Duration) -> Presented<'_> {
        Presented {
            namespaces: self,
            now,
        }
    }
}

impl<'a> Presented<'a> {
    #[must_use]
    pub fn paint_order(self) -> PaintOrder<'a> {
        PaintOrder::new(&self.namespaces.0, self.now)
    }

    pub fn leaf_commands(self) -> impl Iterator<Item = &'a DrawCommand> {
        (self.paint_order().leaves()).flat_map(|leaf| leaf.content.commands())
    }
}

impl<'a> PaintOrder<'a> {
    pub(super) const fn new(
        namespaces: &'a BTreeMap<NamespaceId, Namespace>,
        now: Duration,
    ) -> Self {
        Self { namespaces, now }
    }

    pub fn walk<V: PaintVisitor<'a>>(self, visitor: &mut V) {
        struct Adapt<'v, V>(&'v mut V);

        impl<'a, V: PaintVisitor<'a>> StoredVisitor<'a> for Adapt<'_, V> {
            type Saved = V::Saved;

            fn group(&mut self, group: StoredGroup<'a>) -> Self::Saved {
                self.0.group(PlacedGroup {
                    key: group.key,
                    values: group.values.to_owned(),
                    world: group.world,
                    snaps_translation: group.snaps_translation,
                })
            }

            fn graft(&mut self, graft: StoredGraft) -> Self::Saved {
                self.0.graft(graft.key, graft.namespace)
            }

            fn leaf(&mut self, leaf: StoredLeaf<'a>) {
                self.0.leaf(leaf.leaf);
            }

            fn exit(&mut self, saved: Self::Saved) {
                self.0.exit(saved);
            }
        }

        self.walk_stored(&mut Adapt(visitor));
    }

    pub(super) fn walk_stored<V: StoredVisitor<'a>>(self, visitor: &mut V) {
        let mut walker = TreeWalker::new(self.namespaces);
        while let Some(entry) = walker.next_entry(|saved| visitor.exit(saved)) {
            match entry {
                NodeEntry::Group {
                    key,
                    placed,
                    group,
                    children,
                    world,
                } => {
                    let values = group.at_ref(self.now);
                    let world = world.then(values.transform);
                    let saved = visitor.group(StoredGroup {
                        key,
                        placed,
                        values,
                        world,
                        snaps_translation: group.snaps_translation(),
                    });
                    walker.push_children(children, world, saved, |saved| visitor.exit(saved));
                }
                NodeEntry::Graft {
                    key,
                    placed,
                    namespace,
                    entered,
                } => {
                    let saved = visitor.graft(StoredGraft {
                        key,
                        placed,
                        namespace,
                    });
                    walker.push_level(entered, saved, |saved| visitor.exit(saved));
                }
                NodeEntry::Leaf { placed, leaf } => visitor.leaf(StoredLeaf { placed, leaf }),
            }
        }
    }

    pub fn leaves(self) -> impl Iterator<Item = PlacedLeaf<'a>> {
        let mut walker = TreeWalker::new(self.namespaces);
        let now = self.now;
        std::iter::from_fn(move || {
            while let Some(entry) = walker.next_entry(|()| {}) {
                match entry {
                    NodeEntry::Group {
                        group,
                        children,
                        world,
                        ..
                    } => {
                        if !children.is_empty() {
                            let world = world.then(group.transform.at(now));
                            walker.push_children(children, world, (), |()| {});
                        }
                    }
                    NodeEntry::Graft { entered, .. } => {
                        walker.push_level(entered, (), |()| {});
                    }
                    NodeEntry::Leaf { leaf, .. } => return Some(leaf),
                }
            }
            None
        })
    }
}

fn namespace_level(
    namespaces: &BTreeMap<NamespaceId, Namespace>,
    namespace: NamespaceId,
    world: Affine,
) -> Option<Level<'_>> {
    let entered = namespaces.get(&namespace)?;
    Some(Level {
        namespace,
        nodes: entered,
        children: entered.top.iter(),
        world,
    })
}
