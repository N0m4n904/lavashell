// SPDX-License-Identifier: GPL-3.0-only
use super::device_target::{HeldTarget, PRESENTED_OUTPUT};
use super::{TestDevice, VulkanTestFailure, rounded, with_test_device};
use lavashell_draw::{
    ExecutionPlan, FrameId, FramePlanner, FrameSession, FrameTimings, Group, LeafDraft, Paint,
    PixelExtent, TimingLabel, UnitInterval, WorkingColor,
};

fn plan_of(
    extent: PixelExtent,
    build: impl FnOnce(&mut LeafDraft),
) -> Result<ExecutionPlan, VulkanTestFailure> {
    let mut session = FrameSession::default();
    let mut draft = session.begin(extent);
    draft.draw(build);
    Ok(FramePlanner::default().plan(draft.finish_borrowed())?)
}

fn labels_of(finished: &FrameTimings) -> (FrameId, Vec<TimingLabel>) {
    let labels = finished.passes.iter().map(|timing| timing.label).collect();
    (finished.frame, labels)
}

fn paint() -> Paint {
    Paint::solid(WorkingColor::from_srgb_u8(200, 80, 60, 255))
}

#[test]
fn a_finished_frame_returns_the_gpu_time_of_each_label_its_passes_carry()
-> Result<(), VulkanTestFailure> {
    let (frame, effect) = (TimingLabel::numbered(1), TimingLabel::numbered(2));
    let extent = PixelExtent::new(64, 64)?;
    let card = rounded([4.0, 4.0, 40.0, 40.0], 4.0)?;
    let fade = Group::with_opacity(UnitInterval::new(0.5)?);
    let mut session = FrameSession::default();
    let mut draft = session.begin(extent);
    draft.time_whole_frame(frame);
    draft.draw(|leaf| {
        leaf.fill_rounded_rect(card, paint());
        leaf.timed(effect, |faded| {
            faded.grouped(fade, |grouped| grouped.fill_rounded_rect(card, paint()));
        });
    });
    let plan = FramePlanner::default().plan(draft.finish_borrowed())?;
    let untimed = plan_of(extent, |_untimed_leaf| {})?;
    with_test_device(
        |TestDevice {
             device,
             queue,
             backend,
             reader,
             ..
         }| {
            let mut held =
                HeldTarget::new(device, queue, reader, extent, PRESENTED_OUTPUT, [0.0; 4])?;
            let drawn = (held
                .draw(|target| backend.execute_plan(&mut target.on(queue), &plan))??)
            .timings?;
            queue.wait_until_idle()?;
            let timings = (held
                .draw(|target| backend.execute_plan(&mut target.on(queue), &untimed))??)
            .timings?;
            held.retire(backend);
            let finished: Vec<_> = timings.finished.iter().map(labels_of).collect();
            assert_eq!(finished, [(drawn.drawn, vec![frame, effect])]);
            let elapsed: Vec<_> = (timings.finished.iter())
                .flat_map(|finished| &finished.passes)
                .map(|timing| timing.elapsed)
                .collect();
            assert!(
                elapsed[1] <= elapsed[0],
                "the effect inside the frame took {:?} on the GPU, longer than the {:?} of the frame",
                elapsed[1],
                elapsed[0],
            );
            Ok(())
        },
    )
}

#[test]
fn the_gpu_times_of_a_frame_finished_before_the_next_one_starts_arrive_with_that_next_frame()
-> Result<(), VulkanTestFailure> {
    let extent = PixelExtent::new(64, 64)?;
    let card = rounded([4.0, 4.0, 40.0, 40.0], 4.0)?;
    let (first, second) = (TimingLabel::numbered(1), TimingLabel::numbered(2));
    let timed = |label: TimingLabel| {
        plan_of(extent, |leaf| {
            leaf.timed(label, |timed| timed.fill_rounded_rect(card, paint()));
        })
    };
    let (first_plan, second_plan) = (timed(first)?, timed(second)?);
    with_test_device(
        |TestDevice {
             device,
             queue,
             backend,
             reader,
             ..
         }| {
            let mut held =
                HeldTarget::new(device, queue, reader, extent, PRESENTED_OUTPUT, [0.0; 4])?;
            let earlier = (held
                .draw(|target| backend.execute_plan(&mut target.on(queue), &first_plan))??)
            .timings?;
            queue.wait_until_idle()?;
            let later = (held
                .draw(|target| backend.execute_plan(&mut target.on(queue), &second_plan))??)
            .timings?;
            held.retire(backend);
            let arrived: Vec<_> = later.finished.iter().map(labels_of).collect();
            assert_eq!(arrived, [(earlier.drawn, vec![first])]);
            Ok(())
        },
    )
}
