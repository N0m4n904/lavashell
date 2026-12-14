// SPDX-License-Identifier: GPL-3.0-only
#![forbid(unsafe_code)]

pub mod register;

mod blur;
mod caches;
mod coverage;
mod external_pixels;
mod half_float;
mod host_output_encoder;
mod host_target;
mod last_pixel;
mod painter;
mod pixel_buffer;
mod png_writing;
mod sampled_image;
mod tone_map;
mod untimed_passes;
mod write_counts;

#[cfg(test)]
mod tests;

use caches::FrameCaches;
use half_float::HalfFloatRounding;
use lavashell_draw::{
    BlurEdgeMode, BlurPyramidPlan, CanvasBackend, CompletedFrame, DrawError, EnclosingGroup,
    ExecutionPlan, FrameCpuTime, FrameMetrics, FramePlanner, FrameSceneRef, GroupLayer,
    LayerProgramCall, LoweringScope, OpenedGroup, OutputHeadroom, PassKind, PathCache, PixelExtent,
    PixelRect, PrimitiveOp, RoundedRectShape, SceneCommands, SceneItem, SceneScope, ShapeArena,
    TargetStart, ThreadCpuClockError, ThreadCpuStamp, UntimedPasses, WorkingImage,
};
use lavashell_ids::SurfaceKey;
use painter::{Backdrop, GroupComposite, OpenGroup, Painter, copy_area};
use untimed_passes::drawn_on_the_cpu;

pub use external_pixels::ExternalPixels;
pub use half_float::{f16_channels, from_f16_bits, to_f16_bits};
pub use host_output_encoder::{HostOutputEncoder, encode_transfer, nearest_output_code};
pub use host_target::HostTarget;
pub use lavashell_test_draw_reference_programs::{
    BoundProgram, CoverageSite, ProgramPlacement, ProgramSite, ReferenceBindingFailure,
    ReferenceBody, ReferencePrograms, ReferenceReads, register_reference_program,
};
pub use pixel_buffer::{PixelBuffer, PixelBufferError, PixelStorage, Rgb10A2Pixel};
pub use png_writing::{PngPixels, PngWriteError, encode_png};
pub use sampled_image::SampledImage;
pub use write_counts::WriteCounts;

pub const REFERENCE_BACKEND_NAME: &str = "reference-cpu";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ReferencePrecision {
    ExactF64,
    WorkingRgba16F,
    WorkingRgba16FTowardZero,
}

impl ReferencePrecision {
    const fn half_float_rounding(self) -> Option<HalfFloatRounding> {
        match self {
            Self::ExactF64 => None,
            Self::WorkingRgba16F => Some(HalfFloatRounding::NearestEven),
            Self::WorkingRgba16FTowardZero => Some(HalfFloatRounding::TowardZero),
        }
    }
}

#[derive(Debug)]
pub struct ReferenceBackend {
    precision: ReferencePrecision,
    programs: ReferencePrograms,
    targets: Vec<WorkingImage>,
    caches: FrameCaches,
}

struct FrameCounts {
    passes: usize,
    draw_calls: usize,
}

impl ReferenceBackend {
    #[must_use]
    pub fn new(precision: ReferencePrecision) -> Self {
        Self::with_programs(precision, ReferencePrograms::default())
    }

    #[must_use]
    pub fn with_programs(precision: ReferencePrecision, programs: ReferencePrograms) -> Self {
        Self {
            precision,
            programs,
            targets: Vec::new(),
            caches: FrameCaches::default(),
        }
    }

    #[must_use]
    pub fn root_image(&self) -> Option<&WorkingImage> {
        self.targets.first()
    }

    pub fn evaluate_direct_oracle(
        &mut self,
        target: &mut HostTarget,
        scene: FrameSceneRef<'_>,
    ) -> Result<CompletedFrame, DrawError> {
        let start = ThreadCpuStamp::now();
        scene.extent().require_target(target.extent())?;
        let extent = scene.extent();
        self.prepare_targets(extent, 1);
        self.caches.start_frame();
        let painter = Painter {
            precision: self.precision,
            programs: &self.programs,
            external: target.external(),
            output_headroom: target.output_headroom(),
            caches: &self.caches,
        };
        let root = &mut self.targets[0];
        painter.fill(root, PixelRect::from_extent(extent), scene.clear_color())?;
        let mut walk = DirectWalk {
            painter,
            extent,
            shapes: ShapeArena::default(),
            paths: PathCache::default(),
            counts: FrameCounts {
                passes: 1,
                draw_calls: 0,
            },
        };
        walk.draw(scene.commands(), LoweringScope::ROOT, root, &[])?;
        let counts = walk.counts;
        store_damage(target, root, FramePlanner::default().plan(scene)?.scissor())?;
        Ok(completed(start, &counts))
    }

