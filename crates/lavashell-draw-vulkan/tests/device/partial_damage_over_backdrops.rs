// SPDX-License-Identifier: GPL-3.0-only
use super::device_target::{DrawnFrame, PairedTarget};
use super::parity::solid;
use super::{
    PARITY_SPACE, TestDevice, VulkanTestFailure, draw_planned, parity_of_drawn, programs, rect,
    rounded, with_test_device,
};
use lavashell_draw::{
    AffineTransform, BackdropBlur, BlendMode, BlurEdgeMode, CanvasBackend, DestinationBlur,
    DrawError, ExecutionPlan, FrameDraft, FramePlanner, FrameSession, Group, LeafDraft,
    NonNegativeScalar, OutputColorSpace, Paint, PixelExtent, PixelRect, PositiveScalar,
    ProgramCall, RoundedBox, RoundedRect, UnitInterval, WorkingColor,
};
use lavashell_draw_glass::{Optics, RoundedLens};
use lavashell_test_draw_reference::{HostTarget, ReferenceBackend, ReferencePrecision};

#[derive(Clone, Copy, Debug)]
struct Shown {
    caret: bool,
    square: u8,
    veil: Option<f64>,
}

struct LockscreenFrame {
    shown: Shown,
    damage: Option<PixelRect>,
}

struct Lockscreen {
    stripes: [(RoundedRect, Paint); 4],
    card: RoundedRect,
    turn: AffineTransform,
    frost: BackdropBlur,
    pill: BackdropBlur,
    lens: RoundedRect,
    glass: ProgramCall<RoundedLens>,
    clip: RoundedRect,
    clipped: BackdropBlur,
    fade: Group,
    faded: BackdropBlur,
    multiplying: Group,
    multiplied: RoundedRect,
    isolated: BackdropBlur,
}

fn extent() -> Result<PixelExtent, DrawError> {
    PixelExtent::new(128, 96)
}

fn caret() -> Result<PixelRect, DrawError> {
    rect(62.0, 40.0, 64.0, 56.0)
}

fn square() -> Result<PixelRect, DrawError> {
    rect(14.0, 64.0, 26.0, 76.0)
}

fn tinted_blur(edges: [f64; 4], radius: f64, sigma: f64) -> Result<BackdropBlur, DrawError> {
    Ok(BackdropBlur {
        region: rounded(edges, radius)?,
        sigma: PositiveScalar::new(sigma)?,
        edge_mode: BlurEdgeMode::Clamp,
        tint: Some(WorkingColor::from_srgb_u8(245, 248, 255, 70)),
    })
}

impl Lockscreen {
    fn new() -> Result<Self, DrawError> {
        let lens = rounded([70.0, 36.0, 104.0, 60.0], 10.0)?;
        let optics = Optics {
            refraction: NonNegativeScalar::new(6.0)?,
            dispersion: NonNegativeScalar::new(2.0)?,
            rim: NonNegativeScalar::new(0.6)?,
        };
        let sight = DestinationBlur {
            sigma: PositiveScalar::new(2.0)?,
            edge: BlurEdgeMode::Clamp,
        };
        Ok(Self {
            stripes: [
                (
                    rounded([0.0, 0.0, 32.0, 96.0], 0.0)?,
                    solid(230, 70, 50, 255),
                ),
                (
                    rounded([32.0, 0.0, 64.0, 96.0], 0.0)?,
                    solid(60, 200, 120, 255),
                ),
                (
                    rounded([64.0, 0.0, 96.0, 96.0], 0.0)?,
                    solid(50, 90, 230, 255),
                ),
                (
                    rounded([96.0, 0.0, 128.0, 96.0], 0.0)?,
                    solid(240, 210, 60, 255),
                ),
            ],
            card: rounded([-14.0, -8.0, 30.0, 10.0], 5.0)?,
            turn: AffineTransform::translation(64.0, 48.0)?
                .concat(AffineTransform::rotation(0.5)?)?,
            frost: tinted_blur([0.0, 0.0, 128.0, 96.0], 0.0, 6.0)?,
            pill: BackdropBlur {
                region: rounded([40.0, 30.0, 70.0, 66.0], 8.0)?,
                sigma: PositiveScalar::new(2.5)?,
                edge_mode: BlurEdgeMode::Clamp,
                tint: None,
            },
            lens,
            glass: RoundedLens::call(optics, RoundedBox::of(&lens)?, Some(sight))?,
            clip: rounded([4.0, 6.0, 22.0, 34.0], 5.0)?,
            clipped: tinted_blur([0.0, 0.0, 128.0, 96.0], 0.0, 2.0)?,
            fade: Group::with_opacity(UnitInterval::new(0.6)?),
            faded: tinted_blur([24.0, 6.0, 52.0, 26.0], 4.0, 2.5)?,
            multiplying: Group {
                blend: BlendMode::Multiply,
                ..Group::with_opacity(UnitInterval::ONE)
            },
            multiplied: rounded([84.0, 66.0, 126.0, 94.0], 0.0)?,
            isolated: tinted_blur([88.0, 70.0, 120.0, 90.0], 4.0, 2.0)?,
        })
    }

