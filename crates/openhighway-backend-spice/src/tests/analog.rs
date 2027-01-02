//! Analyses that are configured in the project, device tables, and Monte Carlo analyses.

use super::*;
use crate::config::{Sweep, Variation, deck};
use openhighway_core::{
    AcSweepType, AnalogAnalysisSpec, AnalogMeasurementSpec, AnalogSetupConfig, MonteCarloMode,
};

fn measure(name: &str, analysis: &str, expression: &str) -> AnalogMeasurementSpec {
    AnalogMeasurementSpec {
        name: name.into(),
        analysis: analysis.into(),
        expression: expression.into(),
        unit: None,
    }
}

const OP: AnalogAnalysisSpec = AnalogAnalysisSpec::Op {
    include_device_table: true,
};
const TRAN: AnalogAnalysisSpec = AnalogAnalysisSpec::Tran {
    step_ns: 1.0,
    stop_ns: 500.0,
    start_ns: None,
    max_step_ns: None,
};

fn ac(start_hz: f64, stop_hz: f64) -> AnalogAnalysisSpec {
    AnalogAnalysisSpec::Ac {
        sweep_type: AcSweepType::Dec,
        points: 20,
        start_hz,
        stop_hz,
        output_node: Some("X1.out".into()),
    }
}

fn dc(source: &str, start: f64, stop: f64, step: f64) -> AnalogAnalysisSpec {
    AnalogAnalysisSpec::Dc {
        source: source.into(),
        start,
        stop,
        step,
        second_source: None,
        second_start: None,
        second_stop: None,
        second_step: None,
    }
}

fn noise(output: &str, source: &str) -> AnalogAnalysisSpec {
    AnalogAnalysisSpec::Noise {
        output_node: output.into(),
        reference_node: Some("ref".into()),
        input_source: source.into(),
        sweep_type: AcSweepType::Oct,
        points: 5,
        start_hz: 10.0,
        stop_hz: 1e8,
    }
}

fn configured(
    analyses: Vec<AnalogAnalysisSpec>,
    measurements: Vec<AnalogMeasurementSpec>,
) -> ProjectManifest {
    let mut project = sample_project();
    project.analog_setup = Some(AnalogSetupConfig {
        analyses,
        measurements,
        monte_carlo: None,
        ..Default::default()
    });
    project
}

fn runner(project: &ProjectManifest) -> String {
    Setup::of(project).unwrap().runner()
}

#[test]
fn configured_analyses_run_one_after_the_other() {
    let nested = AnalogAnalysisSpec::Dc {
        source: "Vin".into(),
        start: 1.8,
        stop: 0.0,
        step: -0.01,
        second_source: Some("temp".into()),
        second_start: Some(-40.0),
        second_stop: Some(125.0),
        second_step: Some(55.0),
    };
    let late = AnalogAnalysisSpec::Tran {
        step_ns: 0.5,
        stop_ns: 2e4,
        start_ns: None,
        max_step_ns: Some(2.0),
    };
    let project = configured(
        vec![OP, ac(1.0, 1e9), TRAN, late, nested, noise("out", "Vin")],
        vec![
            measure(
                "Slew",
                "tran",
                "trig v(out) val=0.3 rise=1 targ v(out) val=1.5 rise=1",
            ),
            measure("vout_op", "op", "find v(out)"),
            measure("total", "noise", "onoise_total"),
            measure("spot", "noise", "find onoise_spectrum at=1k"),
        ],
    );
    let text = runner(&project);
    let lines = [
        ".meas tran slew trig v(out) val=0.3 rise=1 targ v(out) val=1.5 rise=1",
        ".control",
        "op",
        "show m,n,q,d,v,i > .devices.txt",
        "write op.raw",
        "let vout_op = v(out)",
        "ac dec 20 1 1000000000",
        "set filetype=ascii",
        "write ac.raw",
        "tran 1n 500n",
        "set filetype=binary",
        "write tran.raw",
        "tran 0.5n 20000n 0n 2n",
        "write tran_2.raw",
        "dc Vin 1.8 0 -0.01 temp -40 125 55",
        "write dc.raw",
        "noise v(out,ref) Vin oct 5 10 100000000",
        "print onoise_total inoise_total",
        "let total = onoise_total",
        "setplot previous",
        "write noise.raw",
        "print spot",
        "quit 0",
        ".endc",
    ];
    let mut rest = text.as_str();
    for line in lines {
        let found = rest.split_once(&format!("\n{line}\n"));
        let (_, after) = found.unwrap_or_else(|| panic!("no '{line}' in the rest of {text}"));
        rest = after;
        // Two lines may follow each other directly.
        rest = &text[text.len() - rest.len() - 1..];
    }
    // The gain is measured where the AC analysis says.
    let backend = SpiceBackend::new();
    assert_eq!(backend.sweep(&project).unwrap().output_node, "x1.out");
}

