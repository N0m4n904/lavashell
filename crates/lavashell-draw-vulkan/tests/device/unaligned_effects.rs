// SPDX-License-Identifier: GPL-3.0-only
use super::device_target::{HeldTarget, WORKING_OUTPUT};
use super::parity::solid;
use super::{
    RenderAreas, TestDevice, VulkanTestFailure, on_test_device_with_render_areas, parity_on,
    record, rect, rounded,
};
use lavashell_draw::{
    BackdropBlur, BlendMode, BlurEdgeMode, DrawError, ExecutionPlan, FramePlanner, FrameSession,
    Group, LeafDraft, PixelExtent, PositiveScalar, RoundedRect, UnitInterval, WorkingColor,
    WorkingImage,
};

const WIDTH: u32 = 160;
const HEIGHT: u32 = 128;
const UNALIGNED_REGION: [f64; 4] = [13.0, 17.0, 126.0, 96.0];

fn extent() -> Result<PixelExtent, DrawError> {
    PixelExtent::new(WIDTH, HEIGHT)
}

struct UnalignedEffects {
    bars: Vec<RoundedRect>,
    glass: BackdropBlur,
    glow: Group,
    car: RoundedRect,
    fade: Group,
    frost: BackdropBlur,
    overlay: Group,
    tint: RoundedRect,
}

impl UnalignedEffects {
    fn new(car_shift: f64) -> Result<Self, DrawError> {
        let bars = (0..9_u8)
            .map(|column| {
                let left = 3.0 + 17.0 * f64::from(column);
                rounded([left, 5.0, left + 9.0, 123.0], 3.0)
            })
            .collect::<Result<_, _>>()?;
        Ok(Self {
            bars,
            glass: BackdropBlur {
                region: rounded(UNALIGNED_REGION, 9.0)?,
                sigma: PositiveScalar::new(3.0)?,
                edge_mode: BlurEdgeMode::Clamp,
                tint: Some(WorkingColor::from_srgb_u8(20, 20, 30, 90)),
            },
            glow: Group {
                blur: Some(PositiveScalar::new(2.5)?),
                blend: BlendMode::Plus,
                ..Group::with_opacity(UnitInterval::ONE)
            },
            car: rounded([61.0 + car_shift, 47.0, 79.0 + car_shift, 59.0], 4.0)?,
            fade: Group::with_opacity(UnitInterval::new(0.6)?),
            frost: BackdropBlur {
                region: rounded([29.0, 41.0, 101.0, 77.0], 7.0)?,
                sigma: PositiveScalar::new(5.0)?,
                edge_mode: BlurEdgeMode::Decal,
                tint: None,
            },
            overlay: Group {
                blend: BlendMode::Overlay,
                ..Group::with_opacity(UnitInterval::ONE)
            },
            tint: rounded([37.0, 63.0, 117.0, 89.0], 5.0)?,
        })
    }

    fn draw(&self, leaf: &mut LeafDraft) {
        for (index, bar) in (0_u8..).zip(&self.bars) {
            leaf.fill_rounded_rect(*bar, solid(240 - 20 * index, 60 + 18 * index, 90, 255));
        }
        leaf.backdrop_blur(self.glass);
        leaf.grouped(self.glow.clone(), |glow| {
            glow.fill_rounded_rect(self.car, solid(255, 40, 40, 200));
        });
        leaf.grouped(self.fade.clone(), |fade| fade.backdrop_blur(self.frost));
        leaf.grouped(self.overlay.clone(), |overlay| {
            overlay.fill_rounded_rect(self.tint, solid(90, 200, 250, 180));
        });
    }

    fn plan(&self, planner: &mut FramePlanner, damaged: bool) -> Result<ExecutionPlan, DrawError> {
        let mut session = FrameSession::default();
        let mut draft = session.begin(extent()?);
        draft.clear(WorkingColor::from_srgb_u8(18, 22, 30, 255));
        if damaged {
            let [min_x, min_y, max_x, max_y] = UNALIGNED_REGION;
            draft.set_damage(rect(min_x, min_y, max_x, max_y)?);
        }
        draft.draw(|leaf| self.draw(leaf));
        planner.plan(draft.finish_borrowed())
    }
}