    fn record(&self, draft: &mut FrameDraft<'_>, shown: Shown) -> Result<(), DrawError> {
        let veil = shown.veil.map(UnitInterval::new).transpose()?;
        let (caret, square) = (RoundedRect::sharp(caret()?), RoundedRect::sharp(square()?));
        draft.clear(WorkingColor::from_srgb_u8(14, 16, 22, 255));
        draft.draw(|leaf| {
            for (stripe, paint) in &self.stripes {
                leaf.fill_rounded_rect(*stripe, paint.clone());
            }
            leaf.transformed(self.turn, |turned| {
                turned.fill_rounded_rect(self.card, solid(250, 120, 200, 230));
            });
            leaf.fill_rounded_rect(square, solid(shown.square, 40, 200, 255));
            self.record_veil(leaf, veil);
            leaf.backdrop_blur(self.pill);
            leaf.run_program(self.lens, self.glass.clone());
            leaf.clipped(self.clip, |inside| inside.backdrop_blur(self.clipped));
            leaf.grouped(self.fade.clone(), |faded| faded.backdrop_blur(self.faded));
            leaf.grouped(self.multiplying.clone(), |isolated| {
                isolated.fill_rounded_rect(self.multiplied, solid(240, 240, 200, 255));
                isolated.backdrop_blur(self.isolated);
            });
            if shown.caret {
                leaf.fill_rounded_rect(caret, solid(255, 255, 255, 255));
            }
        });
        Ok(())
    }

    fn record_veil(&self, leaf: &mut LeafDraft, veil: Option<UnitInterval>) {
        match veil {
            Some(opacity) => leaf.grouped(Group::with_opacity(opacity), |veiled| {
                veiled.backdrop_blur(self.frost);
            }),
            None => leaf.backdrop_blur(self.frost),
        }
    }
}

fn frames() -> Result<Vec<LockscreenFrame>, DrawError> {
    let (caret, square) = (caret()?, square()?);
    let whole = PixelRect::from_extent(extent()?);
    let shown = Shown {
        caret: true,
        square: 120,
        veil: None,
    };
    let damaged = |shown, damage| LockscreenFrame {
        shown,
        damage: Some(damage),
    };
    Ok(vec![
        LockscreenFrame {
            shown,
            damage: None,
        },
        damaged(
            Shown {
                caret: false,
                ..shown
            },
            caret,
        ),
        damaged(shown, caret),
        damaged(
            Shown {
                square: 250,
                ..shown
            },
            square,
        ),
        damaged(
            Shown {
                veil: Some(0.5),
                square: 250,
                ..shown
            },
            whole,
        ),
        damaged(
            Shown {
                veil: Some(0.5),
                square: 250,
                caret: false,
            },
            caret,
        ),
        damaged(
            Shown {
                veil: Some(0.0),
                square: 250,
                ..shown
            },
            whole,
        ),
        damaged(
            Shown {
                veil: Some(0.0),
                square: 30,
                ..shown
            },
            square,
        ),
        damaged(
            Shown {
                veil: Some(0.5),
                square: 30,
                ..shown
            },
            whole,
        ),
        damaged(
            Shown {
                veil: Some(0.5),
                square: 90,
                ..shown
            },
            square,
        ),
    ])
}