#[test]
fn projects_without_configured_analyses_are_unchanged() {
    let before = decks(&sample_project());
    assert_eq!(decks(&configured(vec![], vec![])), before);
    // Otherwise, there is a preview of the testbench.
    let files = decks(&configured(vec![OP], vec![]));
    assert_eq!(files.len(), before.len() + 1);
    assert!(files["testbench.spice"].contains("../../spice/opamp_top.spice"));
    assert!(files["testbench.spice"].contains("\nop\n"));
}

#[test]
fn configured_analyses_never_conflict_with_the_netlist() {
    let setup = Setup::of(&configured(vec![TRAN], vec![])).unwrap();
    let build =
        |netlist: &str| testbench(&["a.spice".into()], &scan(netlist), "amp", 2.0, &setup).unwrap();
    let (text, warning) = build("V1 a 0 1\n.control\nop\n.endc\n");
    assert!(!text.contains(".control"), "{text}");
    assert!(warning.unwrap().contains("`.control` section of its own"));

    let (text, warning) = build("V1 a 0 1\n.ac dec 10 1 1g\n");
    assert_eq!(text.matches(".control").count(), 1);
    assert!(text.contains("\ntran 1n 500n\n") && !text.contains("\nac "));
    assert!(
        warning
            .unwrap()
            .contains("replace those of the netlist (`.ac dec 10 1 1g`)")
    );

    // A bare amplifier needs a circuit around it, but a netlist with one does not.
    const AMP: &str = ".subckt amp inp inn out\n.ends\n";
    let (text, warning) = build(AMP);
    assert!(
        text.contains(" amp\n") && text.contains("Vin inp 0"),
        "{text}"
    );
    assert_eq!(warning, None);
    let (text, _) = build(&format!("{AMP}Vin a 0 1\nX1 a b b amp\n"));
    assert!(!text.contains(" amp\n"), "{text}");
}

#[test]
fn exported_testbenches_stay_testbenches_with_configured_analyses() {
    let export = |netlist: &str, has_setup| adapt_export(netlist, |_| false, has_setup);
    let cell = "**.subckt amp inp out\nR1 inp out 1k\n**.ends\n";
    let bench = "**.subckt tb\nV1 a 0 1\nR1 a 0 1k\n**.ends\n";
    let probed = "**.subckt tb out\nV1 out 0 1\n**.ends\n";
    assert!(export(cell, true).starts_with(".subckt amp"));
    assert!(export(bench, true).starts_with("**.subckt tb"));
    assert!(export(probed, true).starts_with("**.subckt tb"));
    // As before.
    assert!(export(bench, false).starts_with(".subckt tb"));
}

