// SPDX-License-Identifier: GPL-3.0-only
use super::device_target::{HeldTarget, WORKING_OUTPUT};
use super::{
    DualSourceBlending, TestDevice, VulkanTestFailure, WORKING_STEP_PER_WRITE, draw_planned,
    max_scaled_working_error, on_test_device, parity_on, parity_with_reference, record, rect,
    reference_frame, rounded, with_test_device,
};
use lavashell_draw::{
    AffineTransform, BackdropBlur, BlendMode, BlurEdgeMode, CanvasBackend, Clip, ClipShape,
    ClipSide, CornerRadii, CornerRadius, DrawError, FillRule, FiniteScalar, FramePlanner,
    FrameSession, GradientExtend, GradientKind, GradientSpec, GradientStop, GradientStops, Group,
    InterpolationSpace, LinearRec2020, NonNegativeScalar, OutputColorSpace, Paint, PathCommand,
    PathContour, PathData, PixelExtent, PositiveScalar, RoundedShadow, ShadowInterior, Stroke,
    StrokeCap, StrokeJoin, SweepDirection, UnitInterval, VectorPoint, WorkingColor,
};
use lavashell_test_draw_reference::{
    HostTarget, PixelBuffer, PixelStorage, ReferenceBackend, ReferencePrecision, f16_channels,
};
use std::sync::Arc;

pub(super) const HDR_BOUND: f64 = 0.02;
const PQ_CODE_STEPS: f64 = 1023.0;

pub(super) fn solid(r: u8, g: u8, b: u8, a: u8) -> Paint {
    Paint::solid(WorkingColor::from_srgb_u8(r, g, b, a))
}

fn point(x: f64, y: f64) -> Result<VectorPoint, DrawError> {
    Ok(VectorPoint::new(x, y)?)
}

fn stop(position: f64, [r, g, b, a]: [u8; 4]) -> Result<GradientStop, DrawError> {
    Ok(GradientStop::new(
        UnitInterval::new(position)?,
        WorkingColor::from_srgb_u8(r, g, b, a),
    ))
}

fn stops(first: GradientStop, rest: &[(f64, [u8; 4])]) -> Result<GradientStops, DrawError> {
    let rest = (rest.iter())
        .map(|&(position, color)| stop(position, color))
        .collect::<Result<_, _>>()?;
    GradientStops::new(first, rest)
}

#[test]
fn vulkan_matches_reference_on_rounded_rects_bands_shadows_and_gradients()
-> Result<(), VulkanTestFailure> {
    let card = rounded([18.0, 16.0, 110.0, 66.0], 12.0)?;
    let shadow = RoundedShadow {
        caster: card,
        sigma: PositiveScalar::new(5.0)?,
        color: WorkingColor::from_srgb_u8(0, 0, 0, 160),
        interior: ShadowInterior::Cut,
    };
    let linear = Arc::new(GradientSpec::new(
        GradientKind::Linear {
            start: point(10.0, 76.0)?,
            end: point(118.0, 118.0)?,
        },
        stops(
            stop(0.0, [230, 60, 90, 255])?,
            &[(1.0, [40, 180, 230, 255])],
        )?,
        GradientExtend::Clamp,
        InterpolationSpace::LinearRec2020,
    )?);
    let (outer, inner) = (
        rounded([24.0, 22.0, 104.0, 60.0], 8.0)?,
        rounded([28.0, 26.0, 100.0, 56.0], 4.0)?,
    );
    let gradient_box = rounded([10.0, 76.0, 118.0, 118.0], 10.0)?;
    let mut session = FrameSession::default();
    let scene = record(&mut session, PixelExtent::new(128, 128)?, |draft| {
        draft.draw(|leaf| {
            leaf.rounded_shadow(shadow);
            leaf.fill_rounded_rect(card, solid(235, 240, 248, 255));
            leaf.fill_band(outer, inner, solid(50, 110, 230, 200));
            leaf.fill_rounded_rect(gradient_box, Paint::gradient(linear));
        });
    });
    parity_with_reference(scene)?.assert_within_bounds("cards");
    Ok(())
}

