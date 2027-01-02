//! What a project needs so that its results can be trusted: the right circuit, and specifications that
//! something measures.

use super::*;
use crate::post_layout::Source;
use crate::specs::suggestion;
use crate::top::{self, Top};
use openhighway_core::{
    AcSweepType, AnalogAnalysisSpec, AnalogMeasurementSpec, AnalogSetupConfig, DiagnosticSeverity,
    PreflightIssue, QuickFixAction,
};

const MIRROR: &str = ".subckt mirror a b\nR1 a b 1k\n.ends\n";

fn sources(files: &[(&str, &str)]) -> Vec<Source> {
    let files = files.iter().map(|(path, text)| Source {
        path: path.to_string(),
        text: text.to_string(),
    });
    files.collect()
}

/// A project with the RTL top `sar`, which no netlist has.
fn mixed(top_cell: Option<&str>) -> ProjectManifest {
    let mut project = sample_project();
    project.domain = DesignDomain::MixedSignal;
    project.top_module = "sar".into();
    project.source_files = vec!["rtl/sar.v".into(), "spice/opamp_top.spice".into()];
    project.analog_setup = Some(AnalogSetupConfig {
        top_cell: top_cell.map(String::from),
        ..Default::default()
    });
    project
}

fn top_of(project: &ProjectManifest, files: &[(&str, &str)]) -> openhighway_core::Result<Top> {
    let files = sources(files);
    top::find(project, &files, files.len(), None, &Setup::default())
}

#[test]
fn the_analog_top_is_found() {
    let bare = [("a.spice", AMPLIFIER)];
    let both = [("a.spice", AMPLIFIER), ("b.spice", MIRROR)];
    let name = |project: &ProjectManifest, files: &[(&str, &str)]| {
        let top = top_of(project, files).unwrap();
        (top.name, top.note.is_some())
    };
    // The configured one wins, whatever the case.
    assert_eq!(
        name(&mixed(Some("mirror")), &both),
        ("mirror".into(), false)
    );
    assert_eq!(
        name(&mixed(Some(" MIRROR ")), &both),
        ("MIRROR".into(), false)
    );
    assert_eq!(name(&sample_project(), &both), ("opamp_top".into(), false));
    // The only one is meant if nothing is configured.
    assert_eq!(name(&mixed(None), &bare), ("opamp_top".into(), true));
    assert_eq!(name(&mixed(Some(" ")), &bare), ("opamp_top".into(), true));
    let nested = format!("{AMPLIFIER}.subckt adc a b c\nXamp a b c OPAMP_TOP\n.ends\n");
    assert_eq!(
        name(&mixed(None), &[("a.spice", &nested)]),
        ("adc".into(), true)
    );
    // Libraries that a source includes are not in the way.
    let files = sources(&[("a.spice", AMPLIFIER), ("lib.spice", MIRROR)]);
    let found = top::find(&mixed(None), &files, 1, None, &Setup::default());
    assert_eq!(found.unwrap().name, "opamp_top");
    // A testbench tells what it simulates.
    let bench = format!("{AMPLIFIER}{MIRROR}V1 a 0 1\n.op\n");
    assert_eq!(
        name(&mixed(None), &[("a.spice", &bench)]),
        ("sar".into(), false)
    );

    for (project, wanted) in [
        (
            mixed(None),
            "`analog_setup.top_cell`) to one of 'opamp_top', 'mirror'",
        ),
        (mixed(Some("ota")), "no netlist has a subcircuit 'ota'"),
    ] {
        let error = top_of(&project, &both).unwrap_err().to_string();
        assert!(error.contains(wanted), "{error}");
    }
    let mut project = sample_project();
    project.top_module.clear();
    assert_eq!(name(&project, &bare), ("opamp_top".into(), true));
    let error = top_of(&project, &both).unwrap_err().to_string();
    assert!(error.contains("because no top cell is set"), "{error}");
    project.top_module = "ota".into();
    let error = top_of(&project, &both).unwrap_err().to_string();
    assert!(error.contains("Set the top cell to one of"), "{error}");
}