#[test]
fn rejects_invalid_or_unsafe_analyses() {
    let inf = f64::INFINITY;
    let second = |source: Option<&str>, step: Option<f64>| AnalogAnalysisSpec::Dc {
        source: "Vin".into(),
        start: 0.0,
        stop: 1.0,
        step: 0.1,
        second_source: source.map(String::from),
        second_start: Some(0.0),
        second_stop: Some(1.0),
        second_step: step,
    };
    let tran = |step_ns, stop_ns, start_ns, max_step_ns| AnalogAnalysisSpec::Tran {
        step_ns,
        stop_ns,
        start_ns,
        max_step_ns,
    };
    let analyses = [
        ac(0.0, 1e9),
        ac(-1.0, 1e9),
        ac(1e3, 1e3),
        ac(1.0, inf),
        ac(f64::NAN, 1.0),
        tran(0.0, 1.0, None, None),
        tran(1.0, 0.0, None, None),
        tran(1.0, 1e12, None, None),
        tran(1.0, 10.0, Some(10.0), None),
        tran(1.0, 10.0, Some(-1.0), None),
        tran(1.0, 10.0, None, Some(0.0)),
        dc("Vin", 0.0, 1.8, 0.0),
        dc("Vin", 0.0, 1.8, -0.1),
        dc("Vin\nquit", 0.0, 1.8, 0.1),
        dc("out", 0.0, 1.8, 0.1),
        dc("", 0.0, 1.8, 0.1),
        second(Some("Vdd"), None),
        second(None, Some(0.1)),
        second(Some("V dd"), Some(0.1)),
        noise("out) quit", "Vin"),
        noise("", "Vin"),
        noise("out", "out"),
        noise("out", "Vin;"),
    ];
    for analysis in analyses {
        let project = configured(vec![analysis.clone()], vec![]);
        let result = SpiceBackend::new().generate_config(&project);
        assert!(
            matches!(result, Err(CoreError::Config(_))),
            "accepted: {analysis:?}"
        );
    }
    let measurements = [
        ("bad name", "tran", "max v(out)"),
        ("", "tran", "max v(out)"),
        ("tb_x", "tran", "max v(out)"),
        ("x", "tran", ""),
        ("x", "tran", "max v(out)\n.control"),
        ("x", "tran", "max v(out) ; quit"),
        ("x", "tran", "max `id`"),
        ("x", "tf", "max v(out)"),
        // There is no such analysis.
        ("x", "ac", "max vdb(out)"),
        ("x", "op", "trig v(out) val=1 rise=1"),
        ("x", "op", "v(out) > /tmp/x"),
        ("x", "op", "find"),
    ];
    for (name, analysis, expression) in measurements {
        let measurement = measure(name, analysis, expression);
        let project = configured(vec![OP, TRAN], vec![measurement]);
        let result = SpiceBackend::new().generate_config(&project);
        assert!(
            matches!(result, Err(CoreError::Config(_))),
            "accepted: {name} {analysis} {expression:?}"
        );
    }
    let twice = vec![
        measure("x", "tran", "max v(a)"),
        measure("X", "tran", "max v(b)"),
    ];
    let result = SpiceBackend::new().generate_config(&configured(vec![TRAN], twice));
    assert!(result.unwrap_err().to_string().contains("defined twice"));
}

#[test]
fn measurements_are_never_ignored() {
    let problem = |analyses, measurement| {
        let project = configured(analyses, vec![measurement]);
        match SpiceBackend::new().generate_config(&project) {
            Err(CoreError::Config(problem)) => problem,
            other => panic!("{other:?}"),
        }
    };
    let gain = || measure("gain", "ac", "max vdb(out)");
    for analyses in [vec![], vec![TRAN]] {
        let text = problem(analyses, gain());
        assert!(
            text.contains("'gain' belongs to an analysis of type 'ac'"),
            "{text}"
        );
    }
    for analyses in [vec![], vec![TRAN]] {
        let text = problem(analyses.clone(), measure(" ", "tran", "max v(out)"));
        assert!(text.contains("'max v(out)' has no name"), "{text}");
        let text = problem(analyses, measure("peak", "tran", " "));
        assert!(text.contains("'peak': it has no expression"), "{text}");
    }
    let nothing = configured(vec![], vec![]);
    assert!(Setup::of(&nothing).unwrap().is_empty());
}