#[test]
fn vulkan_matches_reference_under_nested_rounded_clips() -> Result<(), VulkanTestFailure> {
    let outer_clip = rounded([6.3, 5.7, 58.9, 52.2], 17.0)?;
    let inner_clip = rounded([14.6, 1.0, 63.0, 44.8], 9.5)?;
    let rect_clip = rounded([0.0, 9.4, 50.1, 64.0], 0.0)?;
    let card = rounded([2.2, 3.1, 61.5, 60.4], 13.0)?;
    let mut session = FrameSession::default();
    let scene = record(&mut session, PixelExtent::new(64, 64)?, |draft| {
        draft.draw(|leaf| {
            leaf.clipped(outer_clip, |first| {
                first.clipped(inner_clip, |second| {
                    second.clipped(rect_clip, |third| {
                        third.fill_rounded_rect(card, solid(240, 190, 90, 230));
                    });
                });
            });
        });
    });
    parity_with_reference(scene)?.assert_within_bounds("nested clips");
    Ok(())
}

#[test]
fn vulkan_matches_reference_under_rotation_skew_and_elliptical_corners()
-> Result<(), VulkanTestFailure> {
    let skew = AffineTransform::new([1.0, 0.12, -0.25, 1.0, 9.0, 2.0])?;
    let turn = AffineTransform::translation(24.0, 4.0)?.concat(AffineTransform::rotation(0.7)?)?;
    let corners = CornerRadii::new(
        CornerRadius::elliptical(9.0, 4.0)?,
        CornerRadius::elliptical(3.0, 3.0)?,
        CornerRadius::elliptical(0.0, 0.0)?,
        CornerRadius::elliptical(6.0, 8.0)?,
    );
    let card = lavashell_draw::RoundedRect::new(super::rect(2.0, 4.0, 34.0, 30.0)?, corners);
    let clip = rounded([0.0, 0.0, 30.0, 28.0], 7.0)?;
    let (outer, inner) = (
        rounded([14.0, 14.0, 36.0, 34.0], 8.0)?,
        rounded([18.0, 18.0, 32.0, 30.0], 3.0)?,
    );
    let mut session = FrameSession::default();
    let scene = record(&mut session, PixelExtent::new(56, 56)?, |draft| {
        draft.draw(|leaf| {
            leaf.transformed(skew, |skewed| {
                skewed.clipped(clip, |clipped| {
                    clipped.transformed(turn, |turned| {
                        turned.fill_rounded_rect(card, solid(90, 180, 140, 255));
                    });
                    clipped.fill_band(outer, inner, solid(240, 240, 255, 200));
                });
            });
        });
    });
    parity_with_reference(scene)?.assert_within_bounds("transformed");
    Ok(())
}

#[test]
fn vulkan_draws_overlapping_children_of_a_translucent_group_like_the_reference()
-> Result<(), VulkanTestFailure> {
    let (first, second) = (
        rounded([6.0, 6.5, 34.2, 30.0], 7.0)?,
        rounded([18.7, 14.0, 44.0, 42.3], 7.0)?,
    );
    let half = Group::with_opacity(UnitInterval::new(0.5)?);
    let mut session = FrameSession::default();
    let scene = record(&mut session, PixelExtent::new(48, 48)?, |draft| {
        draft.draw(|leaf| {
            leaf.grouped(half, |group| {
                group.fill_rounded_rect(first, solid(230, 70, 60, 255));
                group.fill_rounded_rect(second, solid(60, 140, 240, 255));
            });
        });
    });
    let plan = FramePlanner::default().plan(scene)?;
    assert_eq!(plan.metrics().offscreen_targets, 1);
    assert_eq!(plan.metrics().folded_groups, 0);
    parity_with_reference(scene)?.assert_within_bounds("group");
    Ok(())
}

