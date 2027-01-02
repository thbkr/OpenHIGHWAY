//! The decisions of the search, with designs that are simple formulas instead of tools.

use openhighway_core::{AutoTuneObjective, DigitalMetrics};

use super::round_step;
use super::search::{Ended, Knob, Next, Role, Search, Verdict};

fn clock(min: f64, max: f64, step: f64, start: f64) -> Knob {
    Knob {
        label: "Clock Period".into(),
        unit: "ns".into(),
        role: Role::Clock,
        min,
        max,
        step,
        start,
        roomy: None,
    }
}

fn utilization(min: f64, max: f64, step: f64, start: f64) -> Knob {
    Knob {
        label: "Core Utilization".into(),
        unit: "%".into(),
        role: Role::Utilization,
        ..clock(min, max, step, start)
    }
}

fn density(start: f64) -> Knob {
    Knob {
        label: "Place Density".into(),
        unit: String::new(),
        role: Role::Other,
        ..clock(0.2, 1.0, 0.05, start)
    }
}

/// Results of a design whose longest path takes `path` ns.
fn metrics(period: f64, path: f64, drc: u64, area: f64, power: f64) -> Ended {
    Ended::Measured(DigitalMetrics {
        wns_ns: Some(period - path),
        hold_wns_ns: Some(0.05),
        drc_violations: Some(drc),
        die_area_um2: Some(area),
        total_power_mw: Some(power),
        ..DigitalMetrics::default()
    })
}

struct Outcome {
    points: Vec<Vec<f64>>,
    rationales: Vec<String>,
    verdicts: Vec<Verdict>,
    best: Option<usize>,
    converged: bool,
}

/// Runs a search to its end.
fn solve(mut search: Search, limit: usize, design: impl Fn(&[f64]) -> Ended) -> Outcome {
    let (mut points, mut rationales, mut verdicts) = (vec![], vec![], vec![]);
    let converged = loop {
        match search.next() {
            Next::Converged => break true,
            Next::GiveUp => break false,
            Next::Try { .. } if points.len() == limit => break false,
            Next::Try { point, rationale } => {
                assert!(!points.contains(&point), "{point:?} twice: {points:?}");
                if !points.is_empty() {
                    for (value, knob) in point.iter().zip(&search.knobs) {
                        assert!((knob.min..=knob.max).contains(value), "{point:?}");
                    }
                }
                verdicts.push(search.add(point.clone(), design(&point)));
                points.push(point);
                rationales.push(rationale);
            }
        }
    };
    Outcome {
        points,
        rationales,
        verdicts,
        best: search.best(),
        converged,
    }
}

fn search(objective: AutoTuneObjective, knobs: Vec<Knob>) -> Search {
    Search::new(objective, knobs, [true, true], false, true)
}

/// The tools stop to optimize once the timing is met, and cannot get below 6.3 ns. Space above 70 %
/// is too little for the router, and above 80 % for the cells.
fn chip(point: &[f64]) -> Ended {
    let (period, utilization) = (point[0], point[1]);
    if utilization > 80.0 {
        return Ended::Failed(Some(("place".into(), false)));
    }
    let path = (period * 0.98).clamp(6.3, 9.0);
    let drc = if utilization > 70.0 { 40 } else { 0 };
    let power = 2.0 + 30.0 / period + (utilization - 55.0).powi(2) / 500.0;
    metrics(period, path, drc, 1e6 / utilization, power)
}

fn chip_knobs(period: f64, percent: f64) -> Vec<Knob> {
    vec![
        clock(1.0, 40.0, 0.1, period),
        utilization(10.0, 95.0, 5.0, percent),
    ]
}

#[test]
fn a_clean_baseline_closes_timing_at_once() {
    let outcome = solve(
        search(AutoTuneObjective::CloseTiming, chip_knobs(10.0, 40.0)),
        8,
        chip,
    );
    assert_eq!(outcome.points, [[10.0, 40.0]]);
    assert_eq!(outcome.rationales, ["Baseline configuration"]);
    assert!(outcome.converged);
    assert_eq!(outcome.best, Some(0));
    // A tenth of the period is left.
    assert!((outcome.verdicts[0].score.unwrap() - 1.1).abs() < 1e-9);
}

#[test]
fn missing_time_and_space_are_added_together() {
    let outcome = solve(
        search(AutoTuneObjective::CloseTiming, chip_knobs(4.0, 75.0)),
        8,
        chip,
    );
    // 4 ns, the missing 2.3 ns, and 2 % of 4 ns.
    assert_eq!(outcome.points, [[4.0, 75.0], [6.4, 65.0]]);
    assert_eq!(
        outcome.rationales[1],
        "Trial 1 has 40 DRC violations and misses setup timing by 2.3 ns: relax Clock Period from \
         4 ns to 6.4 ns (the missing time and a margin), lower Core Utilization from 75 % to 65 % \
         for more space"
    );
    assert!(outcome.converged);
    assert_eq!(outcome.best, Some(1));
    assert!(outcome.verdicts[0].score.unwrap() < 0.0);
    assert!(!outcome.verdicts[0].constraints_met && outcome.verdicts[1].constraints_met);
}