#[test]
fn trials_use_the_statistical_models() {
    use MonteCarloMode::{Both, Mismatch, Process};
    let schema = SpiceBackend::new().config_schema();
    let build = |pdk: &str, mode| {
        let mut project = sample_project();
        project.pdk = pdk.into();
        let sweep = Sweep::of(&project, &schema).unwrap();
        let corner = sweep.corner("ss_125c").unwrap();
        deck(&project, &sweep, &corner, Some(Variation { mode, seed: 7 }))
    };
    let cases: [(&str, MonteCarloMode, &[&str]); 9] = [
        ("sky130A", Mismatch, &["\" ss_mm\n"]),
        ("sky130A", Process, &["\" mc\n"]),
        ("sky130B", Both, &["\" mc\n", ".param mc_mm_switch=1\n"]),
        (
            "gf180mcuD",
            Mismatch,
            &[
                "sw_stat_global=0 sw_stat_mismatch=1\n",
                "\" ss\n",
                "\" res_ss\n",
            ],
        ),
        (
            "gf180mcuD",
            Process,
            &[
                "sw_stat_global=1 sw_stat_mismatch=0\n",
                "\" statistical\n",
                "\" res_statistical\n",
            ],
        ),
        (
            "gf180mcuC",
            Both,
            &["sw_stat_global=1 sw_stat_mismatch=1\n"],
        ),
        (
            "ihp-sg13g2",
            Mismatch,
            &[
                "\" mos_ss_mismatch\n",
                "\" hbt_wcs_mismatch\n",
                "\" cap_wcs_mismatch\n",
            ],
        ),
        (
            "ihp-sg13g2",
            Process,
            &["\" mos_tt_stat\n", "\" hbt_typ_stat\n", "\" res_stat\n"],
        ),
        (
            "ihp-sg13g2",
            Both,
            &[
                "sg13g2_moslv_mod_mismatch.lib\"\n",
                "\" mos_tt_stat\n",
                "\" res_stat_mismatch\n",
            ],
        ),
    ];
    for (pdk, mode, lines) in cases {
        let deck = build(pdk, mode);
        for line in lines {
            assert!(
                deck.contains(line),
                "{pdk} {mode:?}: {line} is not in {deck}"
            );
        }
        // The operating condition stays.
        assert!(deck.contains(".param VDD=1.62\n.temp 125\n"));
        // ngspice takes the first seed, so nothing can come before it.
        let first = deck.lines().find(|line| !line.starts_with('*'));
        assert_eq!(first, Some(".options seed=7"));
    }
    // Everything else is as in a simulation of the corner.
    assert!(!decks(&sample_project())["sim_tt_25c/deck.spice"].contains("seed"));
}

#[cfg(unix)]
mod flow {
    use super::super::flow::{Workspace, next, run};
    use super::*;
    use openhighway_core::{AnalogOpReportRequest, AppEvent, MonteCarloRecord, MonteCarloRequest};
    use openhighway_executor::EventStream;
    use openhighway_reports::analog_op_report;

    fn request(project: ProjectManifest, trials: u32, seed: u64) -> MonteCarloRequest {
        MonteCarloRequest {
            project,
            trials,
            seed,
            corner: "tt_25c".into(),
            mode: MonteCarloMode::Mismatch,
            max_parallel: Some(4),
        }
    }

    async fn finish(events: &mut EventStream) -> MonteCarloRecord {
        loop {
            match next(events).await {
                AppEvent::MonteCarloUpdated { run } if run.completed => return run,
                _ => {}
            }
        }
    }

    #[tokio::test]
    async fn device_tables_are_kept_for_every_corner() {
        let ws = Workspace::new("devices", &format!("{AMPLIFIER}* devices\n"));
        let done = run(&ws, ws.project(&[])).await;
        assert!(done.record.succeeded);
        for corner in &done.record.metrics.analog_corners {
            assert_eq!(corner.non_sat_mosfets, Some(1), "{corner:?}");
        }
        let table = ws.read("sim_ss_125c/devices_op.txt");
        assert!(
            table.starts_with("supply_v = 1.62\ntemperature_c = 125\n"),
            "{table}"
        );
        assert!(!table.contains("BSIM4"));
        assert!(!ws.path().join("sim_ss_125c/.devices.txt").exists());
        // This circuit writes no voltages, which is no error.
        assert!(!done.has_log(".nodes.txt") && !done.has_log("awk"));

        let request = AnalogOpReportRequest {
            project_id: "amp-1".into(),
            corner: None,
        };
        let report = analog_op_report(ws.root(), &request).unwrap();
        assert_eq!(report.corner, "tt_25c");
        assert_eq!(report.available_corners, ["ff_m40c", "ss_125c", "tt_25c"]);
        assert_eq!(report.devices.len(), 2);
        assert_eq!(report.source_path.as_deref(), Some("spice/opamp_top.spice"));
        assert_eq!(report.top_cell.as_deref(), Some("opamp_top"));
        assert!(!report.warnings.iter().any(|w| w.contains("impossible")));

        // Corners of an earlier run are not mixed up with those of the latest one, even if that has none.
        ws.write("sim_old_1v/devices_op.txt", "supply_v = 1\n");
        std::fs::create_dir(ws.path().join("simple")).unwrap();
        run(&ws, ws.project(&[("corners", json!("tt_25c"))])).await;
        let report = analog_op_report(ws.root(), &request).unwrap();
        assert_eq!(report.available_corners, ["tt_25c"]);
        assert!(!ws.path().join("sim_ss_125c").exists());
        assert!(ws.path().join("simple").exists());
        std::fs::write(ws.root().join("spice/opamp_top.spice"), AMPLIFIER).unwrap();
        run(&ws, ws.project(&[])).await;
        let error = analog_op_report(ws.root(), &request).unwrap_err();
        assert!(matches!(error, CoreError::NotFound(_)), "{error}");
    }