#[test]
fn vulkan_matches_reference_in_all_29_blend_modes() -> Result<(), VulkanTestFailure> {
    let base = rounded([2.0, 3.0, 30.0, 22.0], 5.0)?;
    let layer = rounded([5.3, 7.6, 26.7, 29.1], 6.5)?;
    let (child_a, child_b) = (
        rounded([1.4, 12.2, 20.6, 30.5], 0.0)?,
        rounded([11.8, 2.3, 31.0, 19.9], 0.0)?,
    );
    let opacity = UnitInterval::new(0.7)?;
    for dual_source in DualSourceBlending::ALL {
        on_test_device(dual_source, |test_device| {
            for mode in BlendMode::ALL {
                let group = Group {
                    blend: mode,
                    ..Group::with_opacity(opacity)
                };
                let mut session = FrameSession::default();
                let scene = record(&mut session, PixelExtent::new(32, 32)?, |draft| {
                    draft.draw(|leaf| {
                        leaf.fill_rounded_rect(base, solid(90, 200, 120, 170));
                        leaf.fill_rounded_rect(layer, solid(250, 120, 40, 200).with_blend(mode));
                        leaf.grouped(group, |grouped| {
                            grouped.fill_rounded_rect(child_a, solid(40, 90, 250, 220));
                            grouped.fill_rounded_rect(child_b, solid(250, 230, 60, 160));
                        });
                    });
                });
                parity_on(test_device, scene)?
                    .assert_within_bounds(&format!("{mode:?} with {dual_source:?} dual source"));
            }
            Ok(())
        })?;
    }
    Ok(())
}

fn star(center: (f64, f64), outer: f64) -> Result<PathContour, DrawError> {
    let mut commands = Vec::new();
    for step in 0..5_u32 {
        let angle = std::f64::consts::TAU * f64::from(step * 2) / 5.0 - 1.3;
        let vertex = point(
            center.0 + outer * angle.cos(),
            center.1 + outer * angle.sin(),
        )?;
        commands.push(if step == 0 {
            PathCommand::MoveTo(vertex)
        } else {
            PathCommand::LineTo(vertex)
        });
    }
    commands.push(PathCommand::Close);
    Ok(PathContour::new(commands))
}

#[test]
fn vulkan_matches_reference_on_path_fills() -> Result<(), VulkanTestFailure> {
    let stars = Arc::new(PathData::from_contours(vec![
        star((20.3, 21.1), 17.4)?,
        star((26.8, 24.6), 12.9)?,
    ]));
    let blob = Arc::new(PathData::from_contours(vec![PathContour::new(vec![
        PathCommand::MoveTo(point(38.2, 40.7)?),
        PathCommand::CubicTo(point(62.0, 30.1)?, point(70.4, 58.3)?, point(55.6, 61.9)?),
        PathCommand::QuadTo(point(41.3, 66.2)?, point(36.9, 52.4)?),
        PathCommand::Close,
    ])]));
    let fade = Arc::new(GradientSpec::new(
        GradientKind::Linear {
            start: point(36.3, 40.1)?,
            end: point(64.7, 63.2)?,
        },
        stops(
            stop(0.0, [250, 220, 90, 255])?,
            &[(1.0, [90, 40, 200, 200])],
        )?,
        GradientExtend::Clamp,
        InterpolationSpace::Oklab,
    )?);
    let clip = rounded([30.4, 33.3, 66.0, 64.0], 9.0)?;
    let mut session = FrameSession::default();
    let scene = record(&mut session, PixelExtent::new(72, 72)?, |draft| {
        draft.draw(|leaf| {
            leaf.fill_path(
                Arc::clone(&stars),
                FillRule::NonZero,
                solid(240, 90, 70, 230),
            );
            leaf.fill_path(
                Arc::clone(&stars),
                FillRule::EvenOdd,
                solid(60, 200, 230, 140),
            );
            leaf.clipped(clip, |clipped| {
                clipped.fill_path(Arc::clone(&blob), FillRule::NonZero, Paint::gradient(fade));
            });
        });
    });
    parity_with_reference(scene)?.assert_within_bounds("paths");
    Ok(())
}

pub(super) fn rectangle_contour(
    [left, top, right, bottom]: [f64; 4],
) -> Result<PathContour, DrawError> {
    Ok(PathContour::new(vec![
        PathCommand::MoveTo(point(left, top)?),
        PathCommand::LineTo(point(right, top)?),
        PathCommand::LineTo(point(right, bottom)?),
        PathCommand::LineTo(point(left, bottom)?),
        PathCommand::Close,
    ]))
}

