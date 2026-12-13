// SPDX-License-Identifier: GPL-3.0-only
use crate::DrawError;
use crate::blend::BlendMode;
use crate::blur::{BlurEdgeMode, BlurPlanCache, BlurPyramidPlan};
use crate::color::WorkingColor;
use crate::geometry::{AffineTransform, PixelExtent, PixelRect};
use crate::paint::Brush;
use crate::placement::Placement;
use crate::primitive::{LoweringScope, PathCache, PrimitiveOp};
use crate::program::ErasedProgramCall;
use crate::scalar::UnitInterval;
use crate::scene::{
    BackdropBlur, CommandKind, DrawnArea, FrameSceneRef, Group, GroupLayer, LeafId,
    PrimitiveCommand, ResidentLeafId, RetainedLeaf, SceneCommands, SceneItem, SceneScope,
};
use crate::shape::{ClipStack, RoundedRectShape, ShapeArena, ShapeId};
use crate::timing::TimingLabel;
use lavashell_ids::UniqueId;
use std::ops::Range;

mod backdrop_batch;
mod batches;
mod damage;
mod discarded;
mod leaf_cache;

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct WorkingTargetId(usize);

impl WorkingTargetId {
    pub const ROOT: Self = Self(0);

    #[must_use]
    pub const fn slot(self) -> usize {
        self.0
    }