    #[tokio::test]
    async fn impossible_operating_points_have_a_warning() {
        let ws = Workspace::new("floating", &format!("{AMPLIFIER}* devices floating\n"));
        let done = run(&ws, ws.project(&[("corners", json!("tt_25c, ss_125c"))])).await;
        let expected = "The operating point is impossible, although ngspice has converged: x1.gate at -3.46e9 V.";
        let corners = &done.record.metrics.analog_corners;
        assert_eq!(corners.len(), 2);
        for corner in corners {
            assert!(corner.warnings[0].starts_with(expected), "{corner:?}");
        }
        assert!(done.has_log("-3.46e9 V"));
        assert!(!done.has_log("with another supply than their own"));
        let table = ws.read("sim_tt_25c/devices_op.txt");
        assert!(table.contains("\nnode x1.gate = -3.46000e+09\n"), "{table}");
        // Those of all other nodes would only take space.
        assert!(!table.contains("x1.out"), "{table}");
        let request = AnalogOpReportRequest {
            project_id: "amp-1".into(),
            corner: None,
        };
        let report = analog_op_report(ws.root(), &request).unwrap();
        assert!(report.warnings[0].starts_with(expected), "{report:?}");
    }

    #[tokio::test]
    async fn simulations_side_by_side_have_one_thread_each() {
        let ws = Workspace::new("threads", &format!("{AMPLIFIER}* vary\n"));
        let threads = |path: &str| {
            let init = ws.read(&format!("{path}/.spiceinit"));
            let lines = init.lines().filter(|line| line.contains("num_threads"));
            lines.map(String::from).collect::<Vec<_>>()
        };
        run(&ws, ws.project(&[])).await;
        for corner in ["sim_tt_25c", "sim_ss_125c", "sim_ff_m40c"] {
            assert_eq!(threads(corner), ["set num_threads=1"]);
        }
        // Also if there are no models that need other settings.
        run(&ws, ws.project(&[("load_pdk_models", json!(false))])).await;
        assert_eq!(threads("sim_tt_25c"), ["set num_threads=1"]);
        let manager = ws.manager();
        let mut events = manager.subscribe();
        let started = manager
            .start_monte_carlo(request(ws.project(&[]), 2, 1))
            .unwrap();
        finish(&mut events).await;
        let trial = format!("mc_{}/trial_2", started.mc_id);
        assert_eq!(threads(&trial), ["set num_threads=1"]);
    }

    #[tokio::test]
    async fn trials_tell_which_transistor_has_no_model() {
        let ws = Workspace::new("no-model", &format!("{AMPLIFIER}* no model\n"));
        let manager = ws.manager();
        let mut events = manager.subscribe();
        let cause = "could not find a valid modelname: the loaded models have no 'sky130_fd_pr__nfet_01v8' for W=1 and L=0.5, which m.x1.xm1.msky130_fd_pr__nfet_01v8 needs";
        for mode in [MonteCarloMode::Mismatch, MonteCarloMode::Process] {
            let mut request = request(ws.project(&[]), 2, 1);
            request.mode = mode;
            manager.start_monte_carlo(request).unwrap();
            let run = finish(&mut events).await;
            let warning = run.warning.unwrap();
            assert!(warning.contains("2 of 2 trials failed"), "{warning}");
            for text in run
                .trials
                .iter()
                .map(|t| t.error.as_ref().unwrap())
                .chain([&warning])
            {
                assert!(text.contains(cause), "{text}");
                assert!(!text.contains("incomplete or empty netlist"), "{text}");
                let has_advice = text.contains("vary the mismatch only");
                assert_eq!(has_advice, mode == MonteCarloMode::Process, "{text}");
            }
            assert!(run.trials.iter().all(|trial| !trial.succeeded));
        }
    }

