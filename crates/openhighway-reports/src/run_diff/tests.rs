use chrono::{DateTime, Utc};
use openhighway_core::{FloorplanPlan, MacroInstancePlacement, RunMetrics};
use openhighway_workspace::{SEEDLESS_FINGERPRINT_KEY, append_run, save_report_snapshot};
use serde_json::{Value, json};

use super::*;
use crate::design_report;
use crate::tests::Fixture;

/// A finished ORFS run. `seed` is that of the global placer.
fn run(id: &str, seed: Option<u32>, digital: Value) -> RunRecord {
    let number: i64 = id.bytes().map(i64::from).sum();
    let mut run: RunRecord = serde_json::from_value(json!({
        "run_id": id,
        "label": format!("Run {id}"),
        "project_id": "p",
        "backend_id": "orfs",
        "pdk": "sky130hd",
        "started_at": DateTime::<Utc>::from_timestamp(1_700_000_000 + number, 0).unwrap(),
        "finished_at": null,
        "duration_secs": null,
        "succeeded": true,
        "metrics": RunMetrics::default(),
        "config_snapshot": { "clock_period_ns": 5.0 },
        "sources_fingerprint": "rtl",
        "floorplan_snapshot": FloorplanPlan::default(),
    }))
    .unwrap();
    run.metrics.digital = Some(serde_json::from_value(digital_metrics(digital)).unwrap());
    if let Some(seed) = seed {
        let seeds = json!({ "GPL_RANDOM_SEED": seed, "ABC_AREA": 1 });
        set(&mut run, "extra_mk_vars", seeds);
        run.sources_fingerprint = Some(format!("rtl with seed {seed}"));
        let extra = &mut run.metrics.extra;
        extra.insert(SEEDLESS_FINGERPRINT_KEY.into(), json!("rtl"));
    }
    run
}

/// Fills in what is not given.
fn digital_metrics(given: Value) -> Value {
    let mut all = serde_json::to_value(DigitalMetrics::default()).unwrap();
    for (key, value) in given.as_object().unwrap() {
        all[key] = value.clone();
    }
    all
}

fn set(run: &mut RunRecord, key: &str, value: Value) {
    run.config_snapshot
        .as_mut()
        .unwrap()
        .insert(key.into(), value);
}

fn timing(wns_ns: f64) -> Value {
    json!({ "wns_ns": wns_ns, "total_wirelength_um": 1000.0 - wns_ns, "die_area_um2": 400.0 })
}

fn try_diff(
    fixture: &Fixture,
    runs: &[RunRecord],
    base: &str,
    compare: &str,
) -> Result<RunDiffResponse> {
    for run in runs {
        append_run(&fixture.0, run).unwrap();
    }
    let request = RunDiffRequest {
        project_id: "p".into(),
        base_run_id: base.into(),
        compare_run_id: compare.into(),
    };
    diff_runs(&fixture.0, &request)
}

fn diff(name: &str, runs: &[RunRecord], base: &str, compare: &str) -> RunDiffResponse {
    let fixture = Fixture::new(&format!("run-diff-{name}"));
    try_diff(&fixture, runs, base, compare).unwrap()
}

fn metric_of<'a>(diff: &'a RunDiffResponse, key: &str) -> &'a MetricDelta {
    diff.digital_metrics.iter().find(|m| m.key == key).unwrap()
}

fn changes(diff: &RunDiffResponse) -> Vec<(&str, &str, Option<&str>, Option<&str>)> {
    let entries = diff.config_diffs.iter();
    let entries = entries.map(|entry| {
        let (base, compare) = (entry.base_value.as_deref(), entry.compare_value.as_deref());
        (entry.section.as_str(), entry.key.as_str(), base, compare)
    });
    entries.collect()
}