#[test]
fn vulkan_matches_reference_on_paths_that_span_many_tiles() -> Result<(), VulkanTestFailure> {
    let silhouette = Arc::new(PathData::from_contours(vec![
        PathContour::new(vec![
            PathCommand::MoveTo(point(3.3, 90.7)?),
            PathCommand::CubicTo(point(40.1, 2.2)?, point(90.6, 140.9)?, point(150.2, 8.4)?),
            PathCommand::CubicTo(
                point(171.5, 60.3)?,
                point(120.8, 118.1)?,
                point(148.7, 133.6)?,
            ),
            PathCommand::QuadTo(point(70.9, 160.4)?, point(3.3, 90.7)?),
            PathCommand::Close,
        ]),
        rectangle_contour([60.6, 49.2, 102.3, 104.9])?,
        star((31.7, 101.3), 22.1)?,
    ]));
    let band = Arc::new(PathData::from_contours(vec![
        rectangle_contour([1.4, 61.8, 154.6, 77.3])?,
        rectangle_contour([153.9, 0.6, 137.2, 139.4])?,
    ]));
    let wave = Arc::new(PathData::from_contours(vec![PathContour::new(vec![
        PathCommand::MoveTo(point(5.9, 20.4)?),
        PathCommand::CubicTo(point(48.3, -10.2)?, point(97.1, 52.6)?, point(152.8, 17.9)?),
        PathCommand::QuadTo(point(110.5, 140.3)?, point(12.6, 128.2)?),
    ])]));
    let stroke = Stroke {
        width: PositiveScalar::new(5.5)?,
        join: StrokeJoin::Round,
        cap: StrokeCap::Round,
    };
    let mut session = FrameSession::default();
    for (rule, side) in FillRule::ALL.into_iter().zip(ClipSide::ALL) {
        let scene = record(&mut session, PixelExtent::new(160, 144)?, |draft| {
            draft.draw(|leaf| {
                leaf.fill_path(Arc::clone(&silhouette), rule, solid(240, 90, 70, 230));
                leaf.fill_path(Arc::clone(&band), rule, solid(60, 200, 230, 140));
                let clip = Clip {
                    shape: ClipShape::Path {
                        path: Arc::clone(&silhouette),
                        rule,
                    },
                    side,
                };
                leaf.clipped(clip, |clipped| {
                    clipped.stroke_path(Arc::clone(&wave), stroke, solid(250, 220, 90, 200));
                });
            });
        });
        parity_with_reference(scene)?
            .assert_within_bounds(&format!("{rule:?} tiled paths under {side:?} clips"));
    }
    Ok(())
}

#[test]
fn vulkan_matches_reference_on_strokes_and_under_path_and_inverse_clips()
-> Result<(), VulkanTestFailure> {
    let stars = Arc::new(PathData::from_contours(vec![star((30.4, 31.2), 24.7)?]));
    let strokes = (StrokeCap::ALL.into_iter().zip([2.5, 4.0, 6.5]))
        .map(|(cap, width)| {
            Ok(Stroke {
                width: PositiveScalar::new(width)?,
                join: StrokeJoin::Round,
                cap,
            })
        })
        .collect::<Result<Vec<_>, DrawError>>()?;
    let open = Arc::new(PathData::from_contours(vec![PathContour::new(vec![
        PathCommand::MoveTo(point(8.3, 54.1)?),
        PathCommand::LineTo(point(24.9, 40.6)?),
        PathCommand::QuadTo(point(40.2, 62.3)?, point(56.7, 44.8)?),
    ])]));
    let card = rounded([4.1, 3.6, 60.2, 59.7], 6.0)?;
    let hole = rounded([18.4, 16.3, 44.9, 46.2], 11.5)?;
    let mut session = FrameSession::default();
    for side in ClipSide::ALL {
        let scene = record(&mut session, PixelExtent::new(64, 64)?, |draft| {
            draft.draw(|leaf| {
                let star_clip = Clip {
                    shape: ClipShape::Path {
                        path: Arc::clone(&stars),
                        rule: FillRule::EvenOdd,
                    },
                    side,
                };
                let hole_clip = Clip {
                    shape: ClipShape::RoundedRect(hole),
                    side,
                };
                leaf.clipped(star_clip, |clipped| {
                    clipped.fill_rounded_rect(card, solid(240, 190, 90, 230));
                });
                leaf.clipped(hole_clip, |clipped| {
                    for stroke in &strokes {
                        clipped.stroke_path(Arc::clone(&open), *stroke, solid(60, 200, 230, 180));
                    }
                });
            });
        });
        parity_with_reference(scene)?.assert_within_bounds(&format!("{side:?} clips"));
    }
    Ok(())
}