    #[tokio::test]
    async fn a_varying_process_needs_the_statistical_models() {
        let ws = Workspace::new("statistical", &format!("{AMPLIFIER}* vary\n"));
        let pdk = ws.root().join("pdks/sky130A/libs.tech");
        for dir in ["ngspice", "combined"] {
            std::fs::create_dir_all(pdk.join(dir)).unwrap();
            std::fs::write(pdk.join(dir).join("sky130.lib.spice"), "").unwrap();
        }
        let manager = ws.manager();
        // Which models were used, whether that was logged, and the warning of the result.
        let models = async |mode| {
            let mut events = manager.subscribe();
            let mut request = request(ws.project(&[]), 2, 1);
            request.mode = mode;
            let started = manager.start_monte_carlo(request).unwrap();
            let mut logs = String::new();
            let run = loop {
                match next(&mut events).await {
                    AppEvent::LogBatch { lines, .. } => {
                        lines.iter().for_each(|line| logs += &line.text);
                    }
                    AppEvent::MonteCarloUpdated { run } if run.completed => break run,
                    _ => {}
                }
            };
            let link = ws.path().join(format!("mc_{}/pdk-models", started.mc_id));
            let link = std::fs::read_link(link).unwrap();
            let used = link.file_name().unwrap().to_str().unwrap().to_string();
            assert!(
                logs.contains(&format!("with the models of libs.tech/{used}")),
                "{logs}"
            );
            (used, run.warning.unwrap_or_default())
        };
        assert_eq!(models(MonteCarloMode::Mismatch).await.0, "combined");
        for mode in [MonteCarloMode::Process, MonteCarloMode::Both] {
            let (used, warning) = models(mode).await;
            assert!(
                used == "ngspice" && !warning.contains("combined"),
                "{warning}"
            );
        }
        std::fs::remove_file(pdk.join("ngspice/sky130.lib.spice")).unwrap();
        let (used, warning) = models(MonteCarloMode::Both).await;
        assert_eq!(used, "combined");
        assert!(warning.contains("varies much less there"), "{warning}");
    }

    #[tokio::test]
    async fn trials_are_repeatable_and_have_statistics() {
        let ws = Workspace::new("monte", &format!("{AMPLIFIER}* vary\n"));
        let project = ws.project(&[("specs", json!("gain_db >= 55\npower_mw <= 1"))]);
        let manager = ws.manager();
        let mut events = manager.subscribe();
        let started = manager
            .start_monte_carlo(request(project.clone(), 20, 100))
            .unwrap();
        assert_eq!((started.total_trials, started.completed), (20, false));
        let run = finish(&mut events).await;
        assert_eq!(run.mc_id, started.mc_id);
        assert_eq!(
            (run.completed_trials, run.cancelled),
            (20, false),
            "{run:?}"
        );
        let seeds: Vec<u64> = run.trials.iter().map(|t| t.seed).collect();
        assert_eq!(seeds, (101..=120).collect::<Vec<_>>());
        assert!(run.trials.iter().all(|t| t.succeeded && !t.passed));

        // The stand-in for ngspice has a gain of 50 dB plus the last digit of the seed.
        let gain = &run.stats[0];
        assert_eq!(
            (gain.name.as_str(), gain.unit.as_deref()),
            ("dc_gain_db", Some("dB"))
        );
        assert_eq!((gain.min, gain.max, gain.mean), (50.0, 59.0, 54.5));
        assert_eq!(
            (gain.limit_min, gain.passed_count, gain.yield_pct),
            (Some(55.0), 10, 50.0)
        );
        let warning = run.warning.unwrap();
        assert!(
            warning.contains("no trial measured: power_mw."),
            "{warning}"
        );

        // Again, with other results only for another seed.
        manager
            .start_monte_carlo(request(project.clone(), 20, 100))
            .unwrap();
        let again = finish(&mut events).await;
        for (a, b) in run.trials.iter().zip(&again.trials) {
            assert_eq!(a.measurements, b.measurements);
        }
        let runs = manager.list_monte_carlo_runs("amp-1".into()).await.unwrap();
        assert_eq!(runs.len(), 2);
        assert_eq!(runs[0].mc_id, run.mc_id);
        let deck = ws.read(&format!("mc_{}/trial_3/deck.spice", run.mc_id));
        assert!(deck.contains("sky130.lib.spice\" tt_mm\n") && deck.contains("seed=103\n"));
    }