#[test]
fn says_for_every_metric_whether_it_is_better() {
    let base = json!({
        "wns_ns": -0.3, "hold_wns_ns": 0.1, "tns_ns": -2.0, "fmax_mhz": 200.0, "die_area_um2": 1000.0,
        "core_area_um2": 900.0, "utilization_pct": 40.0, "instance_count": 100, "total_power_mw": 0.0,
        "drc_violations": 0, "lvs_errors": 2,
    });
    let compare = json!({
        "wns_ns": -0.1, "hold_wns_ns": 0.05, "tns_ns": -2.0, "fmax_mhz": 220.0, "die_area_um2": 1100.0,
        "core_area_um2": 810.0, "utilization_pct": 44.0, "instance_count": 90, "total_power_mw": 1.5,
        "drc_violations": 3, "lvs_errors": 0, "antenna_violations": 0,
    });
    let diff = diff(
        "metrics",
        &[run("a", None, base), run("b", None, compare)],
        "a",
        "b",
    );
    let verdicts: Vec<_> = diff
        .digital_metrics
        .iter()
        .map(|m| (m.key.as_str(), m.verdict))
        .collect();
    use DeltaVerdict::*;
    assert_eq!(
        verdicts,
        [
            ("wns_ns", Improved),
            ("hold_wns_ns", Regressed),
            ("tns_ns", Unchanged),
            ("fmax_mhz", Improved),
            ("die_area_um2", Regressed),
            ("core_area_um2", Improved),
            ("utilization_pct", Changed),
            ("instance_count", Changed),
            ("total_power_mw", Regressed),
            ("drc_violations", Regressed),
            ("lvs_errors", Improved),
            // Only one of the runs has it.
            ("antenna_violations", Changed),
        ]
    );
    let wns = metric_of(&diff, "wns_ns");
    assert_eq!(
        (wns.base_value, wns.compare_value),
        (Some(-0.3), Some(-0.1))
    );
    assert_eq!((wns.delta, wns.noise_band), (Some(0.2), None));
    // In percent of the size of the number, so that the sign is that of the difference.
    assert!((wns.delta_pct.unwrap() - 66.667).abs() < 0.001);
    let antenna = metric_of(&diff, "antenna_violations");
    assert_eq!(
        (antenna.base_value, antenna.compare_value),
        (None, Some(0.0))
    );
    assert_eq!((antenna.delta, antenna.delta_pct), (None, None));
    assert_eq!(metric_of(&diff, "total_power_mw").delta_pct, None);
    assert!(diff.same_sources_fingerprint);
    assert_eq!(diff.seed_noise, None);
    let Some(warning) = diff.warnings.first() else {
        panic!("no design report was kept");
    };
    assert_eq!(
        (diff.warnings.len(), warning.as_str()),
        (
            1,
            "Corners and critical paths are not compared, because no design report was kept of both runs"
        )
    );
}

#[test]
fn unknown_runs_name_those_that_exist() {
    let fixture = Fixture::new("run-diff-unknown");
    let error = try_diff(&fixture, &[], "a", "b").unwrap_err();
    assert!(matches!(&error, CoreError::NotFound(_)), "{error:?}");
    assert_eq!(
        error.to_string(),
        "not found: run 'a'. This project has no runs yet"
    );

    let runs: Vec<_> = ["a", "b"].map(|id| run(id, None, timing(0.0))).into();
    let error = try_diff(&fixture, &runs, "a", "nope").unwrap_err();
    assert!(matches!(&error, CoreError::NotFound(_)), "{error:?}");
    assert_eq!(
        error.to_string(),
        "not found: run 'nope'. The last runs are b (Run b), a (Run a)"
    );
}