    fn prepare_targets(&mut self, extent: PixelExtent, count: usize) {
        for image in &mut self.targets {
            if image.extent() != extent {
                image.reset(extent);
            }
        }
        while self.targets.len() < count {
            self.targets.push(WorkingImage::transparent(extent));
        }
    }

    fn execute_pass(
        &mut self,
        pass: &PassKind,
        plan: &ExecutionPlan,
        external: &ExternalPixels,
        output_headroom: OutputHeadroom,
    ) -> Result<(), DrawError> {
        let shapes = plan.shapes();
        let painter = Painter {
            precision: self.precision,
            programs: &self.programs,
            external,
            output_headroom,
            caches: &self.caches,
        };
        match pass {
            PassKind::Geometry(geometry) => {
                let (below, at) = self.targets.split_at_mut(geometry.target().slot());
                let open_groups = open_groups(below, geometry.enclosing_groups());
                let image = &mut at[0];
                match geometry.start() {
                    Some(TargetStart::FrameClear(color) | TargetStart::Clear(color)) => {
                        painter.fill(image, geometry.scissor(), color)?;
                    }
                    Some(TargetStart::CopyOf(source)) => {
                        copy_area(image, &below[source.slot()], geometry.scissor());
                    }
                    None => {}
                }
                for batch in plan.batches_of(geometry) {
                    for op in plan.ops_of(batch) {
                        painter.draw_op(image, &open_groups, op, shapes, geometry.scissor())?;
                    }
                }
                Ok(())
            }
            PassKind::BackdropBlur(blur) => {
                let (below, at) = self.targets.split_at_mut(blur.target().slot());
                painter.blur_backdrop(
                    &mut at[0],
                    &open_groups(below, blur.enclosing_groups()),
                    &Backdrop {
                        region: shapes.shape(blur.region()).ok_or(DrawError::MissingShape)?,
                        clip: blur.clip(),
                        placement: blur.placement(),
                        plan: blur.plan(),
                        tint: blur.tint(),
                        written: blur.written(),
                    },
                    shapes,
                )
            }
            PassKind::CompositeTarget(composite) => {
                let (shallower, deeper) = self.targets.split_at_mut(composite.source().slot());
                painter.composite(
                    &mut shallower[composite.destination().slot()],
                    &deeper[0],
                    GroupComposite {
                        group: composite.group(),
                        blur: composite.blur(),
                        program: composite.program(),
                        clip: composite.clip(),
                        placement: composite.placement(),
                    },
                    shapes,
                    composite.bounds(),
                )
            }
        }
    }
}

impl CanvasBackend<HostTarget> for ReferenceBackend {
    fn pass_timing(&self) -> Result<(), UntimedPasses> {
        Err(drawn_on_the_cpu())
    }

    fn execute_plan(
        &mut self,
        target: &mut HostTarget,
        plan: &ExecutionPlan,
    ) -> Result<CompletedFrame, DrawError> {
        let start = ThreadCpuStamp::now();
        plan.check_target_extent(target.extent())?;
        self.prepare_targets(plan.extent(), plan.offscreen_target_count() + 1);
        self.caches.start_frame();
        let mut counts = FrameCounts {
            passes: plan.passes().len(),
            draw_calls: 0,
        };
        let output_headroom = target.output_headroom();
        for pass in plan.passes() {
            counts.draw_calls += match pass {
                PassKind::Geometry(geometry) => plan.batches_of(geometry).len(),
                PassKind::BackdropBlur(_) | PassKind::CompositeTarget(_) => 1,
            };
            self.execute_pass(pass, plan, target.external(), output_headroom)?;
        }
        store_damage(target, &self.targets[0], plan.scissor())?;
        Ok(completed(start, &counts))
    }

    fn retire(&mut self, _surface_state_lives_in_the_target: &SurfaceKey) {}
}

struct DirectWalk<'p> {
    painter: Painter<'p>,
    extent: PixelExtent,
    shapes: ShapeArena,
    paths: PathCache,
    counts: FrameCounts,
}