#[test]
fn the_schematic_to_export_is_found() {
    let mut project = mixed(None);
    let own = ["ana/ota.sch", "ana/tb_ota.sch"].map(String::from);
    project.source_files.extend(own);
    let bench =
        "v {xschem version=3.4.5}\nC {ana/ota.sym} 100 0 0 0 {name=x1}\nC {gnd.sym} 0 0 0 0 {}\n";
    let drawn = sources(&[
        ("ana/ota.sch", "C {nmos.sym} 0 0 0 0 {}"),
        ("ana/tb_ota.sch", bench),
    ]);
    let path = |project: &ProjectManifest, files: &[Source]| {
        let found = top::schematic(project, files);
        found.map(|path| path.cloned())
    };
    assert_eq!(path(&project, &drawn).unwrap().unwrap(), "ana/tb_ota.sch");
    project.analog_setup.as_mut().unwrap().top_cell = Some("ota".into());
    assert_eq!(path(&project, &drawn).unwrap().unwrap(), "ana/ota.sch");
    // It is one of the netlists.
    project.analog_setup.as_mut().unwrap().top_cell = Some("mirror".into());
    let mut files = drawn.clone();
    files.extend(sources(&[("a.spice", MIRROR)]));
    assert_eq!(path(&project, &files).unwrap(), None);
    let error = path(&project, &drawn).unwrap_err().to_string();
    assert!(error.contains("one of 'ota', 'tb_ota'"), "{error}");
    // Two that are not related
    project.analog_setup = None;
    let apart = sources(&[("ana/ota.sch", ""), ("ana/tb_ota.sch", "")]);
    assert!(path(&project, &apart).is_err());
}

#[test]
fn similar_names_are_suggested() {
    let meant = |name| suggestion(name, ["slew_rate", "tphl"].into_iter());
    for (name, wanted) in [
        ("gian_db", "dc_gain_db"),
        ("dc_gian_db", "dc_gain_db"),
        ("gain", "dc_gain_db"),
        ("ugbw_khz", "ugbw_hz"),
        ("phase_margn", "phase_margin_deg"),
        ("pwer_mw", "power_mw"),
        // Its unit is another one.
        ("pwer_w", "power_w"),
        ("slewrate", "slew_rate"),
    ] {
        assert_eq!(meant(name), Some(wanted), "{name}");
    }
    // Another quantity, as far as anyone can tell.
    assert_eq!(meant("tplh"), None);
    assert_eq!(meant("settling_time"), None);
    assert_eq!(meant("cm"), None);
}

#[test]
fn failed_corners_tell_the_reasons() {
    let log = "dc_gain_db = 52.1234\nugbw_hz = 9.99996e6\npower = 2e-3\ntphl = 1.5e-9\n\
        .meas tran slew trig v(a) val=1 rise=1 failed!\n";
    let metrics = evaluate(
        log,
        None,
        &[
            ("dc_gain_db", true, 60.0),
            ("ugbw_hz", true, 1e7),
            ("power_mw", false, 1.5),
            ("tphl", false, 1e-9),
            ("gian_db", true, 60.0),
            ("phase_margin_deg", true, 55.0),
            ("tphll", false, 2e-9),
        ],
    );
    assert!(!metrics.passed);
    assert_eq!(
        metrics.failed_specs,
        [
            "dc_gain_db: 52.12 < 60",
            "ugbw_hz: 9.99996e6 < 1e7",
            "power_mw: 2 > 1.5",
            "tphl: 1.5e-9 > 1e-9",
            "gian_db: not measured (did you mean dc_gain_db?)",
            "phase_margin_deg: not measured",
            "tphll: not measured (did you mean tphl?)",
            "slew: the measurement failed",
        ]
    );
    let passed = evaluate(
        log.lines().next().unwrap(),
        None,
        &[("gain_db", true, 50.0)],
    );
    assert!(passed.passed && passed.failed_specs.is_empty());
}

#[cfg(unix)]
mod preflight {
    use super::super::flow::{Workspace, run};
    use super::*;
    use openhighway_core::PreflightRequest;

    async fn issues(ws: &Workspace, project: &ProjectManifest) -> Vec<PreflightIssue> {
        let workspace = openhighway_workspace::Workspace::open(ws.root()).unwrap();
        let request = PreflightRequest {
            project: project.clone(),
        };
        let response = ws.manager().preflight(workspace, request).await.unwrap();
        let mut issues = response.issues;
        let is_error = |issue: &PreflightIssue| issue.severity == DiagnosticSeverity::Error;
        assert_eq!(response.ready, !issues.iter().any(is_error));
        issues.retain(|issue| ["unknown_spec", "invalid_config"].contains(&&*issue.code));
        issues
    }