#[test]
fn seeds_tell_how_much_noise_there_is() {
    let mut runs = vec![
        run("a", Some(1), timing(-0.10)),
        run("b", Some(2), timing(-0.20)),
        run("c", Some(3), timing(-0.16)),
        run("d", None, timing(-0.15)),
        run("x", Some(1), timing(-0.22)),
        run("y", Some(1), timing(-0.40)),
    ];
    set(&mut runs[3], "extra_mk_vars", json!({ "ABC_AREA": 1 }));
    // Other settings, with about the same result and with a worse one.
    for (run, utilization) in runs[4..].iter_mut().zip([50, 70]) {
        set(run, "core_utilization", json!(utilization));
        let other = format!("rtl at {utilization}");
        run.sources_fingerprint = Some(format!("{other} with seed 1"));
        run.metrics
            .extra
            .insert(SEEDLESS_FINGERPRINT_KEY.into(), json!(other));
    }
    let same = diff("seeds-same", &runs, "a", "x");
    let noise = same.seed_noise.as_ref().unwrap();
    // The run without a seed has the default one.
    assert_eq!(
        (noise.sample_count, noise.run_ids.join(" ")),
        (4, "a b c d".into())
    );
    assert_eq!(noise.method.as_deref(), Some("student_t_95"));
    assert_eq!(noise.confidence_pct, Some(95.0));
    // The deviation is 0.0411299, and t is 3.182446 for four runs.
    let band = 3.182446 * 2f64.sqrt() * (0.005075f64 / 3.0).sqrt();
    let is_band = |value: Option<f64>| (value.unwrap() - band).abs() < 1e-9;
    assert!(is_band(noise.wns_band_ns) && is_band(noise.wirelength_band_um));
    assert_eq!(
        (noise.area_band_um2, noise.power_band_mw),
        (Some(0.0), None)
    );
    assert!(!same.same_sources_fingerprint);

    let inside = diff("seeds-inside", &runs, "d", "b");
    assert_eq!(metric_of(&inside, "wns_ns").delta, Some(-0.05));
    assert!(is_band(metric_of(&inside, "wns_ns").noise_band));
    assert_eq!(
        metric_of(&inside, "wns_ns").verdict,
        DeltaVerdict::WithinNoise
    );
    assert_eq!(
        metric_of(&inside, "total_wirelength_um").verdict,
        DeltaVerdict::WithinNoise
    );
    assert_eq!(
        metric_of(&inside, "die_area_um2").verdict,
        DeltaVerdict::Unchanged
    );
    assert!(inside.same_sources_fingerprint);
    assert!(
        inside
            .warnings
            .iter()
            .any(|w| w.contains("apart from their seeds"))
    );
    let outside = diff("seeds-outside", &runs, "d", "y");
    assert_eq!(
        metric_of(&outside, "wns_ns").verdict,
        DeltaVerdict::Regressed
    );
    assert!(
        !outside
            .warnings
            .iter()
            .any(|w| w.contains("apart from their seeds"))
    );

    // The seeds are settings all the same.
    let seed = (
        "config",
        "extra_mk_vars.GPL_RANDOM_SEED",
        Some("1"),
        Some("2"),
    );
    assert_eq!(changes(&diff("seeds-config", &runs, "a", "b")), [seed]);

    // Other runs of the project are better than nothing.
    let others = diff("seeds-others", &runs, "x", "y");
    assert_eq!(
        others.seed_noise.as_ref().unwrap().run_ids.join(" "),
        "a b c d"
    );
    assert!(
        others.warnings.iter().any(|w| w.contains("4 other runs")),
        "{:?}",
        others.warnings
    );
}