    const fn nested(self) -> Self {
        Self(self.0 + 1)
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct PlannedBatch {
    blend: BlendMode,
    bounds: PixelRect,
    ops: Range<usize>,
}

impl PlannedBatch {
    #[must_use]
    pub const fn blend(&self) -> BlendMode {
        self.blend
    }

    #[must_use]
    pub const fn bounds(&self) -> PixelRect {
        self.bounds
    }

    #[must_use]
    pub fn ops(&self) -> Range<usize> {
        self.ops.clone()
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct EnclosingGroup {
    opacity: UnitInterval,
    blend: BlendMode,
    layer: GroupLayer,
}

impl EnclosingGroup {
    const REPLACING_BELOW: Self = Self {
        opacity: UnitInterval::ONE,
        blend: BlendMode::Src,
        layer: GroupLayer::Isolated,
    };

    #[must_use]
    pub fn of(group: &Group, children: SceneCommands<'_>) -> Self {
        Self {
            opacity: group.opacity,
            blend: group.blend,
            layer: group.layer(children),
        }
    }

    #[must_use]
    pub const fn opacity(self) -> UnitInterval {
        self.opacity
    }

    #[must_use]
    pub const fn blend(self) -> BlendMode {
        self.blend
    }

    #[must_use]
    pub const fn layer(self) -> GroupLayer {
        self.layer
    }

    const fn start_over(self, below: WorkingTargetId) -> TargetStart {
        match self.layer {
            GroupLayer::Isolated => TargetStart::Clear(WorkingColor::TRANSPARENT),
            GroupLayer::StartsFromBelow => TargetStart::CopyOf(below),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct OpenedGroup {
    group: EnclosingGroup,
    below: WorkingTargetId,
}

impl OpenedGroup {
    #[must_use]
    pub const fn group(self) -> EnclosingGroup {
        self.group
    }

    #[must_use]
    pub const fn below(self) -> WorkingTargetId {
        self.below
    }

    pub fn fades_read_through(enclosing: &[Self]) -> impl Iterator<Item = Self> + '_ {
        (enclosing.iter().rev().copied())
            .take_while(|opened| opened.group.layer == GroupLayer::StartsFromBelow)
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum TargetStart {
    FrameClear(WorkingColor),
    Clear(WorkingColor),
    CopyOf(WorkingTargetId),
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct LoweringIdentity(UniqueId);

impl LoweringIdentity {
    pub(super) fn new() -> Self {
        Self(UniqueId::new())
    }
}

#[derive(Clone, Debug)]
pub struct PlannedLeaf {
    id: LeafId,
    resident_id: ResidentLeafId,
    lowering: Option<LoweringIdentity>,
    ops: Range<usize>,
    placement: Placement,
    shapes: Range<usize>,
    outline_clips: Range<usize>,
}

impl PartialEq for PlannedLeaf {
    fn eq(&self, other: &Self) -> bool {
        let Self {
            id,
            resident_id,
            lowering: _lowering_ignored_for_plan_eq,
            ops,
            placement,
            shapes,
            outline_clips,
        } = self;
        *id == other.id
            && *resident_id == other.resident_id
            && *ops == other.ops
            && *placement == other.placement
            && *shapes == other.shapes
            && *outline_clips == other.outline_clips
    }
}

impl PlannedLeaf {
    #[must_use]
    pub const fn id(&self) -> &LeafId {
        &self.id
    }

    #[must_use]
    pub const fn resident_id(&self) -> &ResidentLeafId {
        &self.resident_id
    }

    #[must_use]
    pub const fn lowering(&self) -> Option<&LoweringIdentity> {
        self.lowering.as_ref()
    }

    #[must_use]
    pub fn ops(&self) -> Range<usize> {
        self.ops.clone()
    }

    #[must_use]
    pub const fn placement(&self) -> Placement {
        self.placement
    }

    #[must_use]
    pub fn shapes(&self) -> Range<usize> {
        self.shapes.clone()
    }

    #[must_use]
    pub fn outline_clips(&self) -> Range<usize> {
        self.outline_clips.clone()
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct GeometryPass {
    target: WorkingTargetId,
    enclosing: Vec<OpenedGroup>,
    timed: Vec<TimingLabel>,
    start: Option<TargetStart>,
    scissor: PixelRect,
    batches: Range<usize>,
}

impl GeometryPass {
    #[must_use]
    pub const fn target(&self) -> WorkingTargetId {
        self.target
    }

    #[must_use]
    pub fn enclosing_groups(&self) -> &[OpenedGroup] {
        &self.enclosing
    }

    #[must_use]
    pub const fn start(&self) -> Option<TargetStart> {
        self.start
    }

    #[must_use]
    pub const fn scissor(&self) -> PixelRect {
        self.scissor
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct BackdropBlurPass {
    target: WorkingTargetId,
    enclosing: Vec<OpenedGroup>,
    timed: Vec<TimingLabel>,
    region: ShapeId,
    plan: BlurPyramidPlan,
    tint: Option<WorkingColor>,
    clip: Option<ClipStack>,
    placement: Placement,
    written: PixelRect,
}

impl BackdropBlurPass {
    #[must_use]
    pub const fn target(&self) -> WorkingTargetId {
        self.target
    }

    #[must_use]
    pub fn enclosing_groups(&self) -> &[OpenedGroup] {
        &self.enclosing
    }

    #[must_use]
    pub const fn region(&self) -> ShapeId {
        self.region
    }

    #[must_use]
    pub const fn plan(&self) -> BlurPyramidPlan {
        self.plan
    }

    #[must_use]
    pub const fn tint(&self) -> Option<WorkingColor> {
        self.tint
    }

    #[must_use]
    pub const fn clip(&self) -> Option<ClipStack> {
        self.clip
    }

    #[must_use]
    pub const fn placement(&self) -> Placement {
        self.placement
    }

    #[must_use]
    pub const fn written(&self) -> PixelRect {
        self.written
    }

    fn read_area(&self, extent: PixelExtent) -> Result<PixelRect, DrawError> {
        self.written.grown_within(self.plan.reach(), extent)
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct CompositePass {
    timed: Vec<TimingLabel>,
    source: WorkingTargetId,
    destination: WorkingTargetId,
    group: EnclosingGroup,
    blur: Option<BlurPyramidPlan>,
    program: Option<ErasedProgramCall>,
    clip: Option<ClipStack>,
    placement: Placement,
    bounds: PixelRect,
}

impl CompositePass {
    #[must_use]
    pub const fn source(&self) -> WorkingTargetId {
        self.source
    }

    #[must_use]
    pub const fn destination(&self) -> WorkingTargetId {
        self.destination
    }

    #[must_use]
    pub const fn group(&self) -> EnclosingGroup {
        self.group
    }

    #[must_use]
    pub const fn blur(&self) -> Option<BlurPyramidPlan> {
        self.blur
    }

    #[must_use]
    pub const fn program(&self) -> Option<&ErasedProgramCall> {
        self.program.as_ref()
    }

    #[must_use]
    pub const fn clip(&self) -> Option<ClipStack> {
        self.clip
    }

    #[must_use]
    pub const fn placement(&self) -> Placement {
        self.placement
    }

    #[must_use]
    pub const fn bounds(&self) -> PixelRect {
        self.bounds
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum PassKind {
    Geometry(GeometryPass),
    BackdropBlur(BackdropBlurPass),
    CompositeTarget(CompositePass),
}

impl PassKind {
    #[must_use]
    pub fn timing_labels(&self) -> &[TimingLabel] {
        match self {
            Self::Geometry(pass) => &pass.timed,
            Self::BackdropBlur(pass) => &pass.timed,
            Self::CompositeTarget(pass) => &pass.timed,
        }
    }

    const fn deepest_target(&self) -> WorkingTargetId {
        match self {
            Self::Geometry(pass) => pass.target,
            Self::BackdropBlur(pass) => pass.target,
            Self::CompositeTarget(pass) => pass.source,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PlannerMetrics {
    pub pass_count: usize,
    pub batch_count: usize,
    pub primitive_count: usize,
    pub culled_count: usize,
    pub folded_groups: usize,
    pub offscreen_targets: usize,
}

#[derive(Clone, Debug, PartialEq)]
pub struct ExecutionPlan {
    extent: PixelExtent,
    scissor: Option<PixelRect>,
    passes: Vec<PassKind>,
    batches: Vec<PlannedBatch>,
    ops: Vec<PrimitiveOp>,
    leaves: Vec<PlannedLeaf>,
    shapes: ShapeArena,
    culled_count: usize,
    folded_groups: usize,
}

impl ExecutionPlan {
    #[must_use]
    pub fn empty(extent: PixelExtent) -> Self {
        Self {
            extent,
            scissor: None,
            passes: Vec::new(),
            batches: Vec::new(),
            ops: Vec::new(),
            leaves: Vec::new(),
            shapes: ShapeArena::default(),
            culled_count: 0,
            folded_groups: 0,
        }
    }

    fn clear(&mut self, extent: PixelExtent) {
        self.extent = extent;
        self.scissor = None;
        self.passes.clear();
        self.batches.clear();
        self.ops.clear();
        self.leaves.clear();
        self.shapes.clear();
        self.culled_count = 0;
        self.folded_groups = 0;
    }

    #[must_use]
    pub const fn extent(&self) -> PixelExtent {
        self.extent
    }

    #[must_use]
    pub const fn scissor(&self) -> Option<PixelRect> {
        self.scissor
    }

    #[must_use]
    pub fn passes(&self) -> &[PassKind] {
        &self.passes
    }

    #[must_use]
    pub fn batches_of(&self, pass: &GeometryPass) -> &[PlannedBatch] {
        &self.batches[pass.batches.clone()]
    }

    #[must_use]
    pub fn ops_of(&self, batch: &PlannedBatch) -> &[PrimitiveOp] {
        &self.ops[batch.ops.clone()]
    }

    #[must_use]
    pub fn ops(&self) -> &[PrimitiveOp] {
        &self.ops
    }

    #[must_use]
    pub fn leaves(&self) -> &[PlannedLeaf] {
        &self.leaves
    }

    #[must_use]
    pub const fn shapes(&self) -> &ShapeArena {
        &self.shapes
    }

    #[must_use]
    pub fn offscreen_target_count(&self) -> usize {
        (self.passes.iter())
            .map(|pass| pass.deepest_target().slot())
            .max()
            .unwrap_or(0)
    }

    pub fn check_target_extent(&self, target: PixelExtent) -> Result<(), DrawError> {
        self.extent.require_target(target)
    }

    #[must_use]
    pub fn metrics(&self) -> PlannerMetrics {
        PlannerMetrics {
            pass_count: self.passes.len(),
            batch_count: self.batches.len(),
            primitive_count: self.ops.len(),
            culled_count: self.culled_count,
            folded_groups: self.folded_groups,
            offscreen_targets: self.offscreen_target_count(),
        }
    }
}

#[derive(Debug, Default)]
pub struct FramePlanner {
    scratch: PlanningScratch,
    paths: PathCache,
}

impl FramePlanner {
    pub fn plan(&mut self, scene: FrameSceneRef<'_>) -> Result<ExecutionPlan, DrawError> {
        let mut plan = ExecutionPlan::empty(scene.extent());
        self.plan_into(scene, &mut plan)?;
        Ok(plan)
    }

    pub fn plan_into(
        &mut self,
        scene: FrameSceneRef<'_>,
        out: &mut ExecutionPlan,
    ) -> Result<(), DrawError> {
        self.scratch.plan_into(scene, &mut self.paths, out)
    }
}

#[derive(Debug, Default)]
pub struct PlanningScratch {
    lowered_children: Vec<PrimitiveOp>,
    child_pixels: Vec<PixelRect>,
    blurs: BlurPlanCache,
    leaves: leaf_cache::LeafLoweringCache,
}

impl PlanningScratch {
    pub fn plan_into(
        &mut self,
        scene: FrameSceneRef<'_>,
        paths: &mut PathCache,
        out: &mut ExecutionPlan,
    ) -> Result<(), DrawError> {
        out.clear(scene.extent());
        let planned = self.fill(scene, paths, out);
        if planned.is_err() {
            out.clear(scene.extent());
        }
        paths.forget_unused();
        self.blurs.forget_unused();
        self.leaves.forget_unused();
        planned
    }

    fn fill(
        &mut self,
        scene: FrameSceneRef<'_>,
        paths: &mut PathCache,
        plan: &mut ExecutionPlan,
    ) -> Result<(), DrawError> {
        let Some(requested) = scene.scissor() else {
            return Ok(());
        };
        let commands = scene.commands();
        let redrawn = damage::redrawn_region(commands, requested, scene.extent())?;
        let damage = redrawn.damage;
        plan.scissor = Some(damage);
        let mut planning = Planning {
            plan,
            lowered_children: &mut self.lowered_children,
            child_pixels: &mut self.child_pixels,
            paths,
            blurs: &mut self.blurs,
            leaves: &mut self.leaves,
        };
        let mut root = OpenPass {
            target: WorkingTargetId::ROOT,
            damage,
            enclosing: Vec::new(),
            timed: scene.whole_frame_label().into_iter().collect(),
            scissor: damage,
            start: Some(TargetStart::FrameClear(scene.clear_color())),
            first_batch: 0,
            first_pass: 0,
        };
        if redrawn.painted == damage {
            planning.emit(commands, LoweringScope::ROOT, &mut root)?;
        } else {
            planning.emit_on_scratch_target(commands, redrawn.painted, &mut root)?;
        }
        planning.close(&mut root)
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum GroupChildren {
    LoweredPrimitives,
    RecordedCommands,
}

struct OpenPass {
    target: WorkingTargetId,
    damage: PixelRect,
    enclosing: Vec<OpenedGroup>,
    timed: Vec<TimingLabel>,
    scissor: PixelRect,
    start: Option<TargetStart>,
    first_batch: usize,
    first_pass: usize,
}

impl OpenPass {
    fn visible_within(&self, scope: LoweringScope) -> Option<PixelRect> {
        scope.visible_within(self.scissor)
    }
}

struct Planning<'run> {
    plan: &'run mut ExecutionPlan,
    lowered_children: &'run mut Vec<PrimitiveOp>,
    child_pixels: &'run mut Vec<PixelRect>,
    paths: &'run mut PathCache,
    blurs: &'run mut BlurPlanCache,
    leaves: &'run mut leaf_cache::LeafLoweringCache,
}

impl Planning<'_> {
    fn target_scissor(
        &self,
        written: PixelRect,
        read_reach: f64,
        commands: SceneCommands<'_>,
        transform: AffineTransform,
    ) -> Result<PixelRect, DrawError> {
        let destination_reach = commands.reach_of_destination_reads(self.plan.extent, transform)?;
        written.grown_within(read_reach + destination_reach, self.plan.extent)
    }

    fn emit(
        &mut self,
        commands: SceneCommands<'_>,
        scope: LoweringScope,
        pass: &mut OpenPass,
    ) -> Result<(), DrawError> {
        let mut items = commands.items();
        let mut current = items.next();
        while let Some(item) = current {
            current = items.next();
            if let SceneItem::BackdropBlur(blur) = item {
                let mut fused = *blur;
                if let Some(tint) = current.and_then(|next| matching_backdrop_tint(&fused, next)) {
                    fused.tint = Some(tint);
                    current = items.next();
                }
                self.emit_backdrop_blur(&fused, scope, pass)
                    .map_err(DrawError::lowering(CommandKind::BackdropBlur))?;
                continue;
            }
            self.emit_item(item, scope, pass)?;
        }
        Ok(())
    }

    fn emit_item(
        &mut self,
        item: SceneItem<'_>,
        scope: LoweringScope,
        pass: &mut OpenPass,
    ) -> Result<(), DrawError> {
        match item {
            SceneItem::Primitive(primitive) => {
                if let Some(op) =
                    PrimitiveOp::lower(primitive, scope, &mut self.plan.shapes, self.paths)?
                {
                    self.plan.push_op(op, pass);
                }
                Ok(())
            }
            SceneItem::BackdropBlur(blur) => self
                .emit_backdrop_blur(blur, scope, pass)
                .map_err(DrawError::lowering(CommandKind::BackdropBlur)),
            SceneItem::Scoped {
                scope: SceneScope::Clip(clip),
                commands,
            } => {
                let clipped = (scope.clipped_by(clip, &mut self.plan.shapes, self.paths))
                    .map_err(DrawError::lowering(CommandKind::Clip))?;
                if let Some(clipped) = clipped {
                    self.emit(commands, clipped, pass)
                } else {
                    self.plan.culled_count += 1;
                    Ok(())
                }
            }
            SceneItem::Scoped {
                scope: SceneScope::Transform(inner),
                commands,
            } => {
                let transform = (scope.transform.concat(*inner))
                    .map_err(DrawError::lowering(CommandKind::Transform))?;
                self.emit(commands, LoweringScope { transform, ..scope }, pass)
            }
            SceneItem::Scoped {
                scope: SceneScope::Group(group),
                commands,
            } => self.emit_group(group, commands, scope, pass),
            SceneItem::Scoped {
                scope: SceneScope::Timed(label),
                commands,
            } => self.emit_timed(*label, commands, scope, pass),
            SceneItem::Scoped {
                scope: SceneScope::Discarded,
                commands,
            } => self.emit_discarded(commands, scope, pass),
            SceneItem::Retained(leaf) => self.emit_retained(leaf, scope, pass),
        }
    }

    fn emit_retained(
        &mut self,
        leaf: &RetainedLeaf,
        scope: LoweringScope,
        pass: &mut OpenPass,
    ) -> Result<(), DrawError> {
        let area = (leaf.drawn_area().placed(scope.transform)?).placed_by(scope.placement());
        if pass
            .visible_within(scope)
            .is_some_and(|visible| area.meets(visible))
        {
            let first = self.plan.ops.len();
            let first_shape = self.plan.shapes.shape_count();
            let first_outline = self.plan.shapes.outline_clip_count();
            let inside = scope.entering_leaf()?;
            let lowering = if scope.leaf.is_none() && leaf_cache::is_cacheable_leaf(leaf.commands())
            {
                self.leaves
                    .emit_cached(leaf, inside, self.paths, self.plan, pass)?
            } else {
                self.emit(leaf.commands(), inside, pass)?;
                None
            };
            if scope.leaf.is_none() {
                self.plan.leaves.push(PlannedLeaf {
                    id: leaf.id().clone(),
                    resident_id: leaf.resident_id().clone(),
                    lowering,
                    ops: first..self.plan.ops.len(),
                    placement: inside.placement(),
                    shapes: first_shape..self.plan.shapes.shape_count(),
                    outline_clips: first_outline..self.plan.shapes.outline_clip_count(),
                });
            }
            Ok(())
        } else {
            self.plan.culled_count += 1;
            Ok(())
        }
    }

    fn emit_backdrop_blur(
        &mut self,
        blur: &BackdropBlur,
        scope: LoweringScope,
        pass: &mut OpenPass,
    ) -> Result<(), DrawError> {
        let region = RoundedRectShape::new(blur.region, scope.transform)?;
        let placement = scope.placement();
        let Some(written) = (pass.visible_within(scope))
            .and_then(|visible| placement.device_rect(region.bounds()).intersect(visible))
        else {
            self.plan.culled_count += 1;
            return Ok(());
        };
        let plan = self
            .blurs
            .plan(blur.sigma, blur.edge_mode, self.plan.extent)?;
        self.flush(pass);
        let region = self.plan.shapes.push(region);
        self.plan
            .passes
            .push(PassKind::BackdropBlur(BackdropBlurPass {
                target: pass.target,
                enclosing: pass.enclosing.clone(),
                timed: pass.timed.clone(),
                region,
                plan,
                tint: blur.tint,
                clip: scope.clip,
                placement,
                written: written.covered_pixels(),
            }));
        Ok(())
    }

    fn emit_group(
        &mut self,
        group: &Group,
        children: SceneCommands<'_>,
        scope: LoweringScope,
        pass: &mut OpenPass,
    ) -> Result<(), DrawError> {
        let visible = pass.visible_within(scope);
        let drawn = group.drawn_area(children, scope.transform)?;
        let written = match drawn.placed_by(scope.placement()) {
            DrawnArea::Nothing => None,
            DrawnArea::Within(area) => visible.and_then(|visible| area.intersect(visible)),
            DrawnArea::Everywhere => visible,
        };
        let Some(written) = written.map(PixelRect::covered_pixels) else {
            self.plan.culled_count += 1;
            return Ok(());
        };
        let form = self.lower_children_of_foldable_group(group, children, scope)?;
        if form == GroupChildren::LoweredPrimitives && self.lowered_children_fold_exactly() {
            self.plan.folded_groups += 1;
            self.push_lowered_children(pass, |op| op.folded_into_group(group.opacity));
            return Ok(());
        }
        self.flush(pass);
        let blur = (group.blur)
            .map(|sigma| {
                self.blurs
                    .plan(sigma, BlurEdgeMode::Decal, self.plan.extent)
            })
            .transpose()
            .map_err(DrawError::lowering(CommandKind::Group))?;
        let read_reach = blur.map_or(0.0, BlurPyramidPlan::reach);
        let enclosing = EnclosingGroup::of(group, children);
        let mut offscreen = OpenPass {
            target: pass.target.nested(),
            damage: written.grown_within(read_reach, self.plan.extent)?,
            enclosing: (pass.enclosing.iter().copied())
                .chain([OpenedGroup {
                    group: enclosing,
                    below: pass.target,
                }])
                .collect(),
            timed: pass.timed.clone(),
            scissor: self.target_scissor(written, read_reach, children, scope.transform)?,
            start: Some(enclosing.start_over(pass.target)),
            first_batch: self.plan.batches.len(),
            first_pass: self.plan.passes.len(),
        };
        if form == GroupChildren::LoweredPrimitives {
            self.push_lowered_children(&offscreen, |op| op);
        } else {
            self.emit(children, scope.entering_group(group.blend), &mut offscreen)?;
        }
        self.close(&mut offscreen)?;
        pass.first_batch = offscreen.first_batch;
        self.plan
            .passes
            .push(PassKind::CompositeTarget(CompositePass {
                timed: pass.timed.clone(),
                source: offscreen.target,
                destination: pass.target,
                group: enclosing,
                blur,
                program: group.program.as_ref().map(|program| program.call().clone()),
                clip: scope.clip,
                placement: scope.placement(),
                bounds: written,
            }));
        Ok(())
    }

    fn emit_on_scratch_target(
        &mut self,
        commands: SceneCommands<'_>,
        painted: PixelRect,
        root: &mut OpenPass,
    ) -> Result<(), DrawError> {
        let mut redrawn = OpenPass {
            target: root.target.nested(),
            damage: root.damage,
            enclosing: root.enclosing.clone(),
            timed: root.timed.clone(),
            scissor: painted,
            start: root.start.take(),
            first_batch: self.plan.batches.len(),
            first_pass: self.plan.passes.len(),
        };
        self.emit(commands, LoweringScope::ROOT, &mut redrawn)?;
        self.close(&mut redrawn)?;
        root.first_batch = redrawn.first_batch;
        self.plan
            .passes
            .push(PassKind::CompositeTarget(CompositePass {
                timed: root.timed.clone(),
                source: redrawn.target,
                destination: root.target,
                group: EnclosingGroup::REPLACING_BELOW,
                blur: None,
                program: None,
                clip: None,
                placement: Placement::ROOT,
                bounds: root.damage,
            }));
        Ok(())
    }

    fn emit_timed(
        &mut self,
        label: TimingLabel,
        commands: SceneCommands<'_>,
        scope: LoweringScope,
        pass: &mut OpenPass,
    ) -> Result<(), DrawError> {
        self.flush(pass);
        pass.timed.push(label);
        let emitted = self.emit(commands, scope, pass);
        self.flush_batches(pass);
        let _timed_scope_left = pass.timed.pop();
        emitted
    }

    fn lower_children_of_foldable_group(
        &mut self,
        group: &Group,
        children: SceneCommands<'_>,
        scope: LoweringScope,
    ) -> Result<GroupChildren, DrawError> {
        self.lowered_children.clear();
        let foldable = group.blend == BlendMode::SrcOver
            && group.blur.is_none()
            && group.program.is_none()
            && scope.clip.is_none()
            && scope.placement().clip().is_none();
        let placed = if foldable {
            placed_primitives(children, scope.transform)?
        } else {
            None
        };
        let Some(placed) = placed else {
            return Ok(GroupChildren::RecordedCommands);
        };
        for (primitive, transform) in placed {
            let scope = LoweringScope { transform, ..scope };
            let lowered = PrimitiveOp::lower(primitive, scope, &mut self.plan.shapes, self.paths)?;
            self.lowered_children.extend(lowered);
        }
        Ok(GroupChildren::LoweredPrimitives)
    }

    fn lowered_children_fold_exactly(&mut self) -> bool {
        if (self.lowered_children.iter()).any(|op| op.blend() != BlendMode::SrcOver) {
            return false;
        }
        self.child_pixels.clear();
        (self.child_pixels).extend(
            self.lowered_children
                .iter()
                .map(|op| op.bounds().covered_pixels()),
        );
        self.child_pixels
            .sort_by(|a, b| a.min_x().total_cmp(&b.min_x()));
        let pixels = &self.child_pixels;
        pixels.iter().enumerate().all(|(index, rect)| {
            (pixels[index + 1..].iter())
                .take_while(|later| later.min_x() < rect.max_x())
                .all(|later| !later.overlaps(*rect))
        })
    }

    fn push_lowered_children(
        &mut self,
        pass: &OpenPass,
        placed: impl Fn(PrimitiveOp) -> PrimitiveOp,
    ) {
        let mut lowered = std::mem::take(self.lowered_children);
        for op in lowered.drain(..) {
            self.plan.push_op(placed(op), pass);
        }
        *self.lowered_children = lowered;
    }

    fn close(&mut self, pass: &mut OpenPass) -> Result<(), DrawError> {
        self.flush(pass);
        let extent = self.plan.extent;
        let mut needed = pass.damage;
        for at in (pass.first_pass..self.plan.passes.len()).rev() {
            needed = match &mut self.plan.passes[at] {
                PassKind::BackdropBlur(backdrop) if backdrop.target == pass.target => {
                    if let Some(written) = backdrop.written.intersect(needed) {
                        backdrop.written = written.covered_pixels();
                        needed.union(backdrop.read_area(extent)?)
                    } else {
                        let _outside_every_needed_pixel = self.plan.passes.remove(at);
                        self.plan.culled_count += 1;
                        needed
                    }
                }
                PassKind::BackdropBlur(backdrop)
                    if reads_through_fades(&backdrop.enclosing, pass.target) =>
                {
                    needed.union(backdrop.read_area(extent)?)
                }
                PassKind::Geometry(geometry)
                    if geometry.target == pass.target
                        || reads_through_fades(&geometry.enclosing, pass.target) =>
                {
                    (self.plan.batches[geometry.batches.clone()].iter())
                        .flat_map(|batch| &self.plan.ops[batch.ops.clone()])
                        .try_fold(needed, |needed, op| {
                            op.needed_before(needed, geometry.scissor, extent)
                        })?
                }
                PassKind::BackdropBlur(_)
                | PassKind::Geometry(_)
                | PassKind::CompositeTarget(_) => needed,
            };
        }
        backdrop_batch::hoist_disjoint_backdrops(self.plan, pass.first_pass, pass.target)?;
        Ok(())
    }

    fn flush_batches(&mut self, pass: &mut OpenPass) {
        if pass.first_batch < self.plan.batches.len() {
            self.flush(pass);
        }
    }

    fn flush(&mut self, pass: &mut OpenPass) {
        let batches = pass.first_batch..self.plan.batches.len();
        if batches.is_empty() && pass.start.is_none() {
            return;
        }
        pass.first_batch = batches.end;
        self.plan.passes.push(PassKind::Geometry(GeometryPass {
            target: pass.target,
            enclosing: pass.enclosing.clone(),
            timed: pass.timed.clone(),
            start: pass.start.take(),
            scissor: pass.scissor,
            batches,
        }));
    }
}

fn matching_backdrop_tint(blur: &BackdropBlur, next: SceneItem<'_>) -> Option<WorkingColor> {
    let SceneItem::Primitive(PrimitiveCommand::FillRoundedRect { shape, paint }) = next else {
        return None;
    };
    let Brush::Solid(color) = paint.brush else {
        return None;
    };
    (blur.tint.is_none() && paint.blend == BlendMode::SrcOver && *shape == blur.region)
        .then_some(color)
}

fn reads_through_fades(enclosing: &[OpenedGroup], target: WorkingTargetId) -> bool {
    OpenedGroup::fades_read_through(enclosing).any(|opened| opened.below == target)
}

fn placed_primitives(
    commands: SceneCommands<'_>,
    transform: AffineTransform,
) -> Result<Option<Vec<(&PrimitiveCommand, AffineTransform)>>, DrawError> {
    let mut placed = Vec::new();
    for item in commands.items() {
        match item {
            SceneItem::Primitive(primitive) => placed.push((primitive, transform)),
            SceneItem::Scoped {
                scope: SceneScope::Transform(inner),
                commands,
            } => {
                let nested = (transform.concat(*inner))
                    .map_err(DrawError::lowering(CommandKind::Transform))?;
                let Some(nested) = placed_primitives(commands, nested)? else {
                    return Ok(None);
                };
                placed.extend(nested);
            }
            SceneItem::Scoped { .. } | SceneItem::BackdropBlur(_) | SceneItem::Retained(_) => {
                return Ok(None);
            }
        }
    }
    Ok(Some(placed))
}

#[cfg(test)]
mod backdrop_batch_tests;
#[cfg(test)]
mod backdrop_tint_tests;
#[cfg(test)]
mod damage_tests;
#[cfg(test)]
mod discarded_tests;
#[cfg(test)]
mod hidden_group_tests;
#[cfg(test)]
mod program_tests;
#[cfg(test)]
mod tests;
