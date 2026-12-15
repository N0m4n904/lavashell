// SPDX-License-Identifier: GPL-3.0-only
use super::device_target::HeldTarget;
use super::device_target::PRESENTED_OUTPUT;
use super::{TestDevice, VulkanTestFailure, rounded, with_test_device};
use lavashell_draw::{
    BackdropBlur, BlendMode, BlurEdgeMode, DestinationBlur, DrawError, ExecutionPlan, FramePlanner,
    FrameSession, GradientExtend, GradientKind, GradientSpec, GradientStop, GradientStops, Group,
    InterpolationSpace, LeafDraft, NonNegativeScalar, Paint, PixelExtent, PositiveScalar,
    ProgramCall, RoundedBox, RoundedRect, TimingLabel, UnitInterval, VectorPoint, WorkingColor,
};
use lavashell_draw_glass::{Optics, RoundedLens};
use std::num::NonZeroUsize;
use std::sync::Arc;

const PIXELS_PER_DP: f64 = 0.875;
const WIDTH: f64 = 1280.0;
const HEIGHT: f64 = 720.0;

fn px(dp: f64) -> f64 {
    dp * PIXELS_PER_DP
}

fn solid(r: u8, g: u8, b: u8, a: u8) -> Paint {
    Paint::solid(WorkingColor::from_srgb_u8(r, g, b, a))
}

fn dark_blue_gradient() -> Result<Paint, DrawError> {
    let stop = |position, [r, g, b]: [u8; 3]| {
        Ok::<_, DrawError>(GradientStop::new(
            UnitInterval::new(position)?,
            WorkingColor::from_srgb_u8(r, g, b, 255),
        ))
    };
    let stops = GradientStops::new(stop(0.0, [8, 18, 60])?, vec![stop(1.0, [30, 70, 150])?])?;
    let kind = GradientKind::Linear {
        start: VectorPoint::new(0.0, 0.0)?,
        end: VectorPoint::new(WIDTH / 4.0, HEIGHT)?,
    };
    let spec = GradientSpec::new(kind, stops, GradientExtend::Clamp, InterpolationSpace::Srgb)?;
    Ok(Paint::gradient(Arc::new(spec)))
}

fn glass_lens(island: RoundedRect, halvings: i32) -> Result<ProgramCall<RoundedLens>, DrawError> {
    let scale = 0.5_f64.powi(halvings);
    let optics = Optics {
        refraction: NonNegativeScalar::new(px(24.0) * scale)?,
        dispersion: NonNegativeScalar::new(px(0.5) * scale)?,
        rim: NonNegativeScalar::new(0.24)?,
    };
    let blur = DestinationBlur {
        sigma: PositiveScalar::new(px(4.0) * scale)?,
        edge: BlurEdgeMode::Clamp,
    };
    RoundedLens::call(optics, RoundedBox::of(&island)?, Some(blur))
}

fn blurred_group(blur_dp: f64, blend: BlendMode) -> Result<Group, DrawError> {
    Ok(Group {
        blur: Some(PositiveScalar::new(px(blur_dp))?),
        blend,
        ..Group::with_opacity(UnitInterval::ONE)
    })
}

struct GlowingShapes {
    group: Group,
    shapes: Vec<(RoundedRect, Paint)>,
}

struct ProjectedScreen {
    screen: RoundedRect,
    gradient: Paint,
    icons: Vec<RoundedRect>,
    launcher: Option<BackdropBlur>,
    glows: Vec<GlowingShapes>,
    island: RoundedRect,
    lens: ProgramCall<RoundedLens>,
    halved_lens: ProgramCall<RoundedLens>,
}