#[test]
fn nothing_is_noise_without_enough_different_runs() {
    let seeds = |name: &str, change: fn(&mut RunRecord)| {
        let values = [(1, "a", -0.1), (2, "b", -0.2), (3, "c", -0.3)];
        let mut runs: Vec<_> = values
            .map(|(seed, id, wns)| run(id, Some(seed), timing(wns)))
            .into();
        change(runs.last_mut().unwrap());
        diff(&format!("few-{name}"), &runs, "a", "b").seed_noise
    };
    assert_eq!(seeds("all", |_| ()).unwrap().sample_count, 3);
    assert_eq!(seeds("failed", |run| run.succeeded = false), None);
    assert_eq!(seeds("pdk", |run| run.pdk = "gf180".into()), None);
    assert_eq!(
        seeds("stage", |run| run.target_node_id = Some("place".into())),
        None
    );
    assert_eq!(
        seeds("config", |run| set(run, "core_utilization", json!(50))),
        None
    );
    assert_eq!(seeds("legacy", |run| run.floorplan_snapshot = None), None);
    let other_rtl = |run: &mut RunRecord| {
        run.metrics
            .extra
            .insert(SEEDLESS_FINGERPRINT_KEY.into(), json!("other rtl"));
    };
    assert_eq!(seeds("rtl", other_rtl), None);
    // Only the whole fingerprint was recorded before version 1.2.0.
    let mut old = [
        run("a", Some(1), timing(-0.1)),
        run("b", Some(2), timing(-0.2)),
    ];
    old[1].metrics.extra.clear();
    let old = diff("few-old", &old, "a", "b");
    assert!(!old.same_sources_fingerprint);
    assert!(
        old.warnings.iter().any(|w| w.contains("before 1.2.0")),
        "{:?}",
        old.warnings
    );
    // With the same seed, that is enough.
    let mut old = [1, 1].map(|seed| run("a", Some(seed), timing(-0.1)));
    old[0].run_id = "old".into();
    old[0].metrics.extra.clear();
    let old = diff("few-same-seed", &old, "old", "a");
    assert!(old.same_sources_fingerprint);
    assert!(
        !old.warnings.iter().any(|w| w.contains("seeds")),
        "{:?}",
        old.warnings
    );
    assert_eq!(seeds("unknown", |run| run.metrics.extra.clear()), None);
    let resumed = |run: &mut RunRecord| {
        run.metrics
            .extra
            .insert("flow_resume".into(), json!({ "from_node_id": "cts" }));
    };
    assert_eq!(seeds("resumed", resumed), None);
    // What the default is makes no difference.
    let default = |run: &mut RunRecord| set(run, "core_utilization", json!(40));
    assert_eq!(seeds("default", default).unwrap().sample_count, 3);

    // The same seed has the same result.
    let values = [
        ("a", 1, -0.1),
        ("b", 2, -0.2),
        ("c", 2, -0.2),
        ("d", 1, -0.1),
    ];
    let runs = values.map(|(id, seed, wns)| run(id, Some(seed), timing(wns)));
    assert_eq!(diff("few-repeated", &runs, "a", "b").seed_noise, None);
    // So does a run that leaves it out, if this is the default.
    let values = [
        ("a", Some(1), -0.1),
        ("b", Some(2), -0.2),
        ("c", None, -0.1),
    ];
    let mut runs = values.map(|(id, seed, wns)| run(id, seed, timing(wns)));
    set(&mut runs[2], "extra_mk_vars", json!({ "ABC_AREA": 1 }));
    assert_eq!(diff("few-default", &runs, "a", "b").seed_noise, None);
    runs[2].metrics.digital.as_mut().unwrap().wns_ns = Some(-0.3);
    let noise = diff("few-other", &runs, "a", "b").seed_noise.unwrap();
    assert_eq!(noise.sample_count, 3);
    let band = noise.wns_band_ns.unwrap();
    assert!((band - 0.608487).abs() < 1e-6, "{band}");
}

/// Half of the range of three runs was less than what most of them differ.
#[test]
fn seeds_alone_never_make_a_run_better_or_worse() {
    let wide = |diff: &RunDiffResponse| {
        let mut warnings = diff.warnings.iter();
        warnings.any(|w| w.contains("95% interval") && w.contains("5 or more seeds"))
    };
    for (i, slacks) in [
        [-0.10, -0.20, -0.30],
        [-0.10, -0.101, -0.45],
        [0.02, -0.03, 0.011],
        [-1.7, -1.2, -1.21],
    ]
    .iter()
    .enumerate()
    {
        let runs = [("a", 1, 0), ("b", 2, 1), ("c", 3, 2)]
            .map(|(id, seed, slack)| run(id, Some(seed), timing(slacks[slack])));
        for (base, compare) in [("a", "b"), ("b", "a"), ("a", "c"), ("c", "a"), ("b", "c")] {
            let diff = diff(&format!("alone-{i}-{base}{compare}"), &runs, base, compare);
            for metric in &diff.digital_metrics {
                let is_noise = [DeltaVerdict::WithinNoise, DeltaVerdict::Unchanged];
                assert!(is_noise.contains(&metric.verdict), "{slacks:?}: {metric:?}");
            }
            assert_eq!(diff.seed_noise.as_ref().unwrap().sample_count, 3);
            assert!(wide(&diff), "{:?}", diff.warnings);
        }
    }
    // Five of them are enough, and a run that is much worse still is.
    let slacks = [-0.10, -0.12, -0.11, -0.13, -0.09, -0.60];
    let mut runs: Vec<_> = ["a", "b", "c", "d", "e", "worse"]
        .iter()
        .zip(slacks)
        .enumerate()
        .map(|(i, (id, slack))| run(id, Some(i as u32 + 1), timing(slack)))
        .collect();
    let worse = runs.last_mut().unwrap();
    set(worse, "core_utilization", json!(70));
    worse.sources_fingerprint = Some("other".into());
    let other = json!("rtl at 70");
    let extra = &mut worse.metrics.extra;
    extra.insert(SEEDLESS_FINGERPRINT_KEY.into(), other);
    let found = diff("alone-five", &runs, "a", "worse");
    assert_eq!(found.seed_noise.as_ref().unwrap().sample_count, 5);
    assert!(!wide(&found), "{:?}", found.warnings);
    assert_eq!(metric_of(&found, "wns_ns").verdict, DeltaVerdict::Regressed);
}

