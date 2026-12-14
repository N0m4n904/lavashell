// SPDX-License-Identifier: GPL-3.0-only
use super::{BackdropBlur, CommandKind, RetainedLeaf, SceneCommands, SceneItem, SceneScope};
use crate::DrawError;
use crate::blur::BlurPyramidPlan;
use crate::geometry::{AffineTransform, PixelExtent};
use crate::program::ReadsDestination;
use lavashell_error_chain::next_step::{NamesNextStep, NextStep};
use std::ops::ControlFlow;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct LeafFlags(u8);

impl LeafFlags {
    const READS_DESTINATION: u8 = 1 << 0;
    const CACHEABLE: u8 = 1 << 1;
    const HAS_TRANSFORMS: u8 = 1 << 2;
    const HAS_CLIPS: u8 = 1 << 3;
    const HAS_UNVALIDATED_SCOPES: u8 = 1 << 4;

    const EMPTY_CACHEABLE: Self = Self(Self::CACHEABLE);

    pub(super) fn of(commands: SceneCommands<'_>) -> Self {
        collect_flags(commands, false)
    }

    const fn has(self, bit: u8) -> bool {
        (self.0 & bit) != 0
    }

    const fn with(self, bit: u8) -> Self {
        Self(self.0 | bit)
    }

    const fn without(self, bit: u8) -> Self {
        Self(self.0 & !bit)
    }

    const fn merge(self, other: Self, inside_unvalidated_group: bool) -> Self {
        let shared = (self.0 | other.0) & !Self::CACHEABLE;
        let cacheable = self.0 & other.0 & Self::CACHEABLE;
        let unvalidated = if inside_unvalidated_group
            && (other.has(Self::HAS_TRANSFORMS) || other.has(Self::HAS_CLIPS))
        {
            Self::HAS_UNVALIDATED_SCOPES
        } else {
            0
        };
        Self(shared | cacheable | unvalidated)
    }
}

fn collect_flags(commands: SceneCommands<'_>, inside_unvalidated_group: bool) -> LeafFlags {
    let mut flags = LeafFlags::EMPTY_CACHEABLE;
    for item in commands.items() {
        match item {
            SceneItem::Primitive(_) => {
                if item.destination_read().is_some() {
                    flags = flags.with(LeafFlags::READS_DESTINATION);
                }
            }
            SceneItem::BackdropBlur(_) => {
                flags = flags
                    .with(LeafFlags::READS_DESTINATION)
                    .without(LeafFlags::CACHEABLE);
            }
            SceneItem::Retained(leaf) => {
                let child = leaf.flags.without(LeafFlags::CACHEABLE);
                flags = flags.merge(child, inside_unvalidated_group);
            }
            SceneItem::Scoped {
                scope: SceneScope::Discarded,
                ..
            } => {
                flags = flags.without(LeafFlags::CACHEABLE);
            }
            SceneItem::Scoped {
                scope: SceneScope::Timed(_),
                commands,
            } => {
                let child =
                    collect_flags(commands, inside_unvalidated_group).without(LeafFlags::CACHEABLE);
                flags = flags.merge(child, inside_unvalidated_group);
            }
            SceneItem::Scoped {
                scope: SceneScope::Clip(_),
                commands,
            } => {
                let child =
                    collect_flags(commands, inside_unvalidated_group).with(LeafFlags::HAS_CLIPS);
                flags = flags.merge(child, inside_unvalidated_group);
            }
            SceneItem::Scoped {
                scope: SceneScope::Transform(_),
                commands,
            } => {
                let child = collect_flags(commands, inside_unvalidated_group)
                    .with(LeafFlags::HAS_TRANSFORMS);
                flags = flags.merge(child, inside_unvalidated_group);
            }
            SceneItem::Scoped {
                scope: SceneScope::Group(group),
                commands,
            } => {
                let unvalidated = inside_unvalidated_group
                    || group.blend.changes_destination_under_transparent_source();
                let mut child = collect_flags(commands, unvalidated).without(LeafFlags::CACHEABLE);
                if group.blur.is_some() {
                    child = child.with(LeafFlags::READS_DESTINATION);
                }
                flags = flags.merge(child, unvalidated);
            }
        }
    }
    flags
}

#[derive(Clone, Copy)]
pub(crate) enum DestinationRead {
    Backdrop(BackdropBlur),
    Program(ReadsDestination),
}

impl DestinationRead {
    pub(crate) fn reach_within(
        self,
        extent: PixelExtent,
        transform: AffineTransform,
    ) -> Result<f64, DrawError> {
        match self {
            Self::Backdrop(blur) => Ok(BlurPyramidPlan::plan(blur.sigma, blur.edge_mode, extent)
                .map_err(DrawError::lowering(CommandKind::BackdropBlur))?
                .reach()),
            Self::Program(reads) => (reads.reach_within(extent, transform))
                .map_err(DrawError::lowering(CommandKind::RunProgram)),
        }
    }
}

