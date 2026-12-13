// SPDX-License-Identifier: GPL-3.0-only
use super::{GroupId, Painted, PaintedLeaf};
use crate::effects::SourceFilter;
use crate::geometry::Rect;
use crate::scene::tree::{Group, GroupScope, GroupValues};
use crate::scene::{Affine, DrawCommand};
use crate::shape::{Corners, Radius, RoundedRect};
use crate::ui::NodeId;
use crate::units::NonNegativeDp;

#[derive(Default)]
pub(in crate::view) struct Canvas {
    owner: Option<NodeId>,
    top: Level,
    open: Vec<OpenLevel>,
}

#[derive(Default)]
struct Level {
    items: Vec<Painted>,
    leaf: Vec<DrawCommand>,
    leaf_owner: Option<NodeId>,
}

struct OpenLevel {
    kind: LevelKind,
    level: Level,
}

enum LevelKind {
    Scope { owner: Option<NodeId>, scope: Scope },
    Group { id: GroupId, group: Group },
}

pub(in crate::view) struct Scope(GroupValues);

impl Scope {
    pub fn transform(transform: Affine) -> Self {
        Self(GroupValues {
            transform,
            ..GroupValues::default()
        })
    }

    pub fn opacity(opacity: f64) -> Self {
        Self(GroupValues {
            opacity,
            ..GroupValues::default()
        })
    }

    pub fn clip(rect: Rect, corners: Corners<Radius>) -> Self {
        Self(match corners.circular() {
            Some(corners) => GroupValues {
                clip: Some(RoundedRect::new(rect, corners)),
                ..GroupValues::default()
            },
            None => GroupValues {
                scope: Some(GroupScope::Clip { rect, corners }.into()),
                ..GroupValues::default()
            },
        })
    }

    pub fn effect(bounds: Rect, blur: NonNegativeDp, filter: Option<SourceFilter>) -> Self {
        Self(GroupValues {
            scope: Some(
                GroupScope::Effect {
                    bounds,
                    blur,
                    filter,
                }
                .into(),
            ),
            ..GroupValues::default()
        })
    }
}

impl Level {
    fn claim_leaf_owner(&mut self, owner: Option<NodeId>) {
        if self.leaf.is_empty() {
            self.leaf_owner = owner;
        }
    }

    fn nest(&mut self, item: Painted) {
        self.flush();
        self.items.push(item);
    }

    fn flush(&mut self) {
        let owner = self.leaf_owner.take();
        if !self.leaf.is_empty() {
            let commands = std::mem::take(&mut self.leaf).into();
            self.items
                .push(Painted::Leaf(PaintedLeaf::Commands { owner, commands }));
        }
    }

    fn finish(mut self) -> Vec<Painted> {
        self.flush();
        self.items
    }

    fn close(&mut self, kind: LevelKind, inner: Self) {
        match kind {
            LevelKind::Scope {
                owner,
                scope: Scope(values),
            } if inner.items.is_empty() => {
                self.claim_leaf_owner(owner.or(inner.leaf_owner));
                let restores = values.open(&mut self.leaf);
                self.leaf.extend(inner.leaf);
                restores.close(&mut self.leaf);
            }
            LevelKind::Scope {
                owner,
                scope: Scope(values),
            } => {
                self.nest(Painted::Scope {
                    owner,
                    values,
                    items: inner.finish(),
                });
            }
            LevelKind::Group { id, group } => {
                let items = inner.finish().into();
                self.nest(Painted::Group { id, group, items });
            }
        }
    }
}

impl Canvas {
    pub const fn owner(&self) -> Option<NodeId> {
        self.owner
    }

    pub fn set_owner(&mut self, owner: Option<NodeId>) {
        self.owner = owner;
    }

    fn current(&mut self) -> &mut Level {
        match self.open.last_mut() {
            Some(open) => &mut open.level,
            None => &mut self.top,
        }
    }

    pub fn commands(&mut self) -> &mut Vec<DrawCommand> {
        let owner = self.owner;
        let level = self.current();
        level.claim_leaf_owner(owner);
        &mut level.leaf
    }

    pub fn push(&mut self, command: DrawCommand) {
        self.commands().push(command);
    }

    pub fn nest(&mut self, item: Painted) {
        self.current().nest(item);
    }

    pub fn append(&mut self, items: Vec<Painted>) {
        for item in items {
            match item {
                Painted::Leaf(PaintedLeaf::Commands { owner, commands }) => {
                    let current_owner = self.owner;
                    let level = self.current();
                    level.claim_leaf_owner(owner.or(current_owner));
                    level.leaf.extend(commands.iter().cloned());
                }
                item => self.nest(item),
            }
        }
    }

    pub fn open_scope(&mut self, scope: Scope) {
        let owner = self.owner;
        self.open(LevelKind::Scope { owner, scope });
    }

    pub fn open_group(&mut self, id: GroupId, group: Group) {
        self.open(LevelKind::Group { id, group });
    }

    fn open(&mut self, kind: LevelKind) {
        let level = Level::default();
        self.open.push(OpenLevel { kind, level });
    }

    pub fn close(&mut self) {
        if let Some(OpenLevel { kind, level }) = self.open.pop() {
            self.current().close(kind, level);
        }
    }

    pub fn finish(mut self) -> Vec<Painted> {
        while !self.open.is_empty() {
            self.close();
        }
        self.top.finish()
    }
}