#[test]
fn compares_corners_and_paths_of_the_reports() {
    let fixture = Fixture::new("run-diff-reports");
    let path = |path_type: &str, endpoint: &str, slack_ns: f64| {
        json!({
            "rank": 1, "path_type": path_type, "startpoint": "u_fifo/rp[0]", "endpoint": endpoint,
            "clock_group": "clk", "corner": "ss", "slack_ns": slack_ns, "arrival_ns": null,
            "required_ns": null, "logic_levels": null,
        })
    };
    let corner = |name: &str, setup: f64, hold: f64, tns: f64, power: f64| {
        json!({
            "corner_name": name, "setup_wns_ns": setup, "setup_tns_ns": tns, "hold_wns_ns": hold,
            "hold_tns_ns": null, "max_slew_violations": null, "max_cap_violations": null,
            "total_power_mw": power, "passed": true,
        })
    };
    let save = |id: &str, stage: &str, paths: Vec<Value>, corners: Vec<Value>| {
        let report: DesignReport = serde_json::from_value(json!({
            "project_id": "p", "backend_id": "orfs", "stage": stage, "power": null,
            "critical_paths": paths, "hierarchy_area": [], "sta_corners": corners,
        }))
        .unwrap();
        save_report_snapshot(&fixture.0, "p", id, &report).unwrap();
    };
    save(
        "a",
        "finish",
        vec![
            path("setup", "fixed", -0.5),
            path("setup", "worse", -0.4),
            path("setup", "much_worse", -0.3),
            path("setup", "better", -0.3),
            path("setup", "noisy", -0.2),
            path("setup", "gone", -0.1),
            path("setup", "same", -0.1),
            path("setup", "_0123_", 0.01),
            path("hold", "noisy", 0.1),
        ],
        vec![
            corner("ss", -0.5, 0.2, -3.0, 1.0),
            corner("tt", 1.0, 0.2, 0.0, 1.0),
            corner("ff", 2.0, 0.1, 0.0, 1.0),
            corner("fs", 2.0, 0.1, 0.0, 1.0),
            corner("old", 2.0, 0.1, 0.0, 1.0),
        ],
    );
    save(
        "b",
        "finish",
        vec![
            path("setup", "much_worse", -0.9),
            path("setup", "worse", -0.6),
            path("setup", "noisy", -0.23),
            path("setup", "new", -0.2),
            path("setup", "better", -0.1),
            path("setup", "same", -0.1),
            path("setup", "_0123_", -0.01),
            path("setup", "fixed", 0.1),
            path("hold", "noisy", 0.07),
        ],
        vec![
            corner("ss", -0.9, 0.2, -3.0, 1.0),
            corner("tt", 1.03, 0.2, 0.0, 1.0),
            corner("ff", 2.0, 0.1, 0.0, 1.2),
            corner("fs", 2.5, 0.0, 0.0, 1.0),
        ],
    );
    let mut runs = vec![
        run("a", Some(1), timing(-0.53)),
        run("b", Some(2), timing(-0.54)),
        run("c", Some(3), timing(-0.55)),
    ];
    let result = try_diff(&fixture, &runs, "a", "b").unwrap();
    let statuses: Vec<_> = result
        .path_deltas
        .iter()
        .map(|p| (p.endpoint.as_str(), p.status.as_str()))
        .collect();
    assert_eq!(
        statuses,
        [
            ("_0123_", "new_violation"),
            ("much_worse", "regressed"),
            ("worse", "regressed"),
            // There is no band for the hold slack.
            ("noisy", "regressed"),
            ("new", "added"),
            ("noisy", "within_noise"),
            ("same", "unchanged"),
            ("better", "improved"),
            ("fixed", "fixed_violation"),
            ("gone", "removed"),
        ]
    );
    let much_worse = &result.path_deltas[1];
    assert_eq!(much_worse.delta_slack_ns, Some(-0.6));
    assert_eq!(
        (much_worse.path_type.as_str(), much_worse.corner.as_deref()),
        ("setup", Some("ss"))
    );
    let verdicts: Vec<_> = result
        .corner_timing
        .iter()
        .map(|c| (c.corner_name.as_str(), c.verdict))
        .collect();
    use DeltaVerdict::*;
    assert_eq!(
        verdicts,
        [
            ("ss", Regressed),
            ("tt", WithinNoise),
            // Only the power is different.
            ("ff", Regressed),
            // Better for setup, worse for hold.
            ("fs", Changed),
            ("old", Changed),
        ]
    );
    let ss = &result.corner_timing[0];
    assert_eq!(
        (ss.base_setup_wns_ns, ss.compare_setup_wns_ns),
        (Some(-0.5), Some(-0.9))
    );
    assert_eq!(
        (ss.delta_setup_wns_ns, ss.delta_hold_wns_ns),
        (Some(-0.4), Some(0.0))
    );
    assert_eq!(
        (ss.delta_setup_tns_ns, ss.delta_power_mw),
        (Some(0.0), Some(0.0))
    );
    let apart_from_seeds = result.warnings.iter().filter(|w| !w.contains("seeds"));
    assert_eq!(apart_from_seeds.count(), 0, "{:?}", result.warnings);

    // Cells of other sources may have the same number. Runs that stop early have other reports.
    save("d", "place", vec![path("setup", "_0123_", 0.02)], vec![]);
    runs.truncate(0);
    runs.push(RunRecord {
        sources_fingerprint: Some("other".into()),
        target_node_id: Some("place".into()),
        ..run("d", None, timing(0.02))
    });
    let result = try_diff(&fixture, &runs, "a", "d").unwrap();
    for expected in [
        "different target stages: the whole flow and place",
        "different stages: finish and place",
        "generated names",
    ] {
        let has = result.warnings.iter().any(|w| w.contains(expected));
        assert!(has, "{expected}: {:?}", result.warnings);
    }
}

