// SPDX-License-Identifier: GPL-3.0-only
use crate::bridge::{
    TransformMapping, elliptical_rect_contour, polygon_contour, rounded_rect_contour,
    transform_mapping,
};
use crate::surface_cells::{CellExtentError, cell_extent, cell_rect};
use lavashell_core::effects::SourceFilter;
use lavashell_core::geometry::{Rect, Size};
use lavashell_core::scene::tree::{
    GroupScope, LeafContent, NamespaceId, NodeKey, PaintVisitor, PlacedGroup, PlacedLeaf, Presented,
};
use lavashell_core::scene::{Affine, DrawCommand};
use lavashell_core::shape::{Corners, Hollow, Radius, RoundedRect, Shape, UnionMember};
use lavashell_core::units::{Dp, NumberError};
use lavashell_draw::{
    AffineTransform, ClipSide, DrawError, FillRule, FlattenedPath, PathArea, PathContour, PathData,
    cells_inside_areas,
};
use std::rc::Rc;

#[derive(Debug, thiserror::Error)]
pub enum BackdropCellsError {
    #[error("the corner radii of a backdrop or of a clip around it are no numbers")]
    CornerRadii(#[source] NumberError),
    #[error("the outline of a backdrop or of a clip around it could not be traced")]
    Outline(#[source] DrawError),
    #[error("the surface gives no extent of backdrop cells")]
    Extent(#[source] CellExtentError),
}

pub fn backdrop_cells(
    scene: Presented<'_>,
    size: Size,
    within: Option<&PathData>,
) -> Result<Vec<Rect>, BackdropCellsError> {
    let mut search = BackdropSearch {
        scope: SearchScope {
            shown: true,
            clips: 0,
        },
        clips: Vec::new(),
        areas: Ok(Vec::new()),
    };
    scene.paint_order().walk(&mut search);
    let mut areas = search.areas?;
    if areas.is_empty() {
        return Ok(Vec::new());
    }
    if let Some(outline) = within {
        let outline = Rc::new(flatten(outline, AffineTransform::IDENTITY)?);
        areas = (areas.into_iter())
            .map(|area| area.clipped(Rc::clone(&outline), ClipSide::Inside))
            .collect();
    }
    let extent = cell_extent(size).map_err(BackdropCellsError::Extent)?;
    let cells = cells_inside_areas(&areas, extent).map_err(BackdropCellsError::Outline)?;
    Ok(cells.into_iter().map(cell_rect).collect())
}

#[derive(Clone, Copy)]
struct SearchScope {
    shown: bool,
    clips: usize,
}

struct BackdropOutline {
    filled: PathData,
    hole: Option<PathData>,
}

struct BackdropSearch {
    scope: SearchScope,
    clips: Vec<Rc<FlattenedPath>>,
    areas: Result<Vec<PathArea>, BackdropCellsError>,
}

impl BackdropSearch {
    fn unless_failed(&mut self, step: impl FnOnce(&mut Self) -> Result<(), BackdropCellsError>) {
        if self.areas.is_ok()
            && let Err(failure) = step(self)
        {
            self.areas = Err(failure);
        }
    }

    fn enter_scope(&mut self, shown: bool) -> SearchScope {
        let outer = self.scope;
        self.scope = SearchScope {
            shown: outer.shown && shown,
            clips: self.clips.len(),
        };
        outer
    }

    fn leave_scope(&mut self, outer: SearchScope) {
        self.clips.truncate(self.scope.clips);
        self.scope = outer;
    }

    fn push_clip(&mut self, path: &PathData, transform: Affine) -> Result<(), BackdropCellsError> {
        if !self.scope.shown {
            return Ok(());
        }
        match transform_mapping(transform).map_err(BackdropCellsError::Outline)? {
            TransformMapping::Shown(transform) => {
                self.clips.push(Rc::new(flatten(path, transform)?));
            }
            TransformMapping::Collapsed => self.scope.shown = false,
        }
        Ok(())
    }

    fn search_leaf_commands(
        &mut self,
        commands: &[DrawCommand],
        world: Affine,
    ) -> Result<(), BackdropCellsError> {
        let leaf_scope = self.scope;
        let leaf_clips = self.clips.len();
        let mut transform = world;
        let mut saved = Vec::new();
        for command in commands {
            match command {
                DrawCommand::Save => saved.push((self.enter_scope(true), transform)),
                DrawCommand::Restore => {
                    if let Some((outer, outer_transform)) = saved.pop() {
                        self.leave_scope(outer);
                        transform = outer_transform;
                    }
                }
                DrawCommand::Opacity(alpha) => {
                    saved.push((self.enter_scope(*alpha > 0.0), transform));
                }
                DrawCommand::OpacityLayer { alpha, bounds } => {
                    saved.push((self.enter_scope(*alpha > 0.0), transform));
                    self.push_clip(&trace_rectangle(*bounds)?, transform)?;
                }
                DrawCommand::EffectLayer { bounds, filter, .. } => {
                    saved.push((self.enter_scope(true), transform));
                    self.push_clip(&trace_effect_bounds(*bounds, filter.as_ref())?, transform)?;
                }
                DrawCommand::Transform(affine) => transform = transform.then(*affine),
                DrawCommand::Clip { rect, corners } => {
                    self.push_clip(&trace_clip(*rect, *corners)?, transform)?;
                }
                DrawCommand::Backdrop { shape, effect } if self.scope.shown && effect.paints() => {
                    self.add_backdrop(shape, transform)?;
                }
                _ => {}
            }
        }
        self.clips.truncate(leaf_clips);
        self.scope = leaf_scope;
        Ok(())
    }

    fn add_backdrop(&mut self, shape: &Shape, transform: Affine) -> Result<(), BackdropCellsError> {
        let TransformMapping::Shown(transform) =
            transform_mapping(transform).map_err(BackdropCellsError::Outline)?
        else {
            return Ok(());
        };
        let mut areas = Vec::new();
        for BackdropOutline { filled, hole } in outline_backdrop_shape(shape)? {
            let mut area = (PathArea::inside(&filled, transform, FillRule::EvenOdd))
                .map_err(BackdropCellsError::Outline)?;
            if let Some(hole) = hole {
                area = area.clipped(Rc::new(flatten(&hole, transform)?), ClipSide::Outside);
            }
            for clip in &self.clips {
                area = area.clipped(Rc::clone(clip), ClipSide::Inside);
            }
            areas.push(area);
        }
        if let Ok(found) = &mut self.areas {
            found.extend(areas);
        }
        Ok(())
    }
}

impl<'a> PaintVisitor<'a> for BackdropSearch {
    type Saved = SearchScope;

    fn group(&mut self, group: PlacedGroup) -> SearchScope {
        let outer = self.enter_scope(group.values.opacity > 0.0);
        if let Some(clip) = group.values.clip {
            self.unless_failed(|search| search.push_clip(&trace_rounded_rect(clip)?, group.world));
        }
        if let Some(scope) = &group.values.scope {
            self.unless_failed(|search| search.push_clip(&trace_scope(scope)?, group.world));
        }
        outer
    }

    fn graft(&mut self, _: NodeKey, _: NamespaceId) -> SearchScope {
        self.enter_scope(true)
    }

    fn leaf(&mut self, leaf: PlacedLeaf<'a>) {
        let LeafContent::Packet(packet) = leaf.content else {
            return;
        };
        if self.scope.shown && packet.footprint().paints_backdrops {
            self.unless_failed(|search| search.search_leaf_commands(packet.commands(), leaf.world));
        }
    }

    fn exit(&mut self, outer: SearchScope) {
        self.leave_scope(outer);
    }
}

fn flatten(
    path: &PathData,
    transform: AffineTransform,
) -> Result<FlattenedPath, BackdropCellsError> {
    FlattenedPath::new(path, transform, FillRule::EvenOdd).map_err(BackdropCellsError::Outline)
}

fn outline_backdrop_shape(shape: &Shape) -> Result<Vec<BackdropOutline>, BackdropCellsError> {
    match shape {
        Shape::Rounded(rounded) => Ok(vec![outline_filled(trace_rounded_rect(*rounded)?)]),
        Shape::Contour(polygon) => Ok(vec![outline_filled(collect_contour(polygon_contour(
            polygon.points(),
        ))?)]),
        Shape::Hollow(hollow) => Ok(vec![outline_hollow(*hollow)?]),
        Shape::Union(union) => (union.members().iter())
            .map(|member| match member {
                UnionMember::Rounded(rounded) => Ok(outline_filled(trace_rounded_rect(*rounded)?)),
                UnionMember::Contour(polygon) => Ok(outline_filled(collect_contour(
                    polygon_contour(polygon.points()),
                )?)),
                UnionMember::Hollow(hollow) => outline_hollow(*hollow),
            })
            .collect(),
    }
}

const fn outline_filled(filled: PathData) -> BackdropOutline {
    BackdropOutline { filled, hole: None }
}

fn outline_hollow(hollow: Hollow) -> Result<BackdropOutline, BackdropCellsError> {
    Ok(BackdropOutline {
        filled: trace_rounded_rect(hollow.outer())?,
        hole: Some(trace_rounded_rect(hollow.hole())?),
    })
}

fn trace_scope(scope: &GroupScope) -> Result<PathData, BackdropCellsError> {
    match scope {
        GroupScope::Clip { rect, corners } => trace_clip(*rect, *corners),
        GroupScope::Effect { bounds, filter, .. } => trace_effect_bounds(*bounds, filter.as_ref()),
    }
}

fn trace_clip(rect: Rect, corners: Corners<Radius>) -> Result<PathData, BackdropCellsError> {
    let fitted = (corners.drawn_in(rect)).map_err(BackdropCellsError::CornerRadii)?;
    trace_elliptical_rect(rect, fitted)
}

fn trace_effect_bounds(
    bounds: Rect,
    filter: Option<&SourceFilter>,
) -> Result<PathData, BackdropCellsError> {
    let reach = filter.map_or(Dp::ZERO, |filter| filter.outset.get());
    trace_rectangle(bounds.outset(reach))
}

fn trace_rounded_rect(rounded: RoundedRect) -> Result<PathData, BackdropCellsError> {
    let corners = (rounded.fitted_corners()).map_err(BackdropCellsError::CornerRadii)?;
    collect_contour(rounded_rect_contour(rounded.rect, corners))
}

fn trace_rectangle(rect: Rect) -> Result<PathData, BackdropCellsError> {
    collect_contour(rounded_rect_contour(rect, Corners::default()))
}

fn trace_elliptical_rect(
    rect: Rect,
    corners: Corners<Radius>,
) -> Result<PathData, BackdropCellsError> {
    collect_contour(elliptical_rect_contour(rect, corners))
}

fn collect_contour(
    contour: Result<PathContour, DrawError>,
) -> Result<PathData, BackdropCellsError> {
    let contour = contour.map_err(BackdropCellsError::Outline)?;
    Ok(PathData::from_contours(vec![contour]))
}

#[cfg(test)]
mod tests;