pub(super) struct Drawn {
    pub(super) redrawn: Option<PixelRect>,
    pub(super) frame: DrawnFrame,
}

const LOCKSCREEN_SPACE: OutputColorSpace = OutputColorSpace::SrgbRgba8;

trait LockscreenPainter {
    type Target;

    fn open_target(&mut self) -> Result<Self::Target, VulkanTestFailure>;

    fn draw(
        &mut self,
        target: &mut Self::Target,
        plan: &ExecutionPlan,
    ) -> Result<DrawnFrame, VulkanTestFailure>;

    fn retire(&mut self, target: Self::Target);
}

impl LockscreenPainter for TestDevice {
    type Target = PairedTarget;

    fn open_target(&mut self) -> Result<PairedTarget, VulkanTestFailure> {
        self.paired_target(extent()?, LOCKSCREEN_SPACE)
    }

    fn draw(
        &mut self,
        target: &mut PairedTarget,
        plan: &ExecutionPlan,
    ) -> Result<DrawnFrame, VulkanTestFailure> {
        target.draw(&mut self.backend, &mut self.queue, &mut self.reader, plan)
    }

    fn retire(&mut self, target: PairedTarget) {
        target.retire(&mut self.backend);
    }
}

impl LockscreenPainter for ReferenceBackend {
    type Target = HostTarget;

    fn open_target(&mut self) -> Result<HostTarget, VulkanTestFailure> {
        Ok(HostTarget::new(extent()?, LOCKSCREEN_SPACE))
    }

    fn draw(
        &mut self,
        target: &mut HostTarget,
        plan: &ExecutionPlan,
    ) -> Result<DrawnFrame, VulkanTestFailure> {
        let completed = self.execute_plan(target, plan)?;
        Ok(DrawnFrame {
            completed,
            output: target.output().clone(),
            working: target.working().clone(),
        })
    }

    fn retire(&mut self, target: HostTarget) {
        CanvasBackend::<HostTarget>::retire(self, target.key());
    }
}

fn draw_frame<Painter: LockscreenPainter>(
    painter: &mut Painter,
    lockscreen: &Lockscreen,
    planner: &mut FramePlanner,
    target: &mut Painter::Target,
    shown: Shown,
    damage: Option<PixelRect>,
) -> Result<Drawn, VulkanTestFailure> {
    let mut session = FrameSession::default();
    let mut draft = session.begin(extent()?);
    lockscreen.record(&mut draft, shown)?;
    if let Some(damage) = damage {
        draft.set_damage(damage);
    }
    let plan = planner.plan(draft.finish_borrowed())?;
    let frame = painter.draw(target, &plan)?;
    Ok(Drawn {
        redrawn: plan.scissor(),
        frame,
    })
}

fn draw_repainted_frames(
    painter: &mut impl LockscreenPainter,
    frames: &[LockscreenFrame],
) -> Result<Vec<Drawn>, VulkanTestFailure> {
    let lockscreen = Lockscreen::new()?;
    let mut planner = FramePlanner::default();
    let mut target = painter.open_target()?;
    let drawn = (frames.iter())
        .map(|frame| {
            draw_frame(
                painter,
                &lockscreen,
                &mut planner,
                &mut target,
                frame.shown,
                frame.damage,
            )
        })
        .collect();
    painter.retire(target);
    drawn
}

