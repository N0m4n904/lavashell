// SPDX-License-Identifier: GPL-3.0-only
use super::*;

#[test]
fn warming_ignores_cold_first_run_pauses_when_warm_pair_exceeds_headroom_and_resumes_non_latchingly()
-> Result<(), ProbingTestFailure> {
    let clock_floor = Duration::from_micros(20);
    let clear_time = Duration::from_micros(100);
    let mut probing = Probing::new(clock_floor);
    probing.observe_gpu_headroom(Some(Duration::from_millis(2)));

    while matches!(probing.phase, Phase::Clearing(_)) {
        assert!(probing.next_frame().is_some());
        assert!(probing.record(gpu_only(clear_time))?.is_none());
    }
    assert!(matches!(probing.phase, Phase::Warming { .. }));

    let pair_zero_cold = probing.next_frame().ok_or(ProbingTestFailure::NoTable)?;
    assert!(
        probing
            .record(gpu_only(Duration::from_millis(20)))?
            .is_none()
    );
    let pair_zero_warm = probing.next_frame().ok_or(ProbingTestFailure::NoTable)?;
    assert_eq!(pair_zero_warm, pair_zero_cold);
    assert!(
        probing
            .record(gpu_only(Duration::from_millis(1)))?
            .is_none()
    );

    let pair_one_cold = probing.next_frame().ok_or(ProbingTestFailure::NoTable)?;
    assert_ne!(pair_one_cold, pair_zero_cold);
    assert!(
        probing
            .record(gpu_only(Duration::from_millis(15)))?
            .is_none()
    );
    let pair_one_warm = probing.next_frame().ok_or(ProbingTestFailure::NoTable)?;
    assert_eq!(pair_one_warm, pair_one_cold);
    assert!(
        probing
            .record(gpu_only(Duration::from_millis(5)))?
            .is_none()
    );
    assert_eq!(probing.next_frame(), None);

    probing.observe_gpu_headroom(Some(Duration::from_millis(4)));
    assert_eq!(probing.next_frame(), None);

    probing.observe_gpu_headroom(Some(Duration::from_millis(5)));
    let pair_two_cold = probing.next_frame().ok_or(ProbingTestFailure::NoTable)?;
    assert_ne!(pair_two_cold, pair_one_cold);
    assert!(
        probing
            .record(gpu_only(Duration::from_millis(10)))?
            .is_none()
    );
    let pair_two_warm = probing.next_frame().ok_or(ProbingTestFailure::NoTable)?;
    assert_eq!(pair_two_warm, pair_two_cold);
    assert!(
        probing
            .record(gpu_only(Duration::from_micros(500)))?
            .is_none()
    );

    probing.observe_gpu_headroom(Some(Duration::from_millis(2)));
    let pair_three_cold = probing.next_frame().ok_or(ProbingTestFailure::NoTable)?;
    assert_ne!(pair_three_cold, pair_two_cold);
    assert!(
        probing
            .record(gpu_only(Duration::from_micros(500)))?
            .is_none()
    );

    probing.observe_gpu_headroom(Some(Duration::from_millis(5)));
    let table = fed(&mut probing, |frame, _measuring| match frame.kind {
        FrameKind::Clear => gpu_only(clear_time),
        FrameKind::Pair(_) => gpu_only(Duration::from_micros(500)),
    })?;
    assert!(table.prices_every_served_class());
    Ok(())
}
