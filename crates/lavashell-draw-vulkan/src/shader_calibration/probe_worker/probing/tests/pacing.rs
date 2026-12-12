// SPDX-License-Identifier: GPL-3.0-only
mod warming;

use super::*;

#[test]
fn slow_full_shader_stays_within_gpu_headroom_and_recovers_exact_cost_ratio()
-> Result<(), ProbingTestFailure> {
    let gpu_headroom = Duration::from_millis(4);
    let clear_time = Duration::from_micros(100);
    let mut probing = Probing::new(Duration::from_micros(2));
    probing.observe_gpu_headroom(Some(gpu_headroom));

    let mut max_submitted_gpu = Duration::ZERO;
    let mut full_rects_sizes = HashSet::new();
    let mut split_rects_sizes = HashSet::new();
    let table = fed(&mut probing, |frame, measuring| {
        let gpu = match frame.kind {
            FrameKind::Clear => clear_time,
            FrameKind::Pair(PairFrame {
                pair: ProbePair::Drawing { group, class },
                side,
            }) => {
                let per_pixel = match (side, group) {
                    (Side::Full, _) | (Side::Split, MenuGroup::Full) => 500_u64,
                    (Side::Split, MenuGroup::Rects) => 1_u64,
                    (Side::Split, _) => 10_u64,
                };
                if measuring && class == MenuGroup::Rects {
                    match side {
                        Side::Full => full_rects_sizes.extend([frame.size()]),
                        Side::Split if group == MenuGroup::Rects => {
                            split_rects_sizes.extend([frame.size()]);
                        }
                        Side::Split => {}
                    }
                }
                clear_time + Duration::from_nanos(frame.size().class_pixels() * per_pixel)
            }
            FrameKind::Pair(PairFrame {
                pair: ProbePair::Switching { .. },
                side,
            }) => {
                let per_layer = match side {
                    Side::Split => Duration::from_micros(200),
                    Side::Full => Duration::from_micros(500),
                };
                clear_time + per_layer * frame.size().layers
            }
        };
        max_submitted_gpu = max_submitted_gpu.max(gpu);
        gpu_only(gpu)
    })?;

    assert!(
        max_submitted_gpu <= gpu_headroom,
        "exceeded gpu headroom budget: {max_submitted_gpu:?} > {gpu_headroom:?}"
    );
    assert_eq!(full_rects_sizes, HashSet::from([ProbeSize::INITIAL]));
    assert_eq!(
        split_rects_sizes,
        HashSet::from([ProbeSize {
            class_side: PROBE_SIDE,
            layers: 2,
        }])
    );
    let probe_pixels = u128::from(table.probe_pixels().get());
    assert_eq!(
        table
            .drawing_of(MenuGroup::Rects, MenuGroup::Rects)
            .map(|time| time.as_nanos()),
        Some(probe_pixels)
    );
    assert_eq!(
        table
            .drawing_of(MenuGroup::Full, MenuGroup::Rects)
            .map(|time| time.as_nanos()),
        Some(probe_pixels * 500)
    );
    Ok(())
}

#[test]
fn contended_initial_clears_do_not_inflate_target_time_or_probe_sizes()
-> Result<(), ProbingTestFailure> {
    let clear_time = Duration::from_micros(100);
    let mut probing = Probing::new(Duration::from_micros(2));
    let mut clear_calls = 0_usize;
    let mut rects_split_measured = HashSet::new();
    let table = fed(&mut probing, |frame, measuring| {
        if frame.scene() == ProbeScene::Clear {
            clear_calls += 1;
            return gpu_only(match clear_calls {
                2 => Duration::from_millis(50),
                3 => Duration::from_millis(40),
                _ => clear_time,
            });
        }
        let FrameKind::Pair(PairFrame { pair, side }) = frame.kind else {
            return gpu_only(clear_time);
        };
        if measuring
            && pair
                == (ProbePair::Drawing {
                    group: MenuGroup::Rects,
                    class: MenuGroup::Rects,
                })
            && side == Side::Split
        {
            rects_split_measured.extend([frame.size()]);
        }
        gpu_only(match pair {
            ProbePair::Drawing { .. } => {
                let per_pixel = match side {
                    Side::Split => 1,
                    Side::Full => 2,
                };
                clear_time + Duration::from_nanos(frame.size().class_pixels() * per_pixel)
            }
            ProbePair::Switching { .. } => {
                clear_time + Duration::from_micros(100) * frame.size().layers
            }
        })
    })?;

    assert!(table.prices_every_served_class());
    assert_eq!(
        rects_split_measured,
        HashSet::from([ProbeSize {
            class_side: PROBE_SIDE,
            layers: 2,
        }])
    );
    Ok(())
}