fn draw_fresh_frames(
    painter: &mut impl LockscreenPainter,
    frames: &[LockscreenFrame],
) -> Result<Vec<Drawn>, VulkanTestFailure> {
    let lockscreen = Lockscreen::new()?;
    (frames.iter())
        .map(|frame| {
            let mut target = painter.open_target()?;
            let drawn = draw_frame(
                painter,
                &lockscreen,
                &mut FramePlanner::default(),
                &mut target,
                frame.shown,
                None,
            );
            painter.retire(target);
            drawn
        })
        .collect()
}

pub(super) fn assert_repainted_like_fresh(
    repainted: &[Drawn],
    fresh: &[Drawn],
) -> Result<(), VulkanTestFailure> {
    for (at, (repainted, fresh)) in repainted.iter().zip(fresh).enumerate() {
        assert_eq!(
            repainted.frame.output, fresh.frame.output,
            "output of frame {at}"
        );
        let (repainted_working, fresh_working) = (&repainted.frame.working, &fresh.frame.working);
        let redrawn = (repainted.redrawn)
            .and_then(|redrawn| redrawn.pixel_range(fresh_working.extent()))
            .ok_or(VulkanTestFailure::NothingRedrawn)?;
        for (x, y) in redrawn.pixels() {
            assert_eq!(
                repainted_working.pixel(x, y),
                fresh_working.pixel(x, y),
                "working pixel ({x}, {y}) of frame {at}"
            );
        }
    }
    Ok(())
}

fn assert_carets_redraw_a_small_region(
    repainted: &[Drawn],
    frames: &[LockscreenFrame],
) -> Result<(), VulkanTestFailure> {
    let whole = PixelRect::from_extent(extent()?);
    let caret = caret()?;
    for (drawn, frame) in repainted.iter().zip(frames) {
        if frame.damage == Some(caret) {
            let redrawn = drawn.redrawn.ok_or(VulkanTestFailure::NothingRedrawn)?;
            assert_ne!(redrawn, whole);
            assert_eq!(redrawn.union(caret), redrawn);
        }
    }
    Ok(())
}

#[test]
fn vulkan_frames_repainted_inside_their_damage_over_backdrops_and_glass_match_fresh_frames()
-> Result<(), VulkanTestFailure> {
    let frames = frames()?;
    let (repainted, fresh) = with_test_device(|test_device| {
        Ok((
            draw_repainted_frames(test_device, &frames)?,
            draw_fresh_frames(test_device, &frames)?,
        ))
    })?;
    assert_repainted_like_fresh(&repainted, &fresh)?;
    assert_carets_redraw_a_small_region(&repainted, &frames)?;
    Ok(())
}

fn assert_reference_repaints_like_fresh(
    precision: ReferencePrecision,
) -> Result<(), VulkanTestFailure> {
    let frames = frames()?;
    let programs = programs::reference_programs()?;
    let mut repainting = ReferenceBackend::with_programs(precision, programs.clone());
    let repainted = draw_repainted_frames(&mut repainting, &frames)?;
    let mut fresh = ReferenceBackend::with_programs(precision, programs);
    let fresh = draw_fresh_frames(&mut fresh, &frames)?;
    assert_repainted_like_fresh(&repainted, &fresh)?;
    assert_carets_redraw_a_small_region(&repainted, &frames)
}

#[test]
fn exact_reference_frames_repainted_inside_their_damage_over_backdrops_and_glass_match_fresh_frames()
-> Result<(), VulkanTestFailure> {
    assert_reference_repaints_like_fresh(ReferencePrecision::ExactF64)
}

#[test]
fn rgba16f_reference_frames_repainted_inside_their_damage_over_backdrops_and_glass_match_fresh_frames()
-> Result<(), VulkanTestFailure> {
    assert_reference_repaints_like_fresh(ReferencePrecision::WorkingRgba16F)
}

