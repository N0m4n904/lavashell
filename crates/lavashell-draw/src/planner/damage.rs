// SPDX-License-Identifier: GPL-3.0-only
use crate::DrawError;
use crate::blur::{BlurEdgeMode, BlurPyramidPlan};
use crate::geometry::{AffineTransform, PixelExtent, PixelRect};
use crate::scene::{CommandKind, DrawnArea, SceneCommands, SceneItem, SceneScope};

#[derive(Clone, Copy, PartialEq, Eq)]
enum ReadTarget {
    Frame,
    IsolatedLayer,
}

struct DestinationReadArea {
    area: PixelRect,
    reach: f64,
    target: ReadTarget,
}

impl DestinationReadArea {
    fn changed_after(
        &self,
        changed: PixelRect,
        extent: PixelExtent,
    ) -> Result<PixelRect, DrawError> {
        let reached = changed.grown_within(self.reach, extent)?;
        Ok((reached.intersect(self.area)).map_or(changed, |written| changed.union(written)))
    }

    fn needed_before(
        &self,
        needed: PixelRect,
        extent: PixelExtent,
    ) -> Result<PixelRect, DrawError> {
        match needed.intersect(self.area) {
            Some(written) => Ok(needed.union(written.grown_within(self.reach, extent)?)),
            None => Ok(needed),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct RedrawnRegion {
    pub(super) damage: PixelRect,
    pub(super) painted: PixelRect,
}

pub(super) fn redrawn_region(
    commands: SceneCommands<'_>,
    requested: PixelRect,
    extent: PixelExtent,
) -> Result<RedrawnRegion, DrawError> {
    let mut reads = Vec::new();
    let frame = ReadScope {
        transform: AffineTransform::IDENTITY,
        bounds: None,
        target: ReadTarget::Frame,
    };
    if commands.reads_destination() {
        collect_destination_reads(commands, frame, extent, &mut reads)?;
    }
    let damage = (reads.iter())
        .try_fold(requested, |changed, read| {
            read.changed_after(changed, extent)
        })?
        .covered_pixels();
    let painted = (reads.iter().rev())
        .filter(|read| read.target == ReadTarget::Frame)
        .try_fold(damage, |needed, read| read.needed_before(needed, extent))?;
    Ok(RedrawnRegion { damage, painted })
}

#[derive(Clone, Copy)]
struct ReadScope {
    transform: AffineTransform,
    bounds: Option<PixelRect>,
    target: ReadTarget,
}

impl ReadScope {
    fn within(self, clip: DrawnArea) -> Option<Self> {
        let bounds = match (self.bounds, clip) {
            (_, DrawnArea::Nothing) => return None,
            (Some(outer), DrawnArea::Within(inner)) => Some(outer.intersect(inner)?),
            (None, DrawnArea::Within(inner)) => Some(inner),
            (outer, DrawnArea::Everywhere) => outer,
        };
        Some(Self { bounds, ..self })
    }

    fn read(
        self,
        drawn: DrawnArea,
        reach: f64,
        extent: PixelExtent,
    ) -> Option<DestinationReadArea> {
        let area = match drawn {
            DrawnArea::Nothing => None,
            DrawnArea::Within(area) => Some(area),
            DrawnArea::Everywhere => Some(PixelRect::from_extent(extent)),
        }?;
        let area = match self.bounds {
            Some(bounds) => area.intersect(bounds)?,
            None => area,
        };
        (reach > 0.0).then_some(DestinationReadArea {
            area,
            reach,
            target: self.target,
        })
    }
}

fn collect_destination_reads(
    commands: SceneCommands<'_>,
    scope: ReadScope,
    extent: PixelExtent,
    reads: &mut Vec<DestinationReadArea>,
) -> Result<(), DrawError> {
    for item in commands.items() {
        match item {
            SceneItem::Primitive(_) | SceneItem::BackdropBlur(_) => {
                if let Some(read) = item.destination_read() {
                    let reach = read.reach_within(extent, scope.transform)?;
                    let drawn = item.drawn_area(scope.transform)?;
                    reads.extend(scope.read(drawn, reach, extent));
                }
            }
            SceneItem::Retained(leaf) => {
                if leaf.needs_damage_walk(scope.transform) {
                    collect_destination_reads(leaf.commands(), scope, extent, reads)?;
                }
            }
            SceneItem::Scoped {
                scope: SceneScope::Discarded,
                ..
            } => {}
            SceneItem::Scoped {
                scope: SceneScope::Timed(_),
                commands,
            } => collect_destination_reads(commands, scope, extent, reads)?,
            SceneItem::Scoped {
                scope: SceneScope::Clip(clip),
                commands,
            } => {
                let clip = (clip.drawn_area(scope.transform))
                    .map_err(DrawError::lowering(CommandKind::Clip))?;
                if let Some(clipped) = scope.within(clip) {
                    collect_destination_reads(commands, clipped, extent, reads)?;
                }
            }
            SceneItem::Scoped {
                scope: SceneScope::Transform(inner),
                commands,
            } => {
                let transform = (scope.transform.concat(*inner))
                    .map_err(DrawError::lowering(CommandKind::Transform))?;
                let moved = ReadScope { transform, ..scope };
                collect_destination_reads(commands, moved, extent, reads)?;
            }
            SceneItem::Scoped {
                scope: SceneScope::Group(group),
                commands,
            } => {
                let layer = ReadScope {
                    target: ReadTarget::IsolatedLayer,
                    ..scope
                };
                let children = if group.is_plain_fade() { scope } else { layer };
                collect_destination_reads(commands, children, extent, reads)?;
                if let Some(sigma) = group.blur {
                    let reach = (BlurPyramidPlan::plan(sigma, BlurEdgeMode::Decal, extent))
                        .map_err(DrawError::lowering(CommandKind::Group))?
                        .reach();
                    let drawn = group.drawn_area(commands, scope.transform)?;
                    reads.extend(layer.read(drawn, reach, extent));
                }
            }
        }
    }
    Ok(())
}
