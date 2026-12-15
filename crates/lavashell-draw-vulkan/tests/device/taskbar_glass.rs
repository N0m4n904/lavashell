// SPDX-License-Identifier: GPL-3.0-only
use super::device_target::PairedTarget;
use super::partial_damage_over_backdrops::{Drawn, assert_repainted_like_fresh};
use super::render_target::{draw_into_held_target, reference_of};
use super::{
    TestDevice, VulkanTestFailure, draw_planned, on_target, parity_of_drawn, parity_on_target,
    rect, rounded, with_test_device, working_excess,
};
use lavashell_draw::{
    BackdropBlur, BlurEdgeMode, DestinationBlur, DrawError, ExecutionPlan, FramePlanner,
    FrameSceneRef, FrameSession, GradientExtend, GradientKind, GradientSpec, GradientStop,
    GradientStops, InterpolationSpace, NonNegativeScalar, OutputColorSpace, Paint, PassKind,
    PixelExtent, PixelRect, PositiveScalar, ProgramCall, RetainedLeaf, RoundedBox, RoundedRect,
    RoundedShadow, ShadowInterior, UnitInterval, VectorPoint, WorkingColor,
};
use lavashell_draw_glass::{Optics, RoundedLens};
use lavashell_test_draw_reference::WriteCounts;
use std::sync::Arc;

const MINUTES: [u32; 3] = [22, 23, 24];

struct Taskbar {
    extent: PixelExtent,
    sky: Paint,
    pill: RoundedRect,
    lens: ProgramCall<RoundedLens>,
    tile: RoundedRect,
    changed: PixelRect,
}

impl Taskbar {
    fn new() -> Result<Self, VulkanTestFailure> {
        let pill = rounded([340.0, 640.0, 940.0, 708.0], 34.0)?;
        let optics = Optics {
            refraction: NonNegativeScalar::new(12.0)?,
            dispersion: NonNegativeScalar::new(0.7)?,
            rim: NonNegativeScalar::new(0.14)?,
        };
        let blur = DestinationBlur {
            sigma: PositiveScalar::new(16.0)?,
            edge: BlurEdgeMode::Clamp,
        };
        Ok(Self {
            extent: PixelExtent::new(1280, 720)?,
            sky: sky()?,
            pill,
            lens: RoundedLens::call(optics, RoundedBox::of(&pill)?, Some(blur))?,
            tile: rounded([560.0, 648.0, 592.0, 700.0], 8.0)?,
            changed: rect(556.0, 644.0, 684.0, 704.0)?,
        })
    }

    fn scene<'a>(
        &self,
        session: &'a mut FrameSession,
        minute: u32,
        damage: Option<PixelRect>,
    ) -> Result<FrameSceneRef<'a>, VulkanTestFailure> {
        let whole = rounded([0.0, 0.0, 1280.0, 720.0], 0.0)?;
        let digit = clock_digit(minute)?;
        let mut draft = session.begin(self.extent);
        draft.clear(WorkingColor::from_srgb_u8(6, 10, 32, 255));
        if let Some(damage) = damage {
            draft.set_damage(damage);
        }
        draft.draw(|leaf| {
            leaf.fill_rounded_rect(whole, self.sky.clone());
            leaf.fill_rounded_rect(self.tile, tile_paint(minute));
            leaf.run_program(self.pill, self.lens.clone());
            leaf.fill_rounded_rect(
                self.pill,
                Paint::solid(WorkingColor::from_srgb_u8(255, 255, 255, 40)),
            );
            leaf.fill_rounded_rect(
                digit,
                Paint::solid(WorkingColor::from_srgb_u8(240, 244, 255, 255)),
            );
        });
        Ok(draft.finish_borrowed())
    }

    fn plan(
        &self,
        minute: u32,
        damage: Option<PixelRect>,
    ) -> Result<ExecutionPlan, VulkanTestFailure> {
        let mut session = FrameSession::default();
        Ok(FramePlanner::default().plan(self.scene(&mut session, minute, damage)?)?)
    }

    fn damage(&self, at: usize) -> Option<PixelRect> {
        (at > 0).then_some(self.changed)
    }
}

fn tile_paint(minute: u32) -> Paint {
    let [red, green, blue] = match minute % 3 {
        0 => [250, 120, 40],
        1 => [40, 200, 120],
        _ => [120, 80, 250],
    };
    Paint::solid(WorkingColor::from_srgb_u8(red, green, blue, 255))
}