#[test]
fn vulkan_matches_reference_on_every_gradient_kind_extend_and_space()
-> Result<(), VulkanTestFailure> {
    let palette = stops(
        stop(0.0, [240, 70, 60, 255])?,
        &[
            (0.35, [250, 210, 80, 230]),
            (0.5, [250, 210, 80, 230]),
            (0.5, [60, 200, 120, 255]),
            (1.0, [70, 90, 240, 180]),
        ],
    )?;
    let kinds = [
        GradientKind::Linear {
            start: point(3.3, 2.1)?,
            end: point(27.9, 9.7)?,
        },
        GradientKind::Radial {
            center: point(16.1, 15.2)?,
            radius: PositiveScalar::new(9.3)?,
        },
        GradientKind::Sweep {
            center: point(15.7, 16.4)?,
            start_angle: FiniteScalar::new(0.4)?,
            span: PositiveScalar::new(4.5)?,
            direction: SweepDirection::Counterclockwise,
        },
        GradientKind::TwoPointConical {
            start_center: point(13.2, 14.1)?,
            start_radius: NonNegativeScalar::new(2.3)?,
            end_center: point(17.6, 16.9)?,
            end_radius: NonNegativeScalar::new(13.7)?,
        },
    ];
    let (outer, inner) = (
        rounded([1.0, 1.0, 31.0, 31.0], 9.0)?,
        rounded([7.4, 6.6, 24.2, 25.3], 4.0)?,
    );
    for kind in kinds {
        for extend in GradientExtend::ALL {
            for space in InterpolationSpace::ALL {
                let spec = Arc::new(GradientSpec::new(kind, palette.clone(), extend, space)?);
                let mut session = FrameSession::default();
                let scene = record(&mut session, PixelExtent::new(32, 32)?, |draft| {
                    draft.draw(|leaf| {
                        leaf.fill_rounded_rect(inner, Paint::gradient(Arc::clone(&spec)));
                        leaf.fill_band(outer, inner, Paint::gradient(spec));
                    });
                });
                parity_with_reference(scene)?
                    .assert_within_bounds(&format!("{kind:?} {extend:?} {space:?}"));
            }
        }
    }
    Ok(())
}

#[test]
fn vulkan_matches_reference_on_backdrop_and_group_blur() -> Result<(), VulkanTestFailure> {
    let bars = [
        rounded([4.0, 4.0, 14.0, 60.0], 3.0)?,
        rounded([22.0, 4.0, 30.0, 60.0], 3.0)?,
        rounded([38.0, 4.0, 52.0, 60.0], 3.0)?,
    ];
    let glass = BackdropBlur {
        region: rounded([8.3, 12.6, 56.4, 30.2], 8.0)?,
        sigma: PositiveScalar::new(0.8)?,
        edge_mode: BlurEdgeMode::Clamp,
        tint: Some(WorkingColor::from_srgb_u8(255, 255, 255, 45)),
    };
    let frost = BackdropBlur {
        region: rounded([10.1, 36.4, 58.7, 58.0], 6.0)?,
        sigma: PositiveScalar::new(9.0)?,
        edge_mode: BlurEdgeMode::Decal,
        tint: None,
    };
    let blurred = Group {
        blur: Some(PositiveScalar::new(5.0)?),
        ..Group::with_opacity(UnitInterval::new(0.8)?)
    };
    let layer = rounded([20.0, 20.0, 44.0, 44.0], 4.0)?;
    let mut session = FrameSession::default();
    let scene = record(&mut session, PixelExtent::new(64, 64)?, |draft| {
        draft.draw(|leaf| {
            leaf.fill_rounded_rect(bars[0], solid(240, 80, 60, 255));
            leaf.fill_rounded_rect(bars[1], solid(70, 220, 110, 255));
            leaf.fill_rounded_rect(bars[2], solid(60, 110, 240, 255));
            leaf.backdrop_blur(glass);
            leaf.backdrop_blur(frost);
            leaf.grouped(blurred, |group| {
                group.fill_rounded_rect(layer, solid(250, 240, 90, 220));
            });
        });
    });
    parity_with_reference(scene)?.assert_within_bounds("blur");
    Ok(())
}

