// SPDX-License-Identifier: GPL-3.0-only
use super::device_target::{DrawnFrame, PairedTarget};
use super::{TestDevice, VulkanTestFailure, parity_of_drawn, rect, rounded, with_test_device};
use lavashell_draw::{
    AffineTransform, BackdropBlur, BlendMode, BlurEdgeMode, DrawError, ExecutionPlan, FillRule,
    FrameDraft, FramePlanner, FrameSession, Group, OutputColorSpace, Paint, PathCommand,
    PathContour, PathData, PixelExtent, PixelRect, PositiveScalar, UnitInterval, VectorPoint,
    WorkingColor,
};
use std::sync::Arc;

pub(crate) const EXTENT: [u32; 2] = [56, 56];

pub(crate) fn damage() -> Result<PixelRect, DrawError> {
    rect(10.3, 12.7, 40.6, 38.2)
}

pub(crate) fn record_blurred_scene(draft: &mut FrameDraft<'_>, shade: u8) -> Result<(), DrawError> {
    let turn = AffineTransform::translation(24.0, 4.0)?.concat(AffineTransform::rotation(0.7)?)?;
    let card = rounded([2.0, 4.0, 34.0, 30.0], 6.0)?;
    let clip = rounded([0.0, 0.0, 30.0, 28.0], 7.0)?;
    let (outer, inner) = (
        rounded([14.0, 14.0, 36.0, 34.0], 8.0)?,
        rounded([18.0, 18.0, 32.0, 30.0], 3.0)?,
    );
    let star = Arc::new(PathData::from_contours(vec![PathContour::new(vec![
        PathCommand::MoveTo(VectorPoint::new(4.0, 40.0)?),
        PathCommand::LineTo(VectorPoint::new(30.0, 26.0)?),
        PathCommand::QuadTo(VectorPoint::new(40.0, 46.0)?, VectorPoint::new(10.0, 28.0)?),
        PathCommand::LineTo(VectorPoint::new(26.0, 46.0)?),
        PathCommand::Close,
    ])]));
    let group = Group::with_opacity(UnitInterval::new(0.7)?);
    let blurred = Group {
        blur: Some(PositiveScalar::new(2.5)?),
        ..Group::with_opacity(UnitInterval::new(0.85)?)
    };
    let backdrop = BackdropBlur {
        region: rounded([16.0, 8.0, 44.0, 30.0], 5.0)?,
        sigma: PositiveScalar::new(2.0)?,
        edge_mode: BlurEdgeMode::Decal,
        tint: Some(WorkingColor::from_srgb_u8(255, 240, 220, 60)),
    };
    let fill = Paint::solid(WorkingColor::from_srgb_u8(shade, 180, 140, 255));
    let glaze =
        Paint::solid(WorkingColor::from_srgb_u8(240, 240, 255, 200)).with_blend(BlendMode::Overlay);
    let ink = Paint::solid(WorkingColor::from_srgb_u8(30, 60, shade, 210));
    draft.clear(WorkingColor::from_srgb_u8(30, 35, 45, 255));
    draft.draw(|leaf| {
        leaf.clipped(clip, |clipped| {
            clipped.transformed(turn, |turned| turned.fill_rounded_rect(card, fill.clone()));
            clipped.fill_band(outer, inner, glaze.clone());
        });
        leaf.grouped(group, |grouped| {
            grouped.fill_path(Arc::clone(&star), FillRule::EvenOdd, ink.clone());
            grouped.fill_rounded_rect(card, ink.clone());
        });
        leaf.grouped(blurred, |grouped| {
            grouped.fill_rounded_rect(inner, fill.clone());
        });
        leaf.backdrop_blur(backdrop);
    });
    Ok(())
}

pub(crate) fn blurred_scene_plan(
    shade: u8,
    damage: Option<PixelRect>,
) -> Result<ExecutionPlan, VulkanTestFailure> {
    let [width, height] = EXTENT;
    let mut session = FrameSession::default();
    let mut draft = session.begin(PixelExtent::new(width, height)?);
    record_blurred_scene(&mut draft, shade)?;
    if let Some(damage) = damage {
        draft.set_damage(damage);
    }
    Ok(FramePlanner::default().plan(draft.finish_borrowed())?)
}

fn blurred_scene_target(test_device: &mut TestDevice) -> Result<PairedTarget, VulkanTestFailure> {
    let [width, height] = EXTENT;
    PairedTarget::new(
        &test_device.device,
        &mut test_device.queue,
        &mut test_device.reader,
        PixelExtent::new(width, height)?,
        OutputColorSpace::SrgbRgba8,
    )
}

