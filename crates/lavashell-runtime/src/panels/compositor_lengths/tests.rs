// SPDX-License-Identifier: GPL-3.0-only
use super::*;
use crate::test_error::TestError;
use lavashell_core::geometry::Size;
use lavashell_core::panel::{
    AxisPlacement, ContentSize, ExclusiveZone, Extent, LayerLayout, LayerMargins,
};
use lavashell_core::units::{DpExt, FiniteDp};

fn layout() -> LayerLayout {
    LayerLayout {
        margins: LayerMargins::default(),
        horizontal: AxisPlacement::End(Extent::Content),
        vertical: AxisPlacement::Start(Extent::Content),
        exclusive_zone: ExclusiveZone::IgnoreOthers,
    }
}

fn pill(width: f64) -> Result<PanelGeometry, TestError> {
    let content = ContentSize::try_from(Size::new(width.dp(), 48.dp()))?;
    Ok(PanelGeometry::of(layout(), content))
}

fn width(lengths: &CompositorLengths, requested: PanelGeometry) -> Option<Dp> {
    lengths.answered(RequestedExtents::of(requested)).width
}

fn configure_width(lengths: &mut CompositorLengths, width: f64) {
    lengths.configure(Some(width.dp()), Some(48.dp()));
}

#[test]
fn a_configure_answering_the_applied_request_caps_the_length_and_never_widens_it()
-> Result<(), TestError> {
    let mut lengths = CompositorLengths::new(pill(174.0)?);
    configure_width(&mut lengths, 160.0);
    assert_eq!(width(&lengths, pill(174.0)?), Some(160.dp()));
    configure_width(&mut lengths, 200.0);
    assert_eq!(width(&lengths, pill(174.0)?), Some(174.dp()));
    Ok(())
}

#[test]
fn a_request_the_compositor_has_not_applied_takes_no_length_until_it_applies_it()
-> Result<(), TestError> {
    let mut lengths = CompositorLengths::new(pill(174.0)?);
    configure_width(&mut lengths, 174.0);
    assert_eq!(width(&lengths, pill(300.0)?), None);
    lengths.committed(pill(300.0)?);
    configure_width(&mut lengths, 300.0);
    assert_eq!(width(&lengths, pill(300.0)?), None);
    lengths.applied(pill(300.0)?);
    assert_eq!(width(&lengths, pill(300.0)?), Some(300.dp()));
    Ok(())
}

#[test]
fn a_configure_arriving_before_the_compositor_applied_a_committed_length_does_not_answer_it()
-> Result<(), TestError> {
    let mut lengths = CompositorLengths::new(pill(174.0)?);
    configure_width(&mut lengths, 174.0);
    lengths.committed(pill(300.0)?);
    configure_width(&mut lengths, 174.0);
    assert_eq!(width(&lengths, pill(300.0)?), None);
    configure_width(&mut lengths, 250.0);
    assert_eq!(width(&lengths, pill(300.0)?), None);
    lengths.applied(pill(300.0)?);
    assert_eq!(width(&lengths, pill(300.0)?), Some(250.dp()));
    Ok(())
}

#[test]
fn the_last_configure_before_the_compositor_applied_a_length_answers_it() -> Result<(), TestError> {
    for (configured, surface) in [(300.0, 300.0), (250.0, 250.0)] {
        let mut lengths = CompositorLengths::new(pill(174.0)?);
        lengths.committed(pill(300.0)?);
        configure_width(&mut lengths, 174.0);
        configure_width(&mut lengths, configured);
        lengths.applied(pill(300.0)?);
        assert_eq!(width(&lengths, pill(300.0)?), Some(surface.dp()));
        configure_width(&mut lengths, 240.0);
        assert_eq!(width(&lengths, pill(300.0)?), Some(240.dp()));
    }
    Ok(())
}

#[test]
fn a_length_committed_twice_around_another_waits_for_the_compositor_to_apply_the_second()
-> Result<(), TestError> {
    let mut lengths = CompositorLengths::new(pill(174.0)?);
    lengths.committed(pill(300.0)?);
    lengths.committed(pill(174.0)?);
    lengths.committed(pill(300.0)?);
    configure_width(&mut lengths, 300.0);
    lengths.applied(pill(300.0)?);
    configure_width(&mut lengths, 174.0);
    assert_eq!(width(&lengths, pill(300.0)?), None);
    lengths.applied(pill(174.0)?);
    assert_eq!(width(&lengths, pill(300.0)?), None);
    configure_width(&mut lengths, 280.0);
    lengths.applied(pill(300.0)?);
    assert_eq!(width(&lengths, pill(300.0)?), Some(280.dp()));
    Ok(())
}