fn frames_on_one_target(
    TestDevice {
        device,
        queue,
        backend,
        reader,
        ..
    }: &mut TestDevice,
    plans: &[&ExecutionPlan],
) -> Result<Vec<WorkingImage>, VulkanTestFailure> {
    let mut held = HeldTarget::new(device, queue, reader, extent()?, WORKING_OUTPUT, [0.0; 4])?;
    let frames = (plans.iter())
        .map(|plan| {
            let _drawn_frame =
                held.draw(|target| backend.execute_plan(&mut target.on(queue), plan))??;
            held.working(reader, queue)
        })
        .collect();
    held.retire(backend);
    frames
}

fn frames_with_render_areas(
    render_areas: RenderAreas,
    plans: &[&ExecutionPlan],
) -> Result<Vec<WorkingImage>, VulkanTestFailure> {
    on_test_device_with_render_areas(render_areas, |test_device| {
        frames_on_one_target(test_device, plans)
    })
}

#[test]
fn backdrop_glow_fade_and_destination_reads_over_unaligned_regions_match_the_reference()
-> Result<(), VulkanTestFailure> {
    let effects = UnalignedEffects::new(0.0)?;
    let mut session = FrameSession::default();
    let scene = record(&mut session, extent()?, |draft| {
        draft.draw(|leaf| effects.draw(leaf));
    });
    for render_areas in RenderAreas::ALL {
        on_test_device_with_render_areas(render_areas, |test_device| {
            parity_on(test_device, scene)
        })?
        .assert_within_bounds(&format!("unaligned effects on {render_areas:?}"));
    }
    Ok(())
}

#[test]
fn frames_over_unaligned_regions_draw_the_same_pixels_whatever_the_surface_images_held_before()
-> Result<(), VulkanTestFailure> {
    let mut planner = FramePlanner::default();
    let still = UnalignedEffects::new(0.0)?.plan(&mut planner, false)?;
    let moved = UnalignedEffects::new(23.0)?.plan(&mut planner, false)?;
    for render_areas in RenderAreas::ALL {
        let frames =
            frames_with_render_areas(render_areas, &[&still, &moved, &still, &still, &moved])?;
        assert_ne!(frames[0], frames[1], "{render_areas:?}");
        assert_eq!(frames[0], frames[2], "{render_areas:?}");
        assert_eq!(frames[0], frames[3], "{render_areas:?}");
        assert_eq!(frames[1], frames[4], "{render_areas:?}");
    }
    Ok(())
}

#[test]
fn a_frame_damaged_over_an_unaligned_region_draws_the_pixels_of_a_whole_frame()
-> Result<(), VulkanTestFailure> {
    let mut planner = FramePlanner::default();
    let still = UnalignedEffects::new(0.0)?.plan(&mut planner, false)?;
    let moved = UnalignedEffects::new(11.0)?;
    let damaged = moved.plan(&mut planner, true)?;
    let whole = moved.plan(&mut planner, false)?;
    for render_areas in RenderAreas::ALL {
        let repainted = frames_with_render_areas(render_areas, &[&still, &damaged])?;
        let drawn = frames_with_render_areas(render_areas, &[&whole])?;
        assert_ne!(repainted[0], repainted[1], "{render_areas:?}");
        assert_eq!(repainted[1], drawn[0], "{render_areas:?}");
    }
    Ok(())
}

#[test]
fn frames_over_unaligned_regions_draw_the_same_pixels_on_forced_32_by_16_tiles_as_on_the_reported_granularity()
-> Result<(), VulkanTestFailure> {
    let mut planner = FramePlanner::default();
    let still = UnalignedEffects::new(0.0)?.plan(&mut planner, false)?;
    let moved = UnalignedEffects::new(11.0)?;
    let damaged = moved.plan(&mut planner, true)?;
    let whole = moved.plan(&mut planner, false)?;
    let plans = [&still, &damaged, &whole, &still];
    assert_eq!(
        frames_with_render_areas(RenderAreas::Reported, &plans)?,
        frames_with_render_areas(RenderAreas::ForcedTo32By16Tiles, &plans)?
    );
    Ok(())
}