#[test]
fn a_period_at_its_limit_is_told() {
    let knobs = vec![clock(1.0, 5.0, 0.1, 4.0)];
    let search = search(AutoTuneObjective::CloseTiming, knobs);
    let outcome = solve(search, 8, |point| chip(&[point[0], 40.0]));
    assert_eq!(outcome.points, [[4.0], [5.0]]);
    let relaxed = "relax Clock Period from 4 ns to 5 ns (its upper limit)";
    assert!(
        outcome.rationales[1].ends_with(relaxed),
        "{:?}",
        outcome.rationales
    );
    assert!(!outcome.converged && outcome.best.is_none());
}

#[test]
fn a_search_that_cannot_succeed_gives_up() {
    // The clock can only be 5 ns, and no space makes the design faster.
    let knobs = vec![
        clock(1.0, 5.0, 0.5, 4.0),
        utilization(30.0, 60.0, 10.0, 50.0),
    ];
    let outcome = solve(search(AutoTuneObjective::CloseTiming, knobs), 20, chip);
    assert_eq!(
        outcome.points,
        [[4.0, 50.0], [5.0, 50.0], [5.0, 40.0], [5.0, 30.0]]
    );
    assert!(!outcome.converged);
    assert_eq!(outcome.best, None);

    // Without a clock.
    let outcome = solve(
        search(AutoTuneObjective::CloseTiming, vec![density(0.6)]),
        3,
        |_| metrics(1.0, 2.0, 0, 1.0, 1.0),
    );
    assert_eq!(outcome.points, [[0.6], [0.7], [0.5]]);
    assert!(outcome.rationales[1].starts_with("Trial 1 came closest: raise Place Density"));

    for (node, trials) in [
        (None, 1),
        (Some(("synth".to_string(), true)), 1),
        (Some(("place".to_string(), false)), 3),
    ] {
        let outcome = solve(
            search(AutoTuneObjective::MinArea, chip_knobs(10.0, 60.0)),
            20,
            |_| Ended::Failed(node.clone()),
        );
        assert_eq!(outcome.points.len(), trials, "{node:?}");
        assert!(!outcome.converged && outcome.best.is_none());
        assert_eq!(outcome.verdicts[0], Verdict::default());
    }
}

#[test]
fn a_failed_flow_gets_more_space() {
    let outcome = solve(
        search(AutoTuneObjective::CloseTiming, chip_knobs(10.0, 85.0)),
        8,
        chip,
    );
    assert_eq!(outcome.points, [[10.0, 85.0], [10.0, 65.0]]);
    assert_eq!(
        outcome.rationales[1],
        "Trial 1 failed in 'place': lower Core Utilization from 85 % to 65 % for more space"
    );
    assert!(outcome.converged);
}

#[test]
fn small_designs_get_room_for_their_power_grid_at_once() {
    let close = |knob: Knob, highest: f64| {
        let knobs = vec![clock(1.0, 40.0, 0.1, 10.0), knob];
        let search = search(AutoTuneObjective::CloseTiming, knobs);
        solve(search, 8, |point| match point[1] > highest {
            true => Ended::Failed(Some(("floorplan".into(), false))),
            false => metrics(10.0, 9.0, 0, 1e6 / point[1], 1.0),
        })
    };
    let small = |min, start, roomy| Knob {
        roomy: Some(roomy),
        ..utilization(min, 80.0, 5.0, start)
    };
    let percents = |outcome: &Outcome| outcome.points.iter().map(|p| p[1]).collect::<Vec<_>>();

    let outcome = close(small(5.0, 40.0, 5.0), 9.0);
    assert_eq!(percents(&outcome), [40.0, 5.0]);
    assert_eq!(
        outcome.rationales[1],
        "Trial 1 failed in 'floorplan': lower Core Utilization from 40 % to 5 %, which leaves enough \
         room for the power grid of such a small design"
    );
    assert!(outcome.converged && outcome.best == Some(1));
    // The estimate may be too high.
    let outcome = close(small(5.0, 40.0, 15.0), 9.0);
    assert_eq!(percents(&outcome), [40.0, 15.0, 10.0]);

    // Without a value in the project.
    let outcome = close(small(10.0, 15.0, 15.0), 20.0);
    assert_eq!(percents(&outcome), [15.0]);
    assert!(
        outcome.rationales[0].starts_with("Baseline configuration with Core Utilization at 15 %,")
    );
    assert!(outcome.converged);

    // Limits that somebody chose stay as they are.
    let limited = small(30.0, 40.0, 15.0);
    let outcome = close(limited.clone(), 30.0);
    assert_eq!(percents(&outcome), [40.0, 30.0]);
    assert!(outcome.rationales[1].ends_with("to 30 % for more space"));
    let search = search(AutoTuneObjective::CloseTiming, vec![limited]);
    assert_eq!(search.advice(&vec![40.0]), None);
    assert_eq!(
        search.advice(&vec![30.0]).unwrap(),
        "The power grid of such a small design needs a Core Utilization of about 15 %, but 30 % is the \
         lower limit"
    );
}