#[test]
fn vulkan_matches_reference_on_each_frame_of_the_lockscreen() -> Result<(), VulkanTestFailure> {
    let extent = extent()?;
    let lockscreen = Lockscreen::new()?;
    with_test_device(|test_device| {
        for LockscreenFrame { shown, .. } in frames()? {
            let mut session = FrameSession::default();
            let mut draft = session.begin(extent);
            lockscreen.record(&mut draft, shown)?;
            let scene = draft.finish_borrowed();
            let (plan, drawn) = draw_planned(test_device, scene, PARITY_SPACE)?;
            parity_of_drawn(scene, &plan, &drawn)?
                .assert_within_bounds(&format!("lockscreen {shown:?}"));
        }
        Ok(())
    })
}

fn ticker() -> Result<PixelRect, DrawError> {
    rect(30.0, 40.0, 36.0, 56.0)
}

fn record_frosted_fade(draft: &mut FrameDraft<'_>, ticker_shade: u8) -> Result<(), DrawError> {
    let lockscreen = Lockscreen::new()?;
    let fade = Group::with_opacity(UnitInterval::new(0.6)?);
    let card = rounded([8.0, 8.0, 120.0, 88.0], 6.0)?;
    let frost = tinted_blur([84.0, 14.0, 116.0, 40.0], 4.0, 3.0)?;
    let ticker = RoundedRect::sharp(ticker()?);
    draft.clear(WorkingColor::from_srgb_u8(14, 16, 22, 255));
    draft.draw(|leaf| {
        for (stripe, paint) in &lockscreen.stripes {
            leaf.fill_rounded_rect(*stripe, paint.clone());
        }
        leaf.grouped(fade, |faded| {
            faded.fill_rounded_rect(card, solid(240, 236, 220, 200));
            faded.backdrop_blur(frost);
            faded.fill_rounded_rect(ticker, solid(ticker_shade, 60, 90, 255));
        });
    });
    Ok(())
}

fn draw_frosted_fade<Painter: LockscreenPainter>(
    painter: &mut Painter,
    planner: &mut FramePlanner,
    target: &mut Painter::Target,
    ticker_shade: u8,
    damage: Option<PixelRect>,
) -> Result<Drawn, VulkanTestFailure> {
    let mut session = FrameSession::default();
    let mut draft = session.begin(extent()?);
    record_frosted_fade(&mut draft, ticker_shade)?;
    if let Some(damage) = damage {
        draft.set_damage(damage);
    }
    let plan = planner.plan(draft.finish_borrowed())?;
    let frame = painter.draw(target, &plan)?;
    Ok(Drawn {
        redrawn: plan.scissor(),
        frame,
    })
}

const TICKER_SHADES: [u8; 2] = [40, 220];

fn repaint_frosted_fade(
    painter: &mut impl LockscreenPainter,
) -> Result<Vec<Drawn>, VulkanTestFailure> {
    let mut planner = FramePlanner::default();
    let mut target = painter.open_target()?;
    let [first, damaged] = TICKER_SHADES;
    let repainted = [(first, None), (damaged, Some(ticker()?))]
        .into_iter()
        .map(|(shade, damage)| draw_frosted_fade(painter, &mut planner, &mut target, shade, damage))
        .collect();
    painter.retire(target);
    repainted
}

fn draw_fresh_frosted_fades(
    painter: &mut impl LockscreenPainter,
) -> Result<Vec<Drawn>, VulkanTestFailure> {
    (TICKER_SHADES.into_iter())
        .map(|shade| {
            let mut target = painter.open_target()?;
            let drawn = draw_frosted_fade(
                painter,
                &mut FramePlanner::default(),
                &mut target,
                shade,
                None,
            );
            painter.retire(target);
            drawn
        })
        .collect()
}

#[test]
fn vulkan_repaints_a_damaged_fade_whose_backdrop_reach_passes_the_damage_like_a_fresh_frame()
-> Result<(), VulkanTestFailure> {
    let (repainted, fresh) = with_test_device(|test_device| {
        Ok((
            repaint_frosted_fade(test_device)?,
            draw_fresh_frosted_fades(test_device)?,
        ))
    })?;
    assert_eq!(repainted[1].redrawn, Some(ticker()?));
    assert_repainted_like_fresh(&repainted, &fresh)
}
