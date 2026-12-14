// SPDX-License-Identifier: GPL-3.0-only
use super::{DrawError, FrameError, StateError};
use crate::test_error::TestError;
use lavashell_core::units::NumberError;
use lavashell_error_chain::next_step::{NamesNextStep, NextStep};
use lavashell_renderer::FramePlanError;
use lavashell_test_fixtures::issued_surface_id;
use std::convert::Infallible;

#[derive(Debug, thiserror::Error)]
#[error("test step {0:?}")]
struct FixedStep(NextStep);

impl NamesNextStep for FixedStep {
    fn next_step(&self) -> NextStep {
        self.0
    }
}

#[test]
fn an_unknown_or_twice_attached_surface_or_an_unfit_buffer_size_asks_for_a_report()
-> Result<(), TestError> {
    let surface = issued_surface_id(1)?;
    let failures = [
        StateError::UnknownSurface(surface),
        StateError::AttachedTwice(surface),
        StateError::BufferSize(NumberError::NotFinite),
    ];
    assert_eq!(
        failures.each_ref().map(NamesNextStep::next_step),
        [NextStep::ReportTheFailure; 3]
    );
    Ok(())
}

#[test]
fn a_scene_frame_error_does_not_mask_a_stream_failure_in_frame_and_streams() {
    let scene_frame = || {
        FrameError::<Infallible>::Plan(FramePlanError::Paint(lavashell_renderer::Error::Plan(
            lavashell_draw::DrawError::GeometryOverflow,
        )))
    };
    for stream_step in [
        NextStep::ReportTheFailure,
        NextStep::FreeGpuMemory,
        NextStep::FreeSystemResources,
        NextStep::ChangeTheStreamProducer,
        NextStep::ChangeTheScene,
    ] {
        let combined = DrawError::FrameAndStreams {
            frame: scene_frame(),
            streams: Box::new(FixedStep(stream_step)),
        };
        assert_eq!(combined.next_step(), stream_step);
    }
    let gpu_frame_and_fatal_stream = DrawError::FrameAndStreams {
        frame: FrameError::Control(FixedStep(NextStep::FreeGpuMemory)),
        streams: Box::new(FixedStep(NextStep::ReportTheFailure)),
    };
    assert_eq!(
        gpu_frame_and_fatal_stream.next_step(),
        NextStep::ReportTheFailure
    );
}