#[test]
fn sizing_stops_before_predicted_budget_overshoot_and_backs_off_on_spike()
-> Result<(), ProbingTestFailure> {
    let gpu_headroom = Duration::from_millis(2);
    let clear_time = Duration::from_millis(1);
    let mut probing = Probing::new(Duration::from_micros(2));
    probing.observe_gpu_headroom(Some(gpu_headroom));

    let rects_pair = ProbePair::Drawing {
        group: MenuGroup::Rects,
        class: MenuGroup::Rects,
    };
    let curves_pair = ProbePair::Drawing {
        group: MenuGroup::Curves,
        class: MenuGroup::Curves,
    };
    let mut rects_128_submissions = 0_usize;
    let mut curves_128_submissions = 0_usize;
    let mut rects_measured = HashSet::new();
    let mut curves_measured = HashSet::new();

    let table = fed(&mut probing, |frame, measuring| {
        let FrameKind::Pair(PairFrame { pair, side }) = frame.kind else {
            return gpu_only(clear_time);
        };
        if pair == rects_pair && side == Side::Split {
            if frame.size().class_side == 128 {
                rects_128_submissions += 1;
            }
            if measuring {
                rects_measured.extend([frame.size()]);
            }
            return gpu_only(Duration::from_micros(600));
        }
        if pair == curves_pair && side == Side::Split {
            if measuring {
                curves_measured.extend([frame.size()]);
            }
            if frame.size().class_side == 128 {
                curves_128_submissions += 1;
                return gpu_only(Duration::from_millis(5));
            }
            return gpu_only(Duration::from_micros(300));
        }
        gpu_only(gpu_headroom)
    })?;

    assert!(table.prices_every_served_class());
    assert_eq!(rects_128_submissions, 0);
    assert_eq!(rects_measured, HashSet::from([ProbeSize::INITIAL]));
    assert_eq!(curves_128_submissions, 1);
    assert_eq!(curves_measured, HashSet::from([ProbeSize::INITIAL]));
    Ok(())
}

#[test]
fn independent_side_sizing_normalizes_both_drawing_and_staircase_costs_accurately()
-> Result<(), ProbingTestFailure> {
    let clear_time = Duration::from_micros(100);
    let switch_cost_ns = 500_u64;
    let mut probing = Probing::new(Duration::from_micros(2));
    let mut measured_stair_sizes: HashMap<(MenuGroup, Side), HashSet<ProbeSize>> = HashMap::new();

    let table = fed(&mut probing, |frame, measuring| {
        gpu_only(match frame.kind {
            FrameKind::Clear => clear_time,
            FrameKind::Pair(PairFrame {
                pair: ProbePair::Drawing { class, .. },
                side,
            }) => {
                let ns_per_pixel = match (class, side) {
                    (MenuGroup::Rects, Side::Split) => 1_u64,
                    (MenuGroup::Rects, Side::Full) => 50_u64,
                    (MenuGroup::Full, _) => 4_u64,
                    (_, Side::Split) => 2_u64,
                    (_, Side::Full) => 60_u64,
                };
                clear_time + Duration::from_nanos(frame.size().class_pixels() * ns_per_pixel)
            }
            FrameKind::Pair(PairFrame {
                pair: ProbePair::Switching { group },
                side,
            }) => {
                if measuring {
                    measured_stair_sizes
                        .entry((group, side))
                        .or_default()
                        .extend([frame.size()]);
                }
                let (split_pp, full_pp) = match group {
                    MenuGroup::Rects => (1_u64, 50_u64),
                    _ => (2_u64, 60_u64),
                };
                let full_class_pp = 4_u64;
                let stair_pixels = frame.size().staircase_class_pixels();
                let switches = frame.size().staircase_switches();
                match side {
                    Side::Full => {
                        let work = stair_pixels * (full_pp + full_class_pp);
                        clear_time + Duration::from_nanos(work)
                    }
                    Side::Split => {
                        let work =
                            stair_pixels * (split_pp + full_class_pp) + switches * switch_cost_ns;
                        clear_time + Duration::from_nanos(work)
                    }
                }
            }
        })
    })?;

    let rects_split_stair = measured_stair_sizes[&(MenuGroup::Rects, Side::Split)]
        .iter()
        .copied()
        .next()
        .ok_or(ProbingTestFailure::MissingEntry(MenuGroup::Rects))?;
    let rects_full_stair = measured_stair_sizes[&(MenuGroup::Rects, Side::Full)]
        .iter()
        .copied()
        .next()
        .ok_or(ProbingTestFailure::MissingEntry(MenuGroup::Rects))?;
    assert_ne!(rects_split_stair, rects_full_stair);

    let probe_pixels = u128::from(table.probe_pixels().get());
    assert_eq!(
        table
            .drawing_of(MenuGroup::Rects, MenuGroup::Rects)
            .map(|time| time.as_nanos()),
        Some(probe_pixels)
    );
    assert_eq!(
        table
            .drawing_of(MenuGroup::Full, MenuGroup::Rects)
            .map(|time| time.as_nanos()),
        Some(probe_pixels * 50)
    );
    for group in MenuGroup::ALL {
        if group != MenuGroup::Full {
            assert_eq!(
                table.switching_of(group),
                Some(Duration::from_nanos(switch_cost_ns)),
                "{group:?}"
            );
        }
    }
    Ok(())
}