impl DirectWalk<'_> {
    fn draw(
        &mut self,
        commands: SceneCommands<'_>,
        scope: LoweringScope,
        image: &mut WorkingImage,
        open_groups: &[OpenGroup<'_>],
    ) -> Result<(), DrawError> {
        let full = PixelRect::from_extent(self.extent);
        for item in commands.items() {
            match item {
                SceneItem::Primitive(primitive) => {
                    if let Some(op) =
                        PrimitiveOp::lower(primitive, scope, &mut self.shapes, &mut self.paths)?
                    {
                        self.counts.draw_calls += 1;
                        (self.painter).draw_op(image, open_groups, &op, &self.shapes, full)?;
                    }
                }
                SceneItem::BackdropBlur(blur) => {
                    self.counts.draw_calls += 1;
                    let region = RoundedRectShape::new(blur.region, scope.transform)?;
                    let placement = scope.placement();
                    let backdrop = Backdrop {
                        region: &region,
                        clip: scope.clip,
                        placement,
                        plan: BlurPyramidPlan::plan(blur.sigma, blur.edge_mode, self.extent)?,
                        tint: blur.tint,
                        written: placement.device_rect(region.bounds()).covered_pixels(),
                    };
                    (self.painter).blur_backdrop(image, open_groups, &backdrop, &self.shapes)?;
                }
                SceneItem::Scoped {
                    scope: SceneScope::Timed(_),
                    commands,
                } => self.draw(commands, scope, image, open_groups)?,
                SceneItem::Scoped {
                    scope: SceneScope::Discarded,
                    commands,
                } => {
                    let mut scratch = image.clone();
                    self.draw(commands, scope, &mut scratch, open_groups)?;
                }
                SceneItem::Scoped {
                    scope: SceneScope::Clip(clip),
                    commands,
                } => {
                    if let Some(clipped) =
                        scope.clipped_by(clip, &mut self.shapes, &mut self.paths)?
                    {
                        self.draw(commands, clipped, image, open_groups)?;
                    }
                }
                SceneItem::Scoped {
                    scope: SceneScope::Transform(inner),
                    commands,
                } => {
                    let transform = scope.transform.concat(*inner)?;
                    self.draw(
                        commands,
                        LoweringScope { transform, ..scope },
                        image,
                        open_groups,
                    )?;
                }
                SceneItem::Scoped {
                    scope: SceneScope::Group(group),
                    commands,
                } => {
                    let enclosing = EnclosingGroup::of(group, commands);
                    let mut layer = match enclosing.layer() {
                        GroupLayer::Isolated => WorkingImage::transparent(self.extent),
                        GroupLayer::StartsFromBelow => image.clone(),
                    };
                    let deeper: Vec<OpenGroup<'_>> = (open_groups.iter().copied())
                        .chain([OpenGroup {
                            below: image,
                            group: enclosing,
                        }])
                        .collect();
                    self.draw(
                        commands,
                        scope.entering_group(group.blend),
                        &mut layer,
                        &deeper,
                    )?;
                    self.counts.draw_calls += 1;
                    let blur = (group.blur)
                        .map(|sigma| BlurPyramidPlan::plan(sigma, BlurEdgeMode::Decal, self.extent))
                        .transpose()?;
                    let composite = GroupComposite {
                        group: enclosing,
                        blur,
                        program: group.program.as_ref().map(LayerProgramCall::call),
                        clip: scope.clip,
                        placement: scope.placement(),
                    };
                    self.painter
                        .composite(image, &layer, composite, &self.shapes, full)?;
                }
                SceneItem::Retained(leaf) => {
                    self.draw(leaf.commands(), scope.entering_leaf()?, image, open_groups)?;
                }
            }
        }
        Ok(())
    }
}

fn open_groups<'image>(
    below: &'image [WorkingImage],
    enclosing: &[OpenedGroup],
) -> Vec<OpenGroup<'image>> {
    (enclosing.iter())
        .map(|opened| OpenGroup {
            below: &below[opened.below().slot()],
            group: opened.group(),
        })
        .collect()
}

fn store_damage(
    target: &mut HostTarget,
    root: &WorkingImage,
    damage: Option<PixelRect>,
) -> Result<(), DrawError> {
    match damage.and_then(|damage| damage.pixel_range(target.extent())) {
        Some(region) => target.store_region(root, &region),
        None => Ok(()),
    }
}

fn completed(
    start: Result<ThreadCpuStamp, ThreadCpuClockError>,
    counts: &FrameCounts,
) -> CompletedFrame {
    CompletedFrame {
        metrics: FrameMetrics {
            pass_count: counts.passes,
            draw_calls: counts.draw_calls,
            uploaded_bytes: 0,
            cpu_time: start.and_then(|start| {
                Ok(FrameCpuTime {
                    total: start.until(ThreadCpuStamp::now()?),
                    submission: None,
                })
            }),
        },
        timings: Err(drawn_on_the_cpu()),
    }
}