    #[tokio::test]
    async fn misspelled_specifications_are_found_before_a_run() {
        let bench = format!("{AMPLIFIER}.include \"more.inc\"\n.meas tran tplh trig v(a) val=1\n");
        let ws = Workspace::new("typo", &bench);
        std::fs::write(ws.root().join("spice/more.inc"), "* print offset_v\n").unwrap();
        let specs = "gian_db >= 60, tplh <= 1e-9, slew >= 2, offset_v <= 1, power <= 1";
        let mut project = ws.project(&[("specs", json!(specs))]);
        project.analog_setup = Some(AnalogSetupConfig {
            analyses: vec![AnalogAnalysisSpec::Ac {
                sweep_type: AcSweepType::Dec,
                points: 10,
                start_hz: 1.0,
                stop_hz: 1e9,
                output_node: None,
            }],
            measurements: vec![AnalogMeasurementSpec {
                name: "Slew".into(),
                analysis: "ac".into(),
                expression: "max v(out)".into(),
                unit: None,
            }],
            ..Default::default()
        });
        let found = issues(&ws, &project).await;
        let [issue] = &found[..] else {
            panic!("{found:#?}");
        };
        assert_eq!(issue.code, "unknown_spec");
        assert_eq!(issue.severity, DiagnosticSeverity::Error);
        assert!(issue.detail.ends_with("Did you mean 'dc_gain_db'?"));
        let Some(QuickFixAction::SetConfig { key, value, .. }) =
            issue.quick_fix.as_ref().map(|fix| &fix.action)
        else {
            panic!("{issue:?}");
        };
        assert_eq!(
            (key.as_str(), value),
            ("specs", &json!(specs.replace("gian_db", "dc_gain_db")))
        );

        // Something else may measure it if a file cannot be read.
        project
            .config
            .insert("specs".into(), json!("settling >= 1"));
        assert_eq!(
            issues(&ws, &project).await[0].severity,
            DiagnosticSeverity::Error
        );
        std::fs::remove_file(ws.root().join("spice/more.inc")).unwrap();
        let found = issues(&ws, &project).await;
        assert_eq!(found[0].severity, DiagnosticSeverity::Warning);
        assert!(
            found[0]
                .detail
                .contains("dc_gain_db, ugbw_hz, phase_margin_deg")
        );
    }

    #[tokio::test]
    async fn mixed_signal_projects_simulate_their_analog_circuit() {
        let ws = Workspace::new("analog-top", AMPLIFIER);
        let settings = ws.project(&[]);
        let project = |top_cell| ProjectManifest {
            config: settings.config.clone(),
            target: settings.target.clone(),
            ..mixed(top_cell)
        };
        assert!(issues(&ws, &project(None)).await.is_empty());
        let done = run(&ws, project(None)).await;
        assert!(done.record.succeeded);
        assert!(done.has_log("Simulating 'opamp_top', the only subcircuit"));
        assert!(
            ws.read("testbench.spice")
                .contains("Xtb_dut tb_inp tb_inn tb_out opamp_top")
        );

        std::fs::write(
            ws.root().join("spice/opamp_top.spice"),
            format!("{AMPLIFIER}{MIRROR}"),
        )
        .unwrap();
        let found = issues(&ws, &project(None)).await;
        assert_eq!(found[0].code, "invalid_config");
        assert!(
            found[0].detail.contains("'opamp_top', 'mirror'"),
            "{found:?}"
        );
        assert!(ws.manager().start_run(project(None), None).is_err());
        let done = run(&ws, project(Some("opamp_top"))).await;
        assert!(done.record.succeeded);
        assert!(
            ws.read("sim_tt_25c/deck.spice")
                .starts_with("* opamp_top, corner")
        );

        // Schematics are told apart without the files that they include.
        let mut drawn = project(None);
        drawn.source_files = ["spice/a.sch", "spice/b.sch"].map(String::from).into();
        for path in &drawn.source_files {
            let code = "C {code.sym} 0 0 0 0 {value=\"\n.include /elsewhere/models.inc\n\"}\n";
            std::fs::write(ws.root().join(path), code).unwrap();
        }
        let found = issues(&ws, &drawn).await;
        assert!(found[0].detail.contains("one of 'a', 'b'"), "{found:?}");
    }
}