#[test]
fn the_last_run_may_still_have_its_report_in_place() {
    let fixture = Fixture::new("run-diff-latest");
    fixture.file(
        "reports/sky130hd/top/base/6_openhighway_timing.rpt",
        include_str!("../fixtures/orfs_timing.rpt"),
        0,
    );
    let report = design_report(&fixture.0, "p").unwrap();
    save_report_snapshot(&fixture.0, "p", "a", &report).unwrap();
    let now = |id: &str, offset: i64| RunRecord {
        started_at: Utc::now() + chrono::TimeDelta::hours(offset),
        ..run(id, None, timing(-0.1))
    };
    let result = try_diff(&fixture, &[now("a", -48), now("b", -24)], "a", "b").unwrap();
    assert_eq!(result.warnings, [""; 0]);
    assert_eq!(result.path_deltas.len(), report.critical_paths.len());
    assert!(
        result
            .path_deltas
            .iter()
            .all(|path| path.status == "unchanged")
    );

    // This one has left no reports of its own.
    let result = try_diff(&fixture, &[now("c", 1)], "a", "c").unwrap();
    assert_eq!(result.path_deltas, []);
    let [warning] = &result.warnings[..] else {
        panic!("{:?}", result.warnings);
    };
    assert!(
        warning.ends_with("no design report was kept of the compared run"),
        "{warning}"
    );
}