fn full_repaint(test_device: &mut TestDevice, shade: u8) -> Result<DrawnFrame, VulkanTestFailure> {
    let mut target = blurred_scene_target(test_device)?;
    let full = target.draw(
        &mut test_device.backend,
        &mut test_device.queue,
        &mut test_device.reader,
        &blurred_scene_plan(shade, None)?,
    );
    target.retire(&mut test_device.backend);
    full
}

#[test]
fn vulkan_partial_repaint_matches_full_repaint_inside_the_damage() -> Result<(), VulkanTestFailure>
{
    let [width, height] = EXTENT;
    let extent = PixelExtent::new(width, height)?;
    let partial_plan = blurred_scene_plan(90, Some(damage()?))?;
    let redrawn = partial_plan.scissor();
    let (full, before, partial) = with_test_device(|test_device| {
        let full = full_repaint(test_device, 90)?;
        let mut target = blurred_scene_target(test_device)?;
        let TestDevice {
            backend,
            queue,
            reader,
            ..
        } = test_device;
        let before = target.draw(backend, queue, reader, &blurred_scene_plan(200, None)?);
        let partial = target.draw(backend, queue, reader, &partial_plan);
        target.retire(backend);
        Ok((full, before?, partial?))
    })?;
    let (full_working, full_output) = (&full.working, &full.output);
    let before = &before.output;
    let (partial_working, partial_output) = (&partial.working, &partial.output);
    let mut changed = 0_usize;
    for (x, y) in extent.pixels() {
        let inside = redrawn.is_some_and(|redrawn| redrawn.overlaps(PixelRect::pixel(x, y)));
        let expected = if inside { full_output } else { before };
        assert_eq!(
            partial_output.pixel_rgba8(x, y)?,
            expected.pixel_rgba8(x, y)?,
            "({x}, {y}) inside={inside}"
        );
        if inside {
            assert_eq!(
                partial_working.pixel(x, y),
                full_working.pixel(x, y),
                "working pixel ({x}, {y})"
            );
            changed += usize::from(full_output.pixel_rgba8(x, y)? != before.pixel_rgba8(x, y)?);
        }
    }
    assert!(
        changed > 100,
        "the two frames differ in only {changed} damaged pixels"
    );
    Ok(())
}

fn record_bright_group(draft: &mut FrameDraft<'_>) -> Result<(), DrawError> {
    let everywhere = rounded([0.0, 0.0, 56.0, 56.0], 0.0)?;
    let opacity = UnitInterval::new(0.99)?;
    draft.clear(WorkingColor::from_srgb_u8(30, 35, 45, 255));
    draft.draw(|leaf| {
        let white = Paint::solid(WorkingColor::from_srgb_u8(255, 255, 255, 255));
        leaf.grouped(Group::with_opacity(opacity), |overlapping| {
            overlapping.fill_rounded_rect(everywhere, white.clone());
            overlapping.fill_rounded_rect(everywhere, white);
        });
    });
    Ok(())
}

fn record_small_blurred_group(draft: &mut FrameDraft<'_>) -> Result<(), DrawError> {
    let card = rounded([20.0, 22.0, 34.0, 30.0], 3.0)?;
    let blurred = Group {
        blur: Some(PositiveScalar::new(4.0)?),
        ..Group::with_opacity(UnitInterval::new(0.9)?)
    };
    draft.clear(WorkingColor::from_srgb_u8(30, 35, 45, 255));
    draft.draw(|leaf| {
        leaf.grouped(blurred, |grouped| {
            grouped.fill_rounded_rect(
                card,
                Paint::solid(WorkingColor::from_srgb_u8(40, 90, 200, 255)),
            );
        });
    });
    Ok(())
}

#[test]
fn bright_texels_left_in_an_offscreen_target_by_one_frame_do_not_reach_the_next()
-> Result<(), VulkanTestFailure> {
    let [width, height] = EXTENT;
    let extent = PixelExtent::new(width, height)?;
    let mut session = FrameSession::default();
    let mut planner = FramePlanner::default();
    let mut draft = session.begin(extent);
    record_bright_group(&mut draft)?;
    let bright = planner.plan(draft.finish_borrowed())?;
    let mut draft = session.begin(extent);
    record_small_blurred_group(&mut draft)?;
    let scene = draft.finish_borrowed();
    let blurred = planner.plan(scene)?;
    let space = OutputColorSpace::SrgbRgba8;
    let drawn = with_test_device(
        |TestDevice {
             device,
             queue,
             backend,
             reader,
             ..
         }| {
            let mut target = PairedTarget::new(device, queue, reader, extent, space)?;
            let bright_frame = target.draw(backend, queue, reader, &bright);
            let drawn = bright_frame
                .and_then(|_bright_frame| target.draw(backend, queue, reader, &blurred));
            target.retire(backend);
            drawn
        },
    )?;
    parity_of_drawn(scene, &blurred, &drawn)?
        .assert_within_bounds("blurred group after a bright group");
    Ok(())
}
