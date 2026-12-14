// SPDX-License-Identifier: GPL-3.0-only
use super::*;
use lavashell_actor::SteppedClock;
use std::convert::Infallible;

#[derive(Debug, thiserror::Error)]
enum WorkDurationError {
    #[error(transparent)]
    Start(#[from] SpawnError<RendererError<AdvancingClockControl, TestBackend>>),
    #[error(transparent)]
    Stopped(#[from] RendererStopped),
    #[error(transparent)]
    SurfaceId(#[from] IdsExhausted),
    #[error(transparent)]
    Receive(#[from] mpsc::RecvError),
    #[error("missing {0}")]
    Missing(&'static str),
}

struct AdvancingClockControl {
    clock: Arc<SteppedClock>,
    step: Duration,
}

impl SurfaceControl for AdvancingClockControl {
    type Error = Infallible;
    type Message = ();

    fn receive(&mut self, (): ()) {}

    fn measured(&mut self, _render_cpu: Result<Duration, ThreadCpuClockError>) {
        self.clock.advance_to(self.clock.now() + self.step);
    }
}

#[test]
fn renderer_actor_measures_render_work_duration_excluding_idle_wait_before_render()
-> Result<(), WorkDurationError> {
    let clock = Arc::new(SteppedClock::starting_at(Duration::from_millis(100)));
    let dyn_clock: Arc<dyn Clock> = clock.clone();
    let (outputs, received) = mpsc::channel();
    let observer = move |output: RendererOutput| outputs.send(output).map_err(|_unsent| Closed);
    let mut renderer = Renderer::start(
        &ActorHome::Threads,
        TestBackend::default(),
        renderer_setup(),
        dyn_clock,
        None,
        Box::new(observer),
    )?;
    let surface = issued_surface_id(1)?;
    let render_step = Duration::from_millis(7);
    renderer.send(RendererInput::Surface(attachment(
        surface,
        AdvancingClockControl {
            clock: Arc::clone(&clock),
            step: render_step,
        },
    )))?;
    clock.advance_to(Duration::from_millis(150));
    renderer.send(RendererInput::Render {
        surface,
        time: FrameTime {
            sequence: 1,
            ..FrameTime::default()
        },
        scaled_viewport: scaled(PixelScale::SQUARE),
        built: empty_scene(),
    })?;
    let work_duration = match received.recv()? {
        RendererOutput::Rendered(frame) => frame.work_duration,
        RendererOutput::Committed(..)
        | RendererOutput::Retired(_)
        | RendererOutput::ContentsLost(_)
        | RendererOutput::SceneWake(_) => return Err(WorkDurationError::Missing("rendered frame")),
    };
    assert_eq!(work_duration, render_step);
    assert!(matches!(
        renderer.stop_and_wait(),
        JoinAttempt::Ended(Ok(()))
    ));
    Ok(())
}