impl ProjectedScreen {
    fn new(car_shift: f64, with_launcher: bool) -> Result<Self, DrawError> {
        let icons = (0..12_u8)
            .map(|column| {
                let left = 20.0 + 100.0 * f64::from(column);
                rounded([left, 60.0, left + 60.0, 700.0], 12.0)
            })
            .collect::<Result<_, _>>()?;
        let launcher = BackdropBlur {
            region: rounded([20.0, 20.0, 1260.0, 630.0], px(24.0))?,
            sigma: PositiveScalar::new(px(18.0))?,
            edge_mode: BlurEdgeMode::Clamp,
            tint: Some(WorkingColor::from_srgb_u8(20, 20, 30, 120)),
        };
        let car = |[left, top, right, bottom]: [f64; 4], radius| {
            rounded([left + car_shift, top, right + car_shift, bottom], radius)
        };
        let glow = |blur_dp, blend, shapes| {
            Ok::<_, DrawError>(GlowingShapes {
                group: blurred_group(blur_dp, blend)?,
                shapes,
            })
        };
        let taillight = solid(255, 0, 0, 255);
        let glows = vec![
            glow(
                5.0,
                BlendMode::SrcOver,
                vec![(
                    rounded([0.0, 690.0, WIDTH, 700.0], 4.0)?,
                    solid(60, 200, 255, 200),
                )],
            )?,
            glow(
                9.0,
                BlendMode::Plus,
                vec![(
                    car([560.0, 300.0, 720.0, 420.0], 30.0)?,
                    solid(255, 40, 40, 160),
                )],
            )?,
            glow(
                6.0,
                BlendMode::SrcOver,
                vec![(car([580.0, 410.0, 700.0, 430.0], 8.0)?, solid(0, 0, 0, 200))],
            )?,
            glow(
                4.0,
                BlendMode::SrcOver,
                vec![(
                    car([570.0, 425.0, 710.0, 440.0], 8.0)?,
                    solid(40, 160, 255, 120),
                )],
            )?,
            glow(
                9.0,
                BlendMode::Plus,
                vec![
                    (car([575.0, 380.0, 595.0, 390.0], 3.0)?, taillight.clone()),
                    (car([685.0, 380.0, 705.0, 390.0], 3.0)?, taillight),
                ],
            )?,
        ];
        let island = rounded([340.0, 640.0, 940.0, 710.0], px(32.0))?;
        Ok(Self {
            screen: rounded([0.0, 0.0, WIDTH, HEIGHT], 0.0)?,
            gradient: dark_blue_gradient()?,
            icons,
            launcher: with_launcher.then_some(launcher),
            glows,
            island,
            lens: glass_lens(island, 0)?,
            halved_lens: glass_lens(island, 1)?,
        })
    }

    fn draw(&self, leaf: &mut LeafDraft) {
        leaf.fill_rounded_rect(self.screen, self.gradient.clone());
        for icon in &self.icons {
            leaf.fill_rounded_rect(*icon, solid(200, 120, 60, 255));
        }
        if let Some(launcher) = self.launcher {
            leaf.backdrop_blur(launcher);
        }
        for glow in &self.glows {
            leaf.grouped(glow.group.clone(), |group| {
                for (shape, paint) in &glow.shapes {
                    group.fill_rounded_rect(*shape, paint.clone());
                }
            });
        }
        leaf.timed(TimingLabel::numbered(1), |timed| {
            timed.run_program(self.island, self.lens.clone());
            timed.fill_rounded_rect(self.island, solid(250, 250, 255, 40));
        });
        leaf.discarded(|scratch| {
            scratch.timed(TimingLabel::numbered(2), |timed| {
                timed.run_program(self.island, self.halved_lens.clone());
            });
        });
    }

    fn plan(&self) -> Result<ExecutionPlan, VulkanTestFailure> {
        let mut session = FrameSession::default();
        let mut draft = session.begin(PixelExtent::new(1280, 720)?);
        draft.time_whole_frame(TimingLabel::numbered(3));
        draft.draw(|leaf| self.draw(leaf));
        Ok(FramePlanner::default().plan(draft.finish_borrowed())?)
    }
}

#[test]
fn frames_of_glass_card_and_glow_blurs_drawn_without_waiting_draw_without_reported_errors()
-> Result<(), VulkanTestFailure> {
    let plans = (0..6_u8)
        .map(|step| ProjectedScreen::new(f64::from(step) * 37.0, step % 3 == 0)?.plan())
        .collect::<Result<Vec<_>, _>>()?;
    with_test_device(
        |TestDevice {
             device,
             queue,
             backend,
             reader,
             ..
         }| {
            let extent = PixelExtent::new(1280, 720)?;
            let total_frames = 3 * plans.len();
            let image_count = NonZeroUsize::new(total_frames).ok_or(VulkanTestFailure::NoFrames)?;
            let mut held =
                HeldTarget::new(device, queue, reader, extent, PRESENTED_OUTPUT, [0.0; 4])?
                    .with_image_count(image_count);
            for plan in plans.iter().cycle().take(total_frames) {
                drop(held.draw(|target| backend.execute_plan(&mut target.on(queue), plan))??);
            }
            queue.wait_until_idle()?;
            held.retire(backend);
            Ok(())
        },
    )
}