#[test]
fn vulkan_matches_reference_on_fades_that_start_from_below_and_the_isolated_groups_inside()
-> Result<(), VulkanTestFailure> {
    let bars = [
        rounded([4.0, 4.0, 18.0, 60.0], 3.0)?,
        rounded([26.0, 4.0, 40.0, 60.0], 3.0)?,
    ];
    let frost = BackdropBlur {
        region: rounded([8.3, 10.6, 56.4, 52.2], 8.0)?,
        sigma: PositiveScalar::new(3.0)?,
        edge_mode: BlurEdgeMode::Clamp,
        tint: Some(WorkingColor::from_srgb_u8(255, 255, 255, 45)),
    };
    let card = rounded([20.0, 20.0, 44.0, 44.0], 4.0)?;
    let (half, most) = (UnitInterval::new(0.5)?, UnitInterval::new(0.8)?);
    let multiply = Group {
        blend: BlendMode::Multiply,
        ..Group::with_opacity(UnitInterval::ONE)
    };
    let mut session = FrameSession::default();
    let mut draft = session.begin(PixelExtent::new(64, 64)?);
    draft.clear(WorkingColor::from_srgb_u8(18, 22, 30, 120));
    draft.draw(|leaf| {
        leaf.fill_rounded_rect(bars[0], solid(240, 80, 60, 160));
        leaf.fill_rounded_rect(bars[1], solid(70, 220, 110, 200));
        leaf.grouped(Group::with_opacity(most), |outer| {
            outer.fill_rounded_rect(card, solid(60, 110, 240, 150));
            outer.grouped(Group::with_opacity(half), |inner| {
                inner.backdrop_blur(frost);
            });
        });
        leaf.grouped(Group::with_opacity(half), |fade| {
            fade.grouped(multiply, |isolated| {
                isolated.fill_rounded_rect(card, solid(250, 240, 90, 220));
                isolated.backdrop_blur(frost);
            });
        });
    });
    parity_with_reference(draft.finish_borrowed())?.assert_within_bounds("fades from below");
    Ok(())
}

fn hdr_channels(buffer: &PixelBuffer) -> Vec<[f64; 3]> {
    match buffer.storage() {
        PixelStorage::Rgba16F(pixels) => (pixels.iter())
            .map(|bits| {
                let [red, green, blue, _alpha] = f16_channels(*bits);
                [red, green, blue]
            })
            .collect(),
        PixelStorage::Rgb10A2(pixels) => (pixels.iter())
            .map(|pixel| {
                let [r, g, b, _two_bit_alpha] = pixel.codes();
                [r, g, b].map(|code| f64::from(code) / PQ_CODE_STEPS)
            })
            .collect(),
        PixelStorage::Rgba8(pixels) => (pixels.iter())
            .map(|&[r, g, b, _alpha]| [r, g, b].map(|code| f64::from(code) / 255.0))
            .collect(),
    }
}

pub(super) fn max_hdr_error(drawn: &PixelBuffer, reference: &PixelBuffer) -> f64 {
    (hdr_channels(drawn).into_iter().zip(hdr_channels(reference)))
        .flat_map(|(a, b)| a.into_iter().zip(b))
        .map(|(a, b)| (a - b).abs())
        .fold(0.0, f64::max)
}