#[test]
fn tightening_budget_during_sizing_shrinks_oversized_peak_and_finalized_sizes()
-> Result<(), ProbingTestFailure> {
    let clear_time = Duration::from_micros(500);
    let initial_budget = Duration::from_millis(20);
    let tightened_budget = Duration::from_micros(500);
    let mut probing = Probing::new(Duration::from_micros(2));
    probing.observe_gpu_headroom(Some(initial_budget));

    let rects_pair = ProbePair::Drawing {
        group: MenuGroup::Rects,
        class: MenuGroup::Rects,
    };
    let mut tightened = false;
    let mut rects_measured = HashSet::new();
    let mut max_measured_gpu = Duration::ZERO;
    let table = loop {
        let Some(frame) = probing.next_frame() else {
            return Err(ProbingTestFailure::NoTable);
        };
        let measuring = matches!(probing.phase, Phase::Measuring(_));
        let gpu = match frame.kind {
            FrameKind::Clear => clear_time,
            FrameKind::Pair(PairFrame {
                pair: ProbePair::Drawing { group, .. },
                side,
            }) => {
                let ns_per_pixel = match (side, group) {
                    (Side::Split, MenuGroup::Rects) => 15_u64,
                    _ => 10_u64,
                };
                Duration::from_nanos(frame.size().class_pixels() * ns_per_pixel)
            }
            FrameKind::Pair(PairFrame {
                pair: ProbePair::Switching { .. },
                ..
            }) => Duration::from_micros(400) * frame.size().layers,
        };
        if measuring {
            max_measured_gpu = max_measured_gpu.max(gpu);
            if let FrameKind::Pair(PairFrame { pair, side }) = frame.kind
                && pair == rects_pair
                && side == Side::Split
            {
                rects_measured.extend([frame.size()]);
            }
        }
        if let Some(table) = probing.record(gpu_only(gpu))? {
            break table;
        }
        if !tightened
            && matches!(probing.phase, Phase::Sizing { ref active, .. }
                if active.representative.pair == rects_pair
                    && active.representative.side == Side::Split
                    && active.peak_size.class_side == PROBE_SIDE)
        {
            probing.observe_gpu_headroom(Some(tightened_budget));
            tightened = true;
        }
    };

    assert!(tightened);
    assert!(table.prices_every_served_class());
    assert_eq!(
        rects_measured,
        HashSet::from([ProbeSize {
            class_side: 128,
            layers: 1,
        }])
    );
    assert!(
        max_measured_gpu <= tightened_budget,
        "measuring exceeded tightened budget: {max_measured_gpu:?} > {tightened_budget:?}"
    );
    Ok(())
}