#[test]
fn lists_what_is_different_in_the_settings() {
    let mut base = run("a", None, timing(0.0));
    let mut compare = run("b", None, timing(0.0));
    base.config_snapshot = serde_json::from_value(json!({
        "clock_period_ns": 10, "core_utilization": 55, "notes": "", "abc_area": "delay",
        "extra_mk_vars": "{\"GRT_SEED\": 1, \"ABC_AREA\": \"1\"}",
        "lanes": ["a", "b"],
    }))
    .unwrap();
    compare.config_snapshot = serde_json::from_value(json!({
        "clock_period_ns": 10.0, "extra_mk_vars": { "GRT_SEED": 2, "ABC_AREA": 1, "NEW": true },
        "lanes": ["b"],
    }))
    .unwrap();
    let sram = MacroInstancePlacement {
        instance_name: "u_sram".into(),
        macro_name: "sram".into(),
        x_um: 10.0,
        y_um: 20.0,
        orientation: "N".into(),
        halo_um: None,
        locked: false,
    };
    let pll = MacroInstancePlacement {
        instance_name: "u_pll".into(),
        ..sram.clone()
    };
    base.floorplan_snapshot = Some(FloorplanPlan {
        die_area_um: Some([0.0, 0.0, 100.0, 100.0]),
        macro_placements: vec![sram.clone(), pll.clone()],
        io_pin_groups: serde_json::from_value(json!([
            { "edge": "north", "patterns": ["clk", "rst_n"] },
            { "edge": "north", "patterns": ["data"] },
        ]))
        .unwrap(),
        ..FloorplanPlan::default()
    });
    compare.floorplan_snapshot = Some(FloorplanPlan {
        die_area_um: Some([0.0, 0.0, 120.5, 100.0]),
        // The order makes no difference.
        macro_placements: vec![pll, MacroInstancePlacement { x_um: 12.5, ..sram }],
        io_pin_groups: serde_json::from_value(json!([
            { "edge": "north", "patterns": ["rst_n", "clk"] },
            { "edge": "north", "patterns": ["d.*"] },
        ]))
        .unwrap(),
        ..FloorplanPlan::default()
    });
    compare.pdk = "sky130hs".into();
    compare.target_node_id = Some("route".into());
    let result = diff("config", &[base.clone(), compare.clone()], "a", "b");
    assert_eq!(
        changes(&result),
        [
            // The default is 40.
            ("config", "core_utilization", Some("55"), Some("40")),
            ("config", "extra_mk_vars.GRT_SEED", Some("1"), Some("2")),
            ("config", "extra_mk_vars.NEW", None, Some("true")),
            ("config", "lanes", Some("a, b"), Some("b")),
            (
                "floorplan",
                "die_area_um",
                Some("0, 0, 100, 100"),
                Some("0, 0, 120.5, 100")
            ),
            (
                "floorplan",
                "io_pin_groups.north#2.patterns",
                Some("data"),
                Some("d.*")
            ),
            (
                "floorplan",
                "io_pin_groups.north.patterns",
                Some("clk, rst_n"),
                Some("rst_n, clk")
            ),
            (
                "floorplan",
                "macro_placements.u_sram.x_um",
                Some("10"),
                Some("12.5")
            ),
            ("project", "pdk", Some("sky130hd"), Some("sky130hs")),
            ("project", "target_node_id", None, Some("route")),
        ]
    );
    assert!(
        result.warnings[0].contains("different target stages: the whole flow and route"),
        "{:?}",
        result.warnings
    );

    // Records of earlier versions have less.
    base.floorplan_snapshot = None;
    base.config_snapshot = None;
    base.sources_fingerprint = None;
    let result = diff("config-legacy", &[base, compare], "a", "b");
    assert!(
        changes(&result)
            .iter()
            .all(|(section, ..)| *section == "project")
    );
    for expected in [
        "The configuration is not compared, because it was not recorded for the base run",
        "The floorplan is not compared",
        "It is not known",
    ] {
        let has = result.warnings.iter().any(|w| w.starts_with(expected));
        assert!(has, "{expected}: {:?}", result.warnings);
    }
}

