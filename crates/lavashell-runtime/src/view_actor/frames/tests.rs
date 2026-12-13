// SPDX-License-Identifier: GPL-3.0-only
use super::*;
use crate::shape::SurfaceShape;
use crate::test_error::{TestError, TestResult};
use lavashell_core::geometry::{PixelScale, PixelSize, ScaledViewport, Size, Viewport};
use lavashell_core::units::{Density, Dp, DpExt};
use lavashell_core::view::ViewStats;
use lavashell_platform::SurfaceContents;

fn sample_scaled_viewport() -> TestResult<ScaledViewport> {
    let viewport = Viewport::new(Size::new(40.dp(), 30.dp()), Density::ONE);
    Ok(ScaledViewport {
        viewport,
        scale: PixelScale::filling(viewport, PixelSize::new(40, 30))?,
    })
}

#[test]
fn contents_drawn_at_one_scale_are_outdated_at_another_scale_of_the_same_buffer() -> TestResult {
    let viewport = Viewport::new(Size::new(40.dp(), 30.dp()), Density::ONE);
    let buffer = PixelSize::new(64, 30);
    let drawn = ScaledViewport {
        viewport,
        scale: PixelScale::filling(viewport, buffer)?,
    };
    let wider = Viewport::new(Size::new(Dp::new(40.1), 30.dp()), Density::ONE);
    let rescaled = ScaledViewport {
        scale: PixelScale::filling(wider, buffer)?,
        ..drawn
    };
    assert_eq!(rescaled.buffer_size()?, drawn.buffer_size()?);
    let mut surface = ViewSurface::new(SurfaceShape::default(), 0);
    let _no_frame_was_drawing =
        surface.finish_drawing(drawn, SurfaceContents::Current, FrameTime::default());
    assert_eq!(surface.contents(drawn), SurfaceContents::Current);
    assert_eq!(surface.contents(rescaled), SurfaceContents::Outdated);
    Ok(())
}

#[test]
fn a_composed_frame_goes_with_the_first_state_commit_after_it_and_no_later_one() -> TestResult {
    let scaled_viewport = sample_scaled_viewport()?;
    let viewport = scaled_viewport.viewport;
    let timing = FrameTime {
        sequence: 7,
        ..FrameTime::default()
    };
    let mut surface = ViewSurface::new(SurfaceShape::default(), 0);
    surface.composed = Some(FrameStart {
        compose_work: ComposeWork::Finished(Duration::ZERO),
        view_cpu: None,
        view_stats: ViewStats::default(),
        timing,
        scaled_viewport,
        panel_frames: PanelFrames::Drawn,
    });
    let mut commit_state = || {
        surface.start_commit(None);
        surface.finish_commit().and_then(|commit| commit.composed)
    };
    let first = commit_state().map(|frame| (frame.timing.sequence, frame.viewport));
    assert_eq!(first, Some((7, viewport)));
    assert!(commit_state().is_none());
    Ok(())
}

#[test]
fn an_overlapping_composed_frame_preserves_drawing_stats_and_observes_once() -> TestResult {
    let scaled_viewport = sample_scaled_viewport()?;
    let first = FrameTime {
        sequence: 1,
        ..FrameTime::default()
    };
    let second = FrameTime {
        sequence: 2,
        ..FrameTime::default()
    };
    let first_stats = ViewStats {
        paints: 1,
        painted_components: 3,
        ..ViewStats::default()
    };
    let second_stats = ViewStats {
        paints: 2,
        painted_components: 5,
        ..ViewStats::default()
    };
    let mut surface = ViewSurface::new(SurfaceShape::default(), 0);
    surface.drawing = Some(DrawingFrame {
        start: FrameStart {
            compose_work: ComposeWork::Finished(Duration::from_millis(2)),
            view_cpu: Some(Ok(Duration::from_millis(2))),
            view_stats: first_stats,
            timing: first,
            scaled_viewport,
            panel_frames: PanelFrames::Drawn,
        },
        compose_duration: Duration::from_millis(2),
        panel: None,
        observed: false,
    });
    let observed_frame = surface
        .mark_drawing_observed()
        .ok_or(TestError::Missing("active drawing frame"))?;
    assert_eq!(observed_frame.timing.sequence, 1);
    assert!(surface.mark_drawing_observed().is_none());
    surface.composed = Some(FrameStart {
        compose_work: ComposeWork::Pending(Duration::from_millis(5)),
        view_cpu: Some(Ok(Duration::from_millis(3))),
        view_stats: second_stats,
        timing: second,
        scaled_viewport,
        panel_frames: PanelFrames::Drawn,
    });
    let (finished, panel) = surface
        .finish_drawing(scaled_viewport, SurfaceContents::Current, first)
        .ok_or(TestError::Missing("finished first frame"))?;
    assert!(panel.is_none());
    assert!(finished.observed);
    assert_eq!(finished.start.timing.sequence, 1);
    assert_eq!(finished.start.view_stats.paints, first_stats.paints);
    assert_eq!(
        finished.start.view_stats.painted_components,
        first_stats.painted_components
    );
    assert_eq!(surface.composed.map(|start| start.timing.sequence), Some(2));
    Ok(())
}

#[test]
fn compose_duration_freezes_at_finish_compose_and_excludes_wait_before_render() -> TestResult {
    let scaled_viewport = sample_scaled_viewport()?;
    let second = FrameTime {
        sequence: 2,
        ..FrameTime::default()
    };
    let mut surface = ViewSurface::new(SurfaceShape::default(), 0);
    surface.composed = Some(FrameStart {
        compose_work: ComposeWork::Pending(Duration::from_millis(11)),
        view_cpu: Some(Ok(Duration::from_millis(4))),
        view_stats: ViewStats::default(),
        timing: second,
        scaled_viewport,
        panel_frames: PanelFrames::Drawn,
    });
    surface.finish_compose(Some(FrameSequence(1)), Duration::from_millis(13));
    surface.finish_compose(Some(FrameSequence(2)), Duration::from_millis(16));
    let render_started_at = Duration::from_millis(20);
    let (start, compose_duration) = surface.take_for_render(
        second,
        scaled_viewport,
        PanelFrames::Drawn,
        ViewStats::default(),
        render_started_at,
    );
    surface.drawing = Some(DrawingFrame {
        start,
        compose_duration,
        panel: None,
        observed: false,
    });
    let (finished, panel) = surface
        .finish_drawing(scaled_viewport, SurfaceContents::Current, second)
        .ok_or(TestError::Missing("finished second frame"))?;
    assert!(panel.is_none());
    assert_eq!(finished.compose_duration, Duration::from_millis(5));

    let third = FrameTime {
        sequence: 3,
        ..FrameTime::default()
    };
    surface.composed = Some(FrameStart {
        compose_work: ComposeWork::Pending(Duration::from_millis(11)),
        view_cpu: Some(Ok(Duration::from_millis(4))),
        view_stats: ViewStats::default(),
        timing: third,
        scaled_viewport,
        panel_frames: PanelFrames::Drawn,
    });
    let (pending_start, pending_compose_duration) = surface.take_for_render(
        third,
        scaled_viewport,
        PanelFrames::Drawn,
        ViewStats::default(),
        render_started_at,
    );
    assert_eq!(pending_start.timing.sequence, 3);
    assert_eq!(pending_compose_duration, Duration::from_millis(9));
    Ok(())
}