#[test]
fn a_configure_answers_while_only_a_layout_of_the_same_lengths_waits_to_be_applied()
-> Result<(), TestError> {
    let mut lengths = CompositorLengths::new(pill(174.0)?);
    let mut moved = layout();
    moved.margins.right = FiniteDp::try_new(8.dp())?;
    let moved = PanelGeometry::of(moved, ContentSize::try_from(Size::new(174.dp(), 48.dp()))?);
    lengths.committed(moved);
    configure_width(&mut lengths, 160.0);
    assert_eq!(width(&lengths, moved), Some(160.dp()));
    Ok(())
}

#[test]
fn an_axis_the_compositor_sizes_takes_its_configured_length_only_once_applied()
-> Result<(), TestError> {
    let bar = LayerLayout {
        horizontal: AxisPlacement::Fill,
        ..layout()
    };
    let bar = PanelGeometry::of(bar, ContentSize::try_from(Size::new(300.dp(), 36.dp()))?);
    let mut lengths = CompositorLengths::new(bar);
    lengths.configure(Some(2036.dp()), Some(30.dp()));
    let answered = lengths.answered(RequestedExtents::of(bar));
    assert_eq!(
        (answered.width, answered.height),
        (Some(2036.dp()), Some(30.dp()))
    );

    let mut transitioning = CompositorLengths::new(pill(174.0)?);
    transitioning.configure(Some(174.dp()), Some(48.dp()));
    transitioning.committed(bar);
    transitioning.configure(Some(2036.dp()), Some(36.dp()));
    let unapplied = transitioning.answered(RequestedExtents::of(bar));
    assert_eq!((unapplied.width, unapplied.height), (None, None));
    transitioning.applied(bar);
    let applied = transitioning.answered(RequestedExtents::of(bar));
    assert_eq!(
        (applied.width, applied.height),
        (Some(2036.dp()), Some(36.dp()))
    );
    Ok(())
}

#[test]
fn a_layout_the_compositor_applies_before_its_commit_is_recorded_counts_as_applied()
-> Result<(), TestError> {
    let mut lengths = CompositorLengths::new(pill(174.0)?);
    lengths.applied(pill(300.0)?);
    configure_width(&mut lengths, 250.0);
    assert!(!lengths.has_applied(pill(300.0)?));
    lengths.committed(pill(300.0)?);
    assert!(lengths.has_applied(pill(300.0)?));
    assert_eq!(width(&lengths, pill(300.0)?), Some(250.dp()));
    Ok(())
}

#[test]
fn a_configure_from_before_a_changed_length_was_committed_never_answers_it() -> Result<(), TestError>
{
    let mut lengths = CompositorLengths::new(pill(174.0)?);
    configure_width(&mut lengths, 160.0);
    lengths.committed(pill(300.0)?);
    lengths.applied(pill(300.0)?);
    assert_eq!(width(&lengths, pill(300.0)?), Some(300.dp()));
    configure_width(&mut lengths, 250.0);
    assert_eq!(width(&lengths, pill(300.0)?), Some(250.dp()));
    Ok(())
}

#[test]
fn a_configure_from_before_the_compositor_applied_a_changed_length_ahead_of_its_commit_never_answers_it()
-> Result<(), TestError> {
    let mut lengths = CompositorLengths::new(pill(174.0)?);
    configure_width(&mut lengths, 160.0);
    lengths.applied(pill(300.0)?);
    lengths.committed(pill(300.0)?);
    assert_eq!(width(&lengths, pill(300.0)?), Some(300.dp()));
    Ok(())
}

#[test]
fn a_configure_from_before_a_commit_keeping_the_length_still_answers_it() -> Result<(), TestError> {
    let mut lengths = CompositorLengths::new(pill(174.0)?);
    configure_width(&mut lengths, 160.0);
    let mut moved = layout();
    moved.margins.right = FiniteDp::try_new(8.dp())?;
    let moved = PanelGeometry::of(moved, ContentSize::try_from(Size::new(174.dp(), 48.dp()))?);
    lengths.committed(moved);
    lengths.applied(moved);
    assert_eq!(width(&lengths, moved), Some(160.dp()));
    Ok(())
}