fn clock_digit(minute: u32) -> Result<RoundedRect, DrawError> {
    let left = 604.0 + f64::from(minute % 10) * 6.0;
    rounded([left, 660.0, left + 12.0, 688.0], 2.0)
}

fn sky() -> Result<Paint, DrawError> {
    let stops = GradientStops::new(
        GradientStop::new(
            UnitInterval::ZERO,
            WorkingColor::from_srgb_u8(8, 16, 48, 255),
        ),
        vec![GradientStop::new(
            UnitInterval::ONE,
            WorkingColor::from_srgb_u8(24, 60, 140, 255),
        )],
    )?;
    Ok(Paint::gradient(Arc::new(GradientSpec::new(
        GradientKind::Linear {
            start: VectorPoint::new(0.0, 0.0)?,
            end: VectorPoint::new(0.0, 720.0)?,
        },
        stops,
        GradientExtend::Clamp,
        InterpolationSpace::Oklab,
    )?)))
}

#[test]
fn a_glass_taskbar_over_a_gradient_matches_the_reference_on_fresh_and_partially_damaged_frames()
-> Result<(), VulkanTestFailure> {
    let taskbar = Taskbar::new()?;
    let space = OutputColorSpace::SrgbRgba8;
    with_test_device(|test_device| {
        let mut fresh = Vec::new();
        for minute in MINUTES {
            let mut session = FrameSession::default();
            let scene = taskbar.scene(&mut session, minute, None)?;
            let (plan, frame) = draw_planned(test_device, scene, space)?;
            parity_of_drawn(scene, &plan, &frame)?
                .assert_within_bounds(&format!("taskbar at minute {minute}"));
            fresh.push(Drawn {
                redrawn: None,
                frame,
            });
        }
        let TestDevice {
            device,
            queue,
            backend,
            reader,
            ..
        } = test_device;
        let mut target = PairedTarget::new(device, queue, reader, taskbar.extent, space)?;
        let repainted = (MINUTES.iter().enumerate())
            .map(|(at, &minute)| {
                let plan = taskbar.plan(minute, taskbar.damage(at))?;
                let frame = target.draw(backend, queue, reader, &plan)?;
                Ok(Drawn {
                    redrawn: plan.scissor(),
                    frame,
                })
            })
            .collect::<Result<Vec<_>, VulkanTestFailure>>();
        target.retire(backend);
        assert_repainted_like_fresh(&repainted?, &fresh)
    })
}

#[test]
fn a_glass_taskbar_over_a_gradient_matches_the_reference_on_a_render_target_damaged_inside_the_glass()
-> Result<(), VulkanTestFailure> {
    let taskbar = Taskbar::new()?;
    let plans = (MINUTES.iter().enumerate())
        .map(|(at, &minute)| taskbar.plan(minute, taskbar.damage(at)))
        .collect::<Result<Vec<_>, _>>()?;
    let writes = (plans.iter()).try_fold(Vec::<WriteCounts>::new(), |mut so_far, plan| {
        let counts = match so_far.last() {
            Some(earlier) => {
                let mut counts = earlier.clone();
                counts.add_frame(plan)?;
                counts
            }
            None => WriteCounts::of(plan)?,
        };
        so_far.push(counts);
        Ok::<_, DrawError>(so_far)
    })?;
    draw_into_held_target(taskbar.extent, [0.0; 4], |backend, queue, reader, held| {
        for (at, (plan, writes)) in plans.iter().zip(&writes).enumerate() {
            let _presented_frame =
                held.draw(|target| backend.execute_plan(&mut target.on(queue), plan))??;
            let drawn = held.working(reader, queue)?;
            let drawn_so_far: Vec<&ExecutionPlan> = plans.iter().take(at + 1).collect();
            let reference = reference_of(&drawn_so_far, taskbar.extent)?;
            let excess = working_excess(&drawn, &reference, writes);
            assert!(
                excess.ratio <= 1.0,
                "frame {at}: at {:?} the render target differs from the reference by {} times the bound for the writes that reach the pixel",
                excess.at,
                excess.ratio
            );
        }
        Ok(())
    })
}