#[test]
fn the_highest_frequency_is_found_in_few_trials() {
    let outcome = solve(
        search(AutoTuneObjective::MaxFmax, chip_knobs(20.0, 40.0)),
        20,
        chip,
    );
    let periods: Vec<f64> = outcome.points.iter().map(|point| point[0]).collect();
    // First the longest path, then a tenth less each time, then the longest path of the first failure.
    assert_eq!(periods, [20.0, 9.0, 8.1, 7.3, 6.6, 5.9, 6.4, 6.2, 6.3]);
    assert!(outcome.converged);
    assert_eq!(outcome.best, Some(8));
    assert!(
        outcome.rationales[1].starts_with("Trial 1 is clean, and its longest path takes only 9 ns"),
        "{}",
        outcome.rationales[1]
    );
    assert!(outcome.rationales[6].contains("its longest path took 6.3 ns"));
    assert!(outcome.rationales[7].contains("halfway: tighten Clock Period from 6.4 ns to 6.2 ns"));
    let score = outcome.verdicts[8].score.unwrap();
    assert!((score - 20.0 / 6.3).abs() < 1e-9);

    // It ends at the limit, too.
    let knobs = vec![
        clock(8.0, 40.0, 0.5, 20.0),
        utilization(10.0, 95.0, 5.0, 40.0),
    ];
    let outcome = solve(search(AutoTuneObjective::MaxFmax, knobs), 20, chip);
    let periods: Vec<f64> = outcome.points.iter().map(|point| point[0]).collect();
    assert_eq!(periods, [20.0, 9.0, 8.0]);
    assert!(outcome.converged);

    // Not even this one is met.
    let outcome = solve(
        search(AutoTuneObjective::MaxFmax, chip_knobs(5.0, 40.0)),
        20,
        chip,
    );
    assert_eq!(outcome.points[1][0], 6.4);
    assert_eq!(outcome.points[outcome.best.unwrap()][0], 6.3);
    assert!(outcome.converged);
}

#[test]
fn the_smallest_die_is_found_in_few_trials() {
    let outcome = solve(
        search(AutoTuneObjective::MinArea, chip_knobs(10.0, 40.0)),
        20,
        chip,
    );
    let percents: Vec<f64> = outcome.points.iter().map(|point| point[1]).collect();
    assert_eq!(percents, [40.0, 50.0, 60.0, 70.0, 85.0, 75.0]);
    assert!(outcome.points.iter().all(|point| point[0] == 10.0));
    assert!(outcome.converged);
    assert_eq!(outcome.best, Some(3));
    assert!((outcome.verdicts[3].score.unwrap() - 1.75).abs() < 1e-9);
    assert_eq!(
        outcome.rationales[5],
        "70 % is clean and 85 % is not, so try halfway: raise Core Utilization from 70 % to 75 % for \
         a smaller die"
    );

    // The die does not shrink any further, for example because of its pins.
    let outcome = solve(
        search(AutoTuneObjective::MinArea, chip_knobs(10.0, 40.0)),
        20,
        |point| metrics(10.0, 9.0, 0, (1e6 / point[1]).max(21000.0), 1.0),
    );
    assert_eq!(outcome.points.len(), 3);
    assert_eq!(outcome.best, Some(1));
    assert!(outcome.converged);
}

#[test]
fn power_and_balance_are_found_around_the_best_trial() {
    // The slowest clock and 55 % need the least power.
    let mut knobs = chip_knobs(10.0, 40.0);
    knobs[0].max = 12.0;
    let outcome = solve(search(AutoTuneObjective::MinPower, knobs.clone()), 50, chip);
    assert_eq!(outcome.points[outcome.best.unwrap()], [12.0, 55.0]);
    assert!(outcome.converged);
    assert!(outcome.points.len() < 20, "{:?}", outcome.points);
    assert!(outcome.points.iter().all(|point| point[0] >= 10.0));
    let again = solve(search(AutoTuneObjective::MinPower, knobs.clone()), 50, chip);
    assert_eq!(outcome.points, again.points);

    // Nobody asked for a slower clock.
    let kept = Search::new(
        AutoTuneObjective::MinPower,
        knobs,
        [true, true],
        false,
        false,
    );
    let outcome = solve(kept, 50, chip);
    assert_eq!(outcome.points[outcome.best.unwrap()], [10.0, 55.0]);
    assert!(outcome.points.iter().all(|point| point[0] == 10.0));

    let outcome = solve(
        search(AutoTuneObjective::BalancedPpa, chip_knobs(10.0, 40.0)),
        50,
        chip,
    );
    let best = outcome.best.unwrap();
    assert!(outcome.converged);
    assert!(outcome.verdicts[best].score.unwrap() > 1.25);
    // No neighbour is better, and the best one meets all constraints.
    let [period, percent] = outcome.points[best][..] else {
        panic!()
    };
    assert!(
        (6.3..7.0).contains(&period) && percent == 70.0,
        "{period} {percent}"
    );
}