#[test]
fn compares_the_corners_of_analog_runs() {
    let analog = |id: &str, sim_view: &str, corners: Value| {
        let mut run = run(id, None, json!({}));
        run.backend_id = "spice".into();
        run.metrics.digital = None;
        run.metrics.analog_corners = serde_json::from_value(corners).unwrap();
        run.sim_view = serde_json::from_value(json!(sim_view)).unwrap();
        set(
            &mut run,
            "specs",
            json!("dc_gain_db >= 60, SETTLING <= 2e-6"),
        );
        run
    };
    let corner = |name: &str, passed: bool, gain: f64, specs: Value| {
        json!({
            "corner_name": name, "process": "tt", "voltage_v": 1.8, "temperature_c": 25.0,
            "dc_gain_db": gain, "ugbw_hz": null, "phase_margin_deg": 60.0, "power_mw": 0.5,
            "non_sat_mosfets": 1, "passed": passed, "custom_specs": specs,
        })
    };
    let base = corner(
        "tt_25c",
        true,
        62.0,
        json!({ "settling": 1e-9, "swing": 1.0, "old": 1.0 }),
    );
    let compare = corner(
        "tt_25c",
        false,
        58.0,
        json!({ "settling": 1.5e-9, "swing": 1.2, "ripple": 0.1 }),
    );
    let slow = corner("ss_125c", true, 60.0, json!({}));
    let base = analog("a", "schematic", json!([base]));
    let compare = analog("b", "post_layout_pex", json!([compare, slow]));
    let result = diff("analog", &[base, compare], "a", "b");
    assert_eq!(result.warnings, [""; 0]);
    assert_eq!(
        (result.digital_metrics.len(), result.corner_timing.len()),
        (0, 0)
    );
    assert_eq!(
        changes(&result),
        [(
            "project",
            "sim_view",
            Some("schematic"),
            Some("post_layout_pex")
        )]
    );
    let [typical, slow] = &result.analog_corners[..] else {
        panic!("{:?}", result.analog_corners);
    };
    assert_eq!(
        (typical.base_passed, typical.compare_passed),
        (Some(true), Some(false))
    );
    let metrics: Vec<_> = typical
        .metrics
        .iter()
        .map(|m| (m.key.as_str(), m.delta, m.verdict))
        .collect();
    use DeltaVerdict::*;
    assert_eq!(
        metrics,
        [
            ("dc_gain_db", Some(-4.0), Regressed),
            ("phase_margin_deg", Some(0.0), Unchanged),
            ("power_mw", Some(0.0), Unchanged),
            ("non_sat_mosfets", Some(0.0), Unchanged),
            ("old", None, Changed),
            ("ripple", None, Changed),
            // Half a nanosecond is a lot here. The limit says that less is better.
            ("settling", Some(5e-10), Regressed),
            ("swing", Some(0.2), Changed),
        ]
    );
    assert_eq!((slow.base_passed, slow.compare_passed), (None, Some(true)));
    assert!(
        slow.metrics
            .iter()
            .all(|m| m.verdict == Changed && m.delta.is_none())
    );
}

#[test]
fn differences_have_no_rounding_errors() {
    for (base, compare, expected) in [
        (0.1, 0.3, 0.2),
        (-0.3, -0.1, 0.2),
        (1.1e9, 1.3e9, 2e8),
        (1e-12, 3e-12, 2e-12),
        (5.0, 5.0, 0.0),
        (0.0, 1e-300, 1e-300),
        (1.0, 1.0 + 1e-10, 1e-10),
        (123456789.0, 123456789.25, 0.25),
    ] {
        let delta: f64 = difference(base, compare);
        assert!(
            (delta - expected).abs() <= expected * 1e-3,
            "{base} {compare}: {delta}"
        );
    }
    assert_eq!(difference(0.1, 0.3).to_string(), "0.2");
    assert_eq!(difference(-0.55, -0.6).to_string(), "-0.05");
}