#[test]
fn straddling_material_leaves_across_disjoint_blurs_match_the_reference_on_gpu()
-> Result<(), VulkanTestFailure> {
    let extent = PixelExtent::new(360, 720)?;
    let whole = rounded([0.0, 0.0, 360.0, 720.0], 0.0)?;
    let background = sky()?;
    let top_header = rounded([16.0, 16.0, 344.0, 112.0], 20.0)?;
    let bottom_dock = rounded([16.0, 584.0, 344.0, 696.0], 24.0)?;
    let dock_icon = rounded([40.0, 608.0, 104.0, 672.0], 14.0)?;
    let sigma = PositiveScalar::new(8.0)?;
    let header_shadow_sigma = PositiveScalar::new(10.0)?;
    let dock_shadow_sigma = PositiveScalar::new(12.0)?;
    let header_leaf = RetainedLeaf::record(|leaf| {
        leaf.rounded_shadow(RoundedShadow {
            caster: top_header,
            sigma: header_shadow_sigma,
            color: WorkingColor::from_srgb_u8(0, 0, 0, 110),
            interior: ShadowInterior::Cut,
        });
        leaf.backdrop_blur(BackdropBlur {
            region: top_header,
            sigma,
            edge_mode: BlurEdgeMode::Clamp,
            tint: Some(WorkingColor::from_srgb_u8(255, 255, 255, 36)),
        });
        leaf.fill_rounded_rect(
            top_header,
            Paint::solid(WorkingColor::from_srgb_u8(255, 255, 255, 28)),
        );
    })?;
    let dock_leaf = RetainedLeaf::record(|leaf| {
        leaf.rounded_shadow(RoundedShadow {
            caster: bottom_dock,
            sigma: dock_shadow_sigma,
            color: WorkingColor::from_srgb_u8(0, 0, 0, 150),
            interior: ShadowInterior::Cut,
        });
        leaf.backdrop_blur(BackdropBlur {
            region: bottom_dock,
            sigma,
            edge_mode: BlurEdgeMode::Clamp,
            tint: Some(WorkingColor::from_srgb_u8(255, 255, 255, 40)),
        });
        leaf.fill_rounded_rect(
            bottom_dock,
            Paint::solid(WorkingColor::from_srgb_u8(255, 255, 255, 32)),
        );
        leaf.fill_rounded_rect(
            dock_icon,
            Paint::solid(WorkingColor::from_srgb_u8(240, 200, 90, 255)),
        );
    })?;
    let mut session = FrameSession::default();
    let mut draft = session.begin(extent);
    draft.clear(WorkingColor::from_srgb_u8(8, 12, 24, 255));
    draft.draw(|leaf| {
        leaf.fill_rounded_rect(whole, background.clone());
        leaf.place_retained(&header_leaf);
        leaf.place_retained(&dock_leaf);
    });
    let trimmed_scene = draft.finish_borrowed();
    let trimmed_plan = FramePlanner::default().plan(trimmed_scene)?;
    let trimmed_geometry_passes = (trimmed_plan.passes().iter())
        .filter(|pass| matches!(pass, PassKind::Geometry(_)))
        .count();
    assert_eq!(trimmed_geometry_passes, 2);
    assert_eq!(trimmed_plan.leaves().len(), 2);
    assert_eq!(trimmed_plan.leaves()[1].ops().len(), 2);

    let mut intact_session = FrameSession::default();
    let mut intact_draft = intact_session.begin(extent);
    intact_draft.clear(WorkingColor::from_srgb_u8(8, 12, 24, 255));
    intact_draft.draw(|leaf| {
        leaf.fill_rounded_rect(whole, background);
        leaf.backdrop_blur(BackdropBlur {
            region: top_header,
            sigma,
            edge_mode: BlurEdgeMode::Clamp,
            tint: Some(WorkingColor::from_srgb_u8(255, 255, 255, 36)),
        });
        leaf.place_retained(&dock_leaf);
    });
    let intact_scene = intact_draft.finish_borrowed();
    let intact_plan = FramePlanner::default().plan(intact_scene)?;
    let intact_geometry_passes = (intact_plan.passes().iter())
        .filter(|pass| matches!(pass, PassKind::Geometry(_)))
        .count();
    assert_eq!(intact_geometry_passes, 2);
    assert_eq!(intact_plan.leaves().len(), 1);
    assert_eq!(intact_plan.leaves()[0].ops().len(), 3);

    with_test_device(|test_device| {
        on_target(test_device, extent, |test_device, target| {
            for frame_index in 0..2_u32 {
                parity_on_target(test_device, target, trimmed_scene)?.assert_within_bounds(
                    &format!("straddling material leaves trimmed frame {frame_index}"),
                );
            }
            parity_on_target(test_device, target, intact_scene)?
                .assert_within_bounds("straddling material leaves repacked intact frame");
            Ok(())
        })
    })
}