    #[tokio::test]
    async fn missing_variation_and_failures_are_explained() {
        let ws = Workspace::new("constant", AMPLIFIER);
        let manager = ws.manager();
        let mut events = manager.subscribe();
        manager
            .start_monte_carlo(request(ws.project(&[]), 3, 1))
            .unwrap();
        let run = finish(&mut events).await;
        // Nothing can fail without a specification, so there is no yield either.
        assert_eq!((run.passed_trials, run.overall_yield_pct), (3, 0.0));
        let warning = run.warning.unwrap();
        assert!(warning.contains("no statistical variation"), "{warning}");
        assert!(
            warning
                .starts_with("No specification limits configured; overall yield is not evaluated."),
            "{warning}"
        );

        // All that was measured is good, but not everything was.
        let specs = json!("dc_gain_db >= 1, dropout_mv <= 200");
        let project = ws.project(&[("specs", specs)]);
        manager.start_monte_carlo(request(project, 2, 1)).unwrap();
        let run = finish(&mut events).await;
        assert_eq!((run.completed_trials, run.passed_trials), (2, 0));
        for trial in &run.trials {
            assert!(trial.succeeded && !trial.passed, "{trial:?}");
            assert_eq!(trial.error.as_deref(), Some("dropout_mv: not measured"));
        }

        let project = ws.project(&[("ngspice_home", json!("/does/not/exist"))]);
        manager.start_monte_carlo(request(project, 2, 1)).unwrap();
        let run = finish(&mut events).await;
        assert_eq!((run.completed_trials, run.overall_yield_pct), (2, 0.0));
        let error = run.trials[0].error.as_ref().unwrap();
        assert!(error.contains("ngspice not found"), "{error}");
        assert!(run.warning.unwrap().contains("2 of 2 trials failed"));

        for (trials, corner) in [(1, "tt_25c"), (10, "../x")] {
            let mut request = request(ws.project(&[]), trials, 1);
            request.corner = corner.into();
            let error = manager.start_monte_carlo(request).unwrap_err();
            assert!(matches!(error, CoreError::Config(_)), "{error}");
        }
    }

    #[tokio::test]
    async fn trials_warn_about_a_supply_that_is_not_the_one_of_the_corner() {
        let ws = Workspace::new("mc-supply", super::super::flow::FIXED_SUPPLY);
        let manager = ws.manager();
        let mut events = manager.subscribe();
        for (corner, is_warned) in [("tt_25c", false), ("ss_125c", true)] {
            let mut request = request(ws.project(&[]), 2, 1);
            request.corner = corner.into();
            manager.start_monte_carlo(request).unwrap();
            let warning = finish(&mut events).await.warning.unwrap_or_default();
            let has_warning = warning.contains("different supplies (1.62 V, 1.8 V)");
            assert_eq!(has_warning, is_warned, "{corner}: {warning}");
        }
    }

    #[tokio::test]
    async fn cancelling_stops_all_trials() {
        let ws = Workspace::new("mc-cancel", &format!("{AMPLIFIER}* hang\n"));
        let manager = ws.manager();
        let mut events = manager.subscribe();
        let project = ws.project(&[]);
        let run = manager
            .start_monte_carlo(request(project.clone(), 30, 1))
            .unwrap();
        let again = manager.start_monte_carlo(request(project, 30, 1));
        assert!(matches!(again, Err(CoreError::Conflict(_))));
        let first = ws
            .path()
            .join(format!("mc_{}/trial_4/ngspice.log", run.mc_id));
        while !first.exists() {
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
        let start = std::time::Instant::now();
        let last = manager.cancel_monte_carlo(&run.mc_id).await.unwrap();
        assert!(start.elapsed().as_secs() < 10);
        assert!(
            last.completed && last.cancelled && last.trials.is_empty(),
            "{last:?}"
        );
        let warning = last.warning.unwrap();
        let partial = "Cancelled after 0 of 30 trials; yield reflects completed trials only.";
        assert!(warning.contains(partial), "{warning}");
        assert!(finish(&mut events).await.cancelled);
        // Once more, as when two clients do it.
        assert!(
            manager
                .cancel_monte_carlo(&run.mc_id)
                .await
                .unwrap()
                .cancelled
        );
        let unknown = manager.cancel_monte_carlo("mc-unknown").await;
        assert!(matches!(unknown, Err(CoreError::NotFound(_))));
    }
}