#[test]
fn tightening_budget_after_measuring_starts_shrinks_workloads_and_preserves_accuracy()
-> Result<(), ProbingTestFailure> {
    let clear_time = Duration::from_micros(100);
    let tightened_budget = Duration::from_micros(250);
    let mut probing = Probing::new(Duration::from_micros(2));
    let mut tightened = false;
    let mut rects_split_sizes_before = Vec::new();
    let mut rects_split_sizes_after = Vec::new();
    let table = loop {
        let Some(frame) = probing.next_frame() else {
            return Err(ProbingTestFailure::NoTable);
        };
        let measuring = matches!(probing.phase, Phase::Measuring(_));
        let gpu = match frame.kind {
            FrameKind::Clear => clear_time,
            FrameKind::Pair(PairFrame {
                pair: ProbePair::Drawing { group, .. },
                side,
            }) => {
                let ns_per_pixel = match (side, group) {
                    (Side::Split, MenuGroup::Rects) => 4_u64,
                    (Side::Full, _) | (Side::Split, MenuGroup::Full) => 12_u64,
                    (Side::Split, _) => 6_u64,
                };
                if measuring && group == MenuGroup::Rects && side == Side::Split {
                    if tightened {
                        rects_split_sizes_after.push(frame.size());
                    } else {
                        rects_split_sizes_before.push(frame.size());
                    }
                }
                clear_time + Duration::from_nanos(frame.size().class_pixels() * ns_per_pixel)
            }
            FrameKind::Pair(PairFrame {
                pair: ProbePair::Switching { .. },
                ..
            }) => clear_time + Duration::from_micros(100) * frame.size().layers,
        };
        if let Some(table) = probing.record(gpu_only(gpu))? {
            break table;
        }
        if measuring && !tightened && rects_split_sizes_before.len() == 1 {
            probing.observe_gpu_headroom(Some(tightened_budget));
            tightened = true;
        }
    };

    assert!(tightened);
    assert!(table.prices_every_served_class());
    assert_eq!(
        rects_split_sizes_before,
        vec![ProbeSize {
            class_side: PROBE_SIDE,
            layers: 1,
        }]
    );
    assert_ne!(rects_split_sizes_after.len(), 0);
    assert!(rects_split_sizes_after.iter().all(|size| {
        size.class_pixels()
            < ProbeSize {
                class_side: PROBE_SIDE,
                layers: 1,
            }
            .class_pixels()
    }));
    let probe_pixels = u128::from(table.probe_pixels().get());
    assert_eq!(
        table
            .drawing_of(MenuGroup::Rects, MenuGroup::Rects)
            .map(|time| time.as_nanos()),
        Some(probe_pixels * 4)
    );
    assert_eq!(
        table
            .drawing_of(MenuGroup::Full, MenuGroup::Rects)
            .map(|time| time.as_nanos()),
        Some(probe_pixels * 12)
    );
    Ok(())
}

#[test]
fn insufficient_gpu_headroom_pauses_in_clearing_warming_and_measuring_until_headroom_returns()
-> Result<(), ProbingTestFailure> {
    let clock_floor = Duration::from_micros(20);
    let clear_time = Duration::from_micros(100);
    let pair_gpu = Duration::from_micros(400);
    let mut probing = Probing::new(clock_floor);
    probing.observe_gpu_headroom(Some(Duration::from_micros(10)));
    assert_eq!(probing.next_frame(), None);

    probing.observe_gpu_headroom(Some(Duration::from_millis(1)));
    while matches!(probing.phase, Phase::Clearing(_)) {
        assert!(probing.next_frame().is_some());
        assert!(probing.record(gpu_only(clear_time))?.is_none());
    }
    assert!(matches!(probing.phase, Phase::Warming { .. }));

    probing.observe_gpu_headroom(Some(Duration::from_micros(50)));
    assert_eq!(probing.next_frame(), None);
    probing.observe_gpu_headroom(Some(Duration::from_millis(1)));
    while !matches!(probing.phase, Phase::Measuring(_)) {
        let Some(frame) = probing.next_frame() else {
            return Err(ProbingTestFailure::NoTable);
        };
        let gpu = match frame.kind {
            FrameKind::Clear => clear_time,
            FrameKind::Pair(_) => pair_gpu,
        };
        assert!(probing.record(gpu_only(gpu))?.is_none());
    }

    probing.observe_gpu_headroom(Some(Duration::from_micros(50)));
    assert_eq!(probing.next_frame(), None);
    probing.observe_gpu_headroom(Some(Duration::from_micros(200)));
    assert_eq!(
        probing.next_frame().map(ProbeFrame::scene),
        Some(ProbeScene::Clear)
    );
    assert!(probing.record(gpu_only(clear_time))?.is_none());
    assert_eq!(probing.next_frame(), None);

    probing.observe_gpu_headroom(Some(Duration::from_millis(1)));
    assert!(probing.next_frame().is_some());
    assert!(
        probing
            .record(gpu_only(Duration::from_millis(5)))?
            .is_none()
    );
    assert!(probing.next_frame().is_some());

    let table = fed(&mut probing, |frame, _measuring| match frame.kind {
        FrameKind::Clear => gpu_only(clear_time),
        FrameKind::Pair(_) => gpu_only(pair_gpu),
    })?;
    assert!(table.prices_every_served_class());
    Ok(())
}