#[test]
fn batched_dual_glass_backdrops_reduce_render_passes_and_match_reference_without_cross_bleed()
-> Result<(), VulkanTestFailure> {
    let extent = PixelExtent::new(363, 725)?;
    let top_band = rounded([0.0, 0.0, 363.0, 181.0], 0.0)?;
    let top_edge_stripe = rounded([0.0, 115.0, 363.0, 129.0], 0.0)?;
    let bottom_band = rounded([0.0, 540.0, 363.0, 725.0], 0.0)?;
    let bottom_edge_stripe = rounded([0.0, 585.0, 363.0, 599.0], 0.0)?;
    let top_glass = rounded([11.0, 13.0, 352.0, 121.0], 18.0)?;
    let bottom_glass = rounded([19.0, 591.0, 344.0, 711.0], 22.0)?;
    let header_bar = rounded([40.0, 48.0, 180.0, 76.0], 8.0)?;
    let dock_icon = rounded([44.0, 620.0, 108.0, 684.0], 14.0)?;
    let sigma = PositiveScalar::new(24.0)?;

    for edge_mode in BlurEdgeMode::ALL {
        let mut session = FrameSession::default();
        let mut draft = session.begin(extent);
        draft.clear(WorkingColor::from_srgb_u8(10, 14, 24, 255));
        draft.draw(|leaf| {
            leaf.fill_rounded_rect(
                top_band,
                Paint::solid(WorkingColor::from_srgb_u8(240, 40, 30, 255)),
            );
            leaf.fill_rounded_rect(
                top_edge_stripe,
                Paint::solid(WorkingColor::from_srgb_u8(255, 230, 20, 255)),
            );
            leaf.fill_rounded_rect(
                bottom_band,
                Paint::solid(WorkingColor::from_srgb_u8(20, 140, 250, 255)),
            );
            leaf.fill_rounded_rect(
                bottom_edge_stripe,
                Paint::solid(WorkingColor::from_srgb_u8(30, 245, 110, 255)),
            );
            leaf.backdrop_blur(BackdropBlur {
                region: top_glass,
                sigma,
                edge_mode,
                tint: Some(WorkingColor::from_srgb_u8(255, 255, 255, 36)),
            });
            leaf.backdrop_blur(BackdropBlur {
                region: bottom_glass,
                sigma,
                edge_mode,
                tint: Some(WorkingColor::from_srgb_u8(255, 255, 255, 42)),
            });
            leaf.fill_rounded_rect(
                header_bar,
                Paint::solid(WorkingColor::from_srgb_u8(245, 248, 255, 230)),
            );
            leaf.fill_rounded_rect(
                dock_icon,
                Paint::solid(WorkingColor::from_srgb_u8(250, 190, 70, 255)),
            );
        });
        let scene = draft.finish_borrowed();
        with_test_device(|test_device| {
            let (plan, frame) = draw_planned(test_device, scene, OutputColorSpace::SrgbRgba8)?;
            let (four_x, two_x) = (plan.passes().iter())
                .find_map(|pass| match pass {
                    PassKind::BackdropBlur(backdrop) => Some((
                        backdrop.plan().four_x_levels(),
                        backdrop.plan().two_x_levels(),
                    )),
                    PassKind::Geometry(_) | PassKind::CompositeTarget(_) => None,
                })
                .ok_or(VulkanTestFailure::NoFrames)?;
            assert_eq!((four_x, two_x), (1, 2));
            let steps = four_x + two_x;
            let blur_passes = if steps == 0 { 2 } else { 2 * steps };
            let background_passes = 1;
            let disjoint_glass_passes = 2;
            let encode_passes = 1;
            let expected_passes =
                background_passes + blur_passes + disjoint_glass_passes + encode_passes;
            assert_eq!(
                u64::try_from(frame.completed.metrics.pass_count),
                Ok(u64::from(expected_passes))
            );
            parity_of_drawn(scene, &plan, &frame)?
                .assert_within_bounds(&format!("batched dual glass {edge_mode:?}"));
            Ok(())
        })?;
    }
    Ok(())
}