impl SceneCommands<'_> {
    pub(crate) fn reads_destination(self) -> bool {
        self.items().any(|item| match item {
            SceneItem::Primitive(_) | SceneItem::BackdropBlur(_) => {
                item.destination_read().is_some()
            }
            SceneItem::Retained(leaf) => leaf.flags.has(LeafFlags::READS_DESTINATION),
            SceneItem::Scoped {
                scope: SceneScope::Discarded,
                ..
            } => false,
            SceneItem::Scoped {
                scope: SceneScope::Group(group),
                commands,
            } => group.blur.is_some() || commands.reads_destination(),
            SceneItem::Scoped {
                scope: SceneScope::Timed(_) | SceneScope::Clip(_) | SceneScope::Transform(_),
                commands,
            } => commands.reads_destination(),
        })
    }

    pub(crate) fn reach_of_destination_reads(
        self,
        extent: PixelExtent,
        transform: AffineTransform,
        skip_scene_errors: bool,
    ) -> Result<f64, DrawError> {
        let mut reach = 0.0;
        let mut add_reach =
            |read: DestinationRead, transform| match read.reach_within(extent, transform) {
                Ok(added) => {
                    reach += added;
                    ControlFlow::Continue(())
                }
                Err(failure)
                    if skip_scene_errors && failure.next_step() == NextStep::ChangeTheScene =>
                {
                    ControlFlow::Continue(())
                }
                Err(failure) => ControlFlow::Break(failure),
            };
        let visited =
            self.visit_destination_reads_with(transform, skip_scene_errors, &mut add_reach);
        match visited {
            ControlFlow::Continue(()) => Ok(reach),
            ControlFlow::Break(failure) => Err(failure),
        }
    }

    pub(super) fn visit_destination_reads<B: From<DrawError>>(
        self,
        transform: AffineTransform,
        visit: &mut impl FnMut(DestinationRead, AffineTransform) -> ControlFlow<B>,
    ) -> ControlFlow<B> {
        self.visit_destination_reads_with(transform, false, visit)
    }

    fn visit_destination_reads_with<B: From<DrawError>>(
        self,
        transform: AffineTransform,
        skip_scene_errors: bool,
        visit: &mut impl FnMut(DestinationRead, AffineTransform) -> ControlFlow<B>,
    ) -> ControlFlow<B> {
        self.items().try_for_each(|item| match item {
            SceneItem::BackdropBlur(..) | SceneItem::Primitive(..) => item
                .destination_read()
                .map_or(ControlFlow::Continue(()), |read| visit(read, transform)),
            SceneItem::Scoped {
                scope: SceneScope::Group(group),
                ..
            } if !group.is_plain_fade() => ControlFlow::Continue(()),
            SceneItem::Scoped {
                scope: SceneScope::Discarded,
                ..
            } => ControlFlow::Continue(()),
            SceneItem::Scoped {
                scope: SceneScope::Transform(inner),
                commands,
            } => match transform.concat(*inner) {
                Ok(inner) => commands.visit_destination_reads_with(inner, skip_scene_errors, visit),
                Err(failure) => {
                    let error = DrawError::lowering(CommandKind::Transform)(failure);
                    if skip_scene_errors && error.next_step() == NextStep::ChangeTheScene {
                        ControlFlow::Continue(())
                    } else {
                        ControlFlow::Break(error.into())
                    }
                }
            },
            SceneItem::Scoped { commands, .. } => {
                commands.visit_destination_reads_with(transform, skip_scene_errors, visit)
            }
            SceneItem::Retained(leaf) => {
                if leaf.needs_destination_read_walk(transform) {
                    leaf.commands().visit_destination_reads_with(
                        transform,
                        skip_scene_errors,
                        visit,
                    )
                } else {
                    ControlFlow::Continue(())
                }
            }
        })
    }
}

impl RetainedLeaf {
    pub(crate) const fn is_cacheable(&self) -> bool {
        self.flags.has(LeafFlags::CACHEABLE)
    }

    pub(crate) fn needs_damage_walk(&self, transform: AffineTransform) -> bool {
        self.flags.has(LeafFlags::READS_DESTINATION)
            || self.flags.has(LeafFlags::HAS_UNVALIDATED_SCOPES)
            || (transform != AffineTransform::IDENTITY
                && (self.flags.has(LeafFlags::HAS_TRANSFORMS)
                    || self.flags.has(LeafFlags::HAS_CLIPS)))
    }

    pub(crate) fn needs_destination_read_walk(&self, transform: AffineTransform) -> bool {
        self.flags.has(LeafFlags::READS_DESTINATION)
            || (transform != AffineTransform::IDENTITY && self.flags.has(LeafFlags::HAS_TRANSFORMS))
    }
}