#[test]
fn vulkan_hdr_scrgb_and_pq_outputs_match_the_reference() -> Result<(), VulkanTestFailure> {
    let bright = WorkingColor::new(LinearRec2020::new(2.5, 1.2, 0.4)?, UnitInterval::ONE);
    let shape = rounded([4.0, 4.0, 28.0, 28.0], 6.0)?;
    let mut session = FrameSession::default();
    let scene = record(&mut session, PixelExtent::new(32, 32)?, |draft| {
        draft.draw(|leaf| leaf.fill_rounded_rect(shape, Paint::solid(bright)));
    });
    for space in [
        OutputColorSpace::ScRgbRgba16F,
        OutputColorSpace::Rec2020PqRgb10A2,
    ] {
        let (_plan, drawn) =
            with_test_device(|test_device| draw_planned(test_device, scene, space))?;
        let reference = reference_frame(ReferencePrecision::ExactF64, scene, space)?;
        let error = max_hdr_error(&drawn.output, &reference.output);
        assert!(
            error < HDR_BOUND,
            "{space:?} differs from the reference by {error}"
        );
    }
    Ok(())
}

#[test]
fn vulkan_keeps_the_pixels_of_a_full_frame_outside_the_damage_of_the_next_and_repaints_the_pixels_inside()
-> Result<(), VulkanTestFailure> {
    let extent = PixelExtent::new(16, 16)?;
    let mut session = FrameSession::default();
    let mut planner = FramePlanner::default();
    let mut draft = session.begin(extent);
    draft.clear(WorkingColor::from_srgb_u8(30, 90, 200, 255));
    let filled = planner.plan(draft.finish_borrowed())?;
    let card = rounded([4.0, 4.0, 12.5, 11.5], 2.0)?;
    let mut draft = session.begin(extent);
    draft.set_damage(rect(3.0, 3.0, 13.0, 13.0)?);
    draft.draw(|leaf| leaf.fill_rounded_rect(card, solid(240, 40, 40, 128)));
    let drawn = planner.plan(draft.finish_borrowed())?;
    let vulkan = with_test_device(|test_device| {
        let TestDevice {
            device,
            queue,
            backend,
            reader,
            ..
        } = test_device;
        let mut held = HeldTarget::new(device, queue, reader, extent, WORKING_OUTPUT, [0.0; 4])?;
        let _filled_frame = held.draw(|t| backend.execute_plan(&mut t.on(queue), &filled))??;
        let _damaged_frame = held.draw(|t| backend.execute_plan(&mut t.on(queue), &drawn))??;
        let working = held.working(reader, queue);
        held.retire(backend);
        working
    })?;
    let mut reference = ReferenceBackend::new(ReferencePrecision::WorkingRgba16F);
    let mut host = HostTarget::new(extent, OutputColorSpace::WorkingRgba16F);
    let _filled_frame = reference.execute_plan(&mut host, &filled)?;
    let _damaged_frame = reference.execute_plan(&mut host, &drawn)?;
    let error = max_scaled_working_error(&vulkan, host.working());
    assert!(
        error <= WORKING_STEP_PER_WRITE * 2.0,
        "the drawn render target differs from the reference by {error}"
    );
    assert_ne!(vulkan.pixel(8, 8), vulkan.pixel(1, 1));
    Ok(())
}

#[test]
fn vulkan_draws_a_frame_whose_backdrop_blurs_need_more_than_256_descriptor_sets()
-> Result<(), VulkanTestFailure> {
    let glass = BackdropBlur {
        region: rounded([4.0, 4.0, 28.0, 28.0], 4.0)?,
        sigma: PositiveScalar::new(0.6)?,
        edge_mode: BlurEdgeMode::Clamp,
        tint: Some(WorkingColor::from_srgb_u8(255, 255, 255, 20)),
    };
    let bar = rounded([10.0, 2.0, 20.0, 30.0], 2.0)?;
    let mut session = FrameSession::default();
    let scene = record(&mut session, PixelExtent::new(32, 32)?, |draft| {
        draft.draw(|leaf| {
            leaf.fill_rounded_rect(bar, solid(240, 80, 60, 255));
            for _ in 0..100 {
                leaf.backdrop_blur(glass);
            }
        });
    });
    parity_with_reference(scene)?.assert_within_bounds("100 backdrop blurs");
    Ok(())
}