#[test]
fn points_that_cannot_work_are_left_out() {
    let mut search = search(AutoTuneObjective::BalancedPpa, chip_knobs(6.3, 70.0));
    search.add(vec![6.3, 70.0], chip(&[6.3, 70.0]));
    // Faster than one that is too fast already.
    search.add(vec![6.2, 70.0], chip(&[6.2, 70.0]));
    // Denser than one that is too dense already.
    search.add(vec![6.3, 75.0], chip(&[6.3, 75.0]));
    let Next::Try { point, .. } = search.next() else {
        panic!()
    };
    assert_eq!(point, [6.9, 70.0]);
}

#[test]
fn requirements_can_be_left_out() {
    let knobs = || chip_knobs(4.0, 75.0);
    let area = AutoTuneObjective::MinArea;
    let verdict = |requirements, is_partial, ended: Ended| {
        let mut search = Search::new(area, knobs(), requirements, is_partial, true);
        search.add(vec![4.0, 75.0], ended)
    };
    let broken = || metrics(4.0, 6.3, 40, 100.0, 1.0);
    assert!(!verdict([true, false], false, broken()).constraints_met);
    assert!(!verdict([false, true], false, broken()).constraints_met);
    assert!(verdict([false, false], false, broken()).constraints_met);

    // A flow that ends early does not know about violations, and says nothing about them.
    let early = |wns_ns| {
        Ended::Measured(DigitalMetrics {
            wns_ns,
            die_area_um2: Some(1.0),
            ..DigitalMetrics::default()
        })
    };
    assert!(verdict([true, true], true, early(Some(0.1))).constraints_met);
    let unknown = verdict([true, true], false, early(Some(0.1)));
    assert_eq!(unknown.missing, Some("number of DRC violations"));
    let unknown = verdict([true, true], true, early(None));
    assert_eq!(unknown.missing, Some("setup slack"));
    assert!(!unknown.constraints_met);
    // Then there is nothing to go by.
    let outcome = solve(search(area, knobs()), 9, |_| early(None));
    assert_eq!(outcome.points.len(), 1);
    assert!(!outcome.converged);

    // Timing always counts if it is the objective.
    let mut fastest = Search::new(AutoTuneObjective::MaxFmax, knobs(), [false; 2], false, true);
    assert!(!fastest.add(vec![4.0, 75.0], broken()).constraints_met);
}

#[test]
fn hold_violations_get_space_and_not_time() {
    let outcome = solve(
        search(AutoTuneObjective::CloseTiming, chip_knobs(10.0, 60.0)),
        8,
        |point| {
            let Ended::Measured(mut metrics) = metrics(point[0], 9.0, 0, 1.0, 1.0) else {
                panic!()
            };
            metrics.hold_wns_ns = Some(if point[1] > 50.0 { -0.1 } else { 0.0 });
            Ended::Measured(metrics)
        },
    );
    assert_eq!(outcome.points, [[10.0, 60.0], [10.0, 50.0]]);
    assert!(outcome.rationales[1].contains("misses hold timing by 0.1 ns"));
}

#[test]
fn a_baseline_outside_of_the_limits_is_moved_into_them() {
    let knobs = vec![
        clock(5.0, 40.0, 0.1, 4.0),
        utilization(10.0, 50.0, 5.0, 60.0),
    ];
    let outcome = solve(search(AutoTuneObjective::CloseTiming, knobs), 8, chip);
    assert_eq!(outcome.points, [[4.0, 60.0], [6.4, 50.0]]);
    assert!(
        outcome.rationales[1]
            .ends_with("lower Core Utilization from 60 % to 50 % to stay within its limits"),
        "{}",
        outcome.rationales[1]
    );
}

#[test]
fn steps_are_round_numbers() {
    for (value, step) in [
        (0.2, 0.2),
        (0.16, 0.1),
        (0.01, 0.01),
        (3.0, 2.0),
        (70.0, 50.0),
    ] {
        assert_eq!(round_step(value), step, "{value}");
    }
}
