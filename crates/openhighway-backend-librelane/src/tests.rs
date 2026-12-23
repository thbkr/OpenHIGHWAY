use super::*;
use chrono::Utc;
use openhighway_backend_common::{LAYOUT_DOCUMENT_KEY, OVERLAY_MARKERS_KEY};
use openhighway_core::{CoreError, ExecutionTargetConfig, OverlayMarker};
use serde_json::Value;

/// The reports come from LibreLane 3 and the tools in it: a counter for sky130A, the same with
/// extra shapes on met1, and with an inverter missing in the layout.
const METRICS: &str = include_str!("fixtures/metrics.json");
const MAGIC_DRC: &str = include_str!("fixtures/drc.magic.rpt");
const KLAYOUT_DRC: &str = include_str!("fixtures/drc.klayout.lyrdb");
const LVS: &str = include_str!("fixtures/lvs.netgen.rpt");

fn sample_project() -> ProjectManifest {
    ProjectManifest {
        id: "proj-1".into(),
        name: "Counter Demo".into(),
        domain: DesignDomain::Digital,
        pdk: "sky130A".into(),
        backend_id: "librelane".into(),
        top_module: "counter".into(),
        source_files: vec!["src/counter.v".into()],
        target: ExecutionTargetConfig::Local { tool_root: None },
        // The UI sends form values as text.
        config: BTreeMap::from([
            ("CLOCK_PORT".into(), json!("clk")),
            ("CLOCK_PERIOD".into(), json!("10")),
        ]),
        macros: vec![],
        created_at: Utc::now(),
        updated_at: Utc::now(),
    }
}

fn generate(edit: impl FnOnce(&mut ProjectManifest)) -> Result<Value> {
    let mut project = sample_project();
    edit(&mut project);
    let bundle = LibreLaneBackend::new().generate_config(&project)?;
    Ok(serde_json::from_str(&bundle.files["config.json"])?)
}

fn parse(reports: &[(&str, &str)]) -> RunMetrics {
    let reports = reports.iter().map(|(k, v)| (k.to_string(), v.to_string()));
    LibreLaneBackend::new()
        .parse_metrics(&reports.collect())
        .unwrap()
}

fn markers(metrics: &RunMetrics) -> Vec<OverlayMarker> {
    serde_json::from_value(metrics.extra[OVERLAY_MARKERS_KEY].clone()).unwrap()
}

#[test]
fn config_has_the_design_and_only_changed_settings() {
    assert_eq!(
        generate(|_| {}).unwrap(),
        json!({
            "DESIGN_NAME": "counter",
            "VERILOG_FILES": ["src/counter.v"],
            "CLOCK_PORT": "clk",
            "CLOCK_PERIOD": 10.0,
        })
    );
    let config = generate(|p| {
        p.config.insert("FP_CORE_UTIL".into(), json!("35"));
        p.config.insert("PL_TARGET_DENSITY_PCT".into(), json!(" "));
    })
    .unwrap();
    assert_eq!(config["FP_CORE_UTIL"], 35.0);
    assert_eq!(config.get("PL_TARGET_DENSITY_PCT"), None);
}

#[test]
fn rejects_invalid_or_unsafe_settings() {
    type Edit = fn(&mut ProjectManifest);
    let cases: &[(&str, Edit)] = &[
        ("no sources", |p| p.source_files.clear()),
        ("glob", |p| p.source_files = vec!["src/*.v".into()]),
        ("expression", |p| p.source_files = vec!["$HOME/a.v".into()]),
        ("option as top module", |p| p.top_module = "--help".into()),
        ("pdk traversal", |p| p.pdk = "../x".into()),
        ("clock port", |p| {
            p.config
                .insert("CLOCK_PORT".into(), json!("expr::$CLOCK_PERIOD * 2"));
        }),
        ("clock period", |p| {
            p.config.insert("CLOCK_PERIOD".into(), json!("fast"));
        }),
        ("utilization", |p| {
            p.config.insert("FP_CORE_UTIL".into(), json!(120));
        }),
        ("library", |p| {
            p.config
                .insert("STD_CELL_LIBRARY".into(), json!("a --skip x"));
        }),
    ];
    for (name, edit) in cases {
        assert!(
            matches!(generate(edit), Err(CoreError::Config(_))),
            "accepted: {name}"
        );
    }
}

#[test]
fn parses_metrics_of_a_real_run() {
    let metrics = parse(&[
        ("metrics.json", METRICS),
        ("config.json", r#"{"CLOCK_PERIOD": 10.0}"#),
    ]);
    let m = metrics.digital.unwrap();
    assert_eq!(m.die_area_um2, Some(1698.5));
    assert_eq!(m.core_area_um2, Some(608.083));
    assert_eq!(m.instance_count, Some(87));
    assert_eq!(m.total_wirelength_um, Some(699.0));
    assert_eq!(m.wns_ns, Some(5.827102965083818));
    assert_eq!(m.tns_ns, Some(0.0));
    assert_eq!(m.hold_wns_ns, Some(0.11296844335292248));
    assert_eq!(m.drc_violations, Some(0));
    assert_eq!(m.lvs_errors, Some(0));
    assert_eq!(m.antenna_violations, Some(0));
    assert!((m.utilization_pct.unwrap() - 81.07).abs() < 1e-9);
    assert!((m.total_power_mw.unwrap() - 0.12465).abs() < 1e-5);
    assert!((m.fmax_mhz.unwrap() - 239.64).abs() < 0.01);
}

#[test]
fn accepts_infinity_as_python_writes_it() {
    let text = r#"{"timing__setup__ws": Infinity, "timing__hold__ws": -Infinity, "power__total": NaN,
        "note \" Infinity": "NaN", "design__instance__count": 3}"#;
    let m = parse(&[("metrics.json", text)]).digital.unwrap();
    assert_eq!(
        (m.wns_ns, m.hold_wns_ns, m.total_power_mw),
        (None, None, None)
    );
    assert_eq!((m.fmax_mhz, m.instance_count), (None, Some(3)));

    let broken = BTreeMap::from([("metrics.json".to_string(), "{\"a\": ".to_string())]);
    assert!(LibreLaneBackend::new().parse_metrics(&broken).is_err());
}

#[test]
fn turns_magic_and_klayout_violations_into_markers() {
    let metrics = parse(&[
        ("drc.magic.rpt", MAGIC_DRC),
        ("drc.klayout.lyrdb", KLAYOUT_DRC),
    ]);
    let markers = markers(&metrics);
    let labels: Vec<&str> = markers.iter().map(|m| m.label.as_str()).collect();
    assert_eq!(
        labels,
        [
            "met1.2 (Magic)",
            "met1.2 (Magic)",
            "met1.1 (Magic)",
            "m1.1 (KLayout)",
            "m1.2 (KLayout)"
        ]
    );
    assert_eq!(markers[0].bounds_um, [33.55, 51.92, 33.64, 53.92]);
    assert_eq!(
        markers[0].details.as_deref(),
        Some("Metal1 spacing < 28 (met1.2)")
    );
    // Both tools found the same narrow gap.
    assert_eq!(markers[4].bounds_um, [33.5, 51.92, 33.55, 53.92]);
    assert_eq!(
        markers[4].details.as_deref(),
        Some("m1.2 : min. m1 spacing : 0.14um")
    );
    // The same shapes are not counted twice.
    assert_eq!(metrics.digital.unwrap().drc_violations, Some(3));
    assert_eq!(metrics.extra[SIGNOFF_KEY]["magic_drc"], 3);
    assert_eq!(metrics.extra[SIGNOFF_KEY]["klayout_drc"], 2);
}

#[test]
fn violations_inside_of_other_cells_are_counted_but_not_shown() {
    let report = KLAYOUT_DRC.replacen("<cell>counter</cell>", "<cell>inv</cell>", 1);
    let metrics = parse(&[("drc.klayout.lyrdb", &report)]);
    assert_eq!(markers(&metrics).len(), 1);
    assert_eq!(metrics.digital.unwrap().drc_violations, Some(2));
}

#[test]
fn reports_lvs_mismatches() {
    let metrics = parse(&[("lvs.netgen.rpt", LVS)]);
    assert_eq!(metrics.digital.unwrap().lvs_errors, Some(1));
    assert_eq!(
        metrics.extra[SIGNOFF_KEY]["lvs_result"],
        "Netlists do not match."
    );
    let raw = |text: &str| BTreeMap::from([("lvs.netgen.rpt".to_string(), text.to_string())]);
    let lines = reports::lvs_mismatches(&raw(LVS));
    assert_eq!(lines.len(), 5);
    assert_eq!(
        lines[3],
        "(no matching instance) |Instance: _47_/sky130_fd_pr__nfet_01v8:0"
    );

    let clean = "Final result: Circuits match uniquely.\n.\n";
    assert!(reports::lvs_mismatches(&raw(clean)).is_empty());
    let metrics = parse(&[("lvs.netgen.rpt", clean)]);
    assert_eq!(metrics.digital.unwrap().lvs_errors, Some(0));
}

/// Full runs through `RunManager` and `LocalRuntime` against a stand-in for LibreLane.
#[cfg(unix)]
mod flow {
    use super::*;
    use openhighway_core::{AppEvent, LogLine, LogSeverity, RunRecord};
    use openhighway_executor::{EventStream, RunManager};
    use std::path::{Path, PathBuf};
    use std::sync::Arc;
    use std::time::Duration;

    struct Workspace(PathBuf);

    impl Workspace {
        fn new(name: &str, source: &str) -> Self {
            let dir = std::env::temp_dir().join(format!(
                "openhighway-librelane-{}-{name}",
                std::process::id()
            ));
            std::fs::create_dir_all(dir.join("src")).unwrap();
            std::fs::write(dir.join("src/counter.v"), source).unwrap();
            Self(dir)
        }

        fn manager(&self) -> RunManager {
            RunManager::new(self.0.clone(), [Arc::new(LibreLaneBackend::new()) as _])
        }
    }

    impl Drop for Workspace {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    struct Finished {
        record: RunRecord,
        status: NodeStatus,
        logs: Vec<LogLine>,
    }

    impl Finished {
        fn has_log(&self, text: &str) -> bool {
            self.logs.iter().any(|l| l.text.contains(text))
        }
    }

    async fn next(events: &mut EventStream) -> AppEvent {
        let event = tokio::time::timeout(Duration::from_secs(30), events.next()).await;
        event.expect("run timed out").unwrap()
    }

    async fn finish(events: &mut EventStream) -> Finished {
        let (mut last, mut logs) = (NodeStatus::Pending, vec![]);
        loop {
            match next(events).await {
                AppEvent::NodeStatusChanged { status, .. } => last = status,
                AppEvent::LogBatch { lines, .. } => logs.extend(lines),
                AppEvent::RunFinished { record } => {
                    return Finished {
                        record,
                        status: last,
                        logs,
                    };
                }
                _ => {}
            }
        }
    }

    async fn run(ws: &Workspace, project: ProjectManifest) -> Finished {
        let manager = ws.manager();
        let mut events = manager.subscribe();
        manager.start_run(project, None).unwrap();
        finish(&mut events).await
    }

    fn project() -> ProjectManifest {
        let tools = Path::new(env!("CARGO_MANIFEST_DIR")).join("src/fixtures");
        ProjectManifest {
            target: ExecutionTargetConfig::Local {
                tool_root: Some(tools.display().to_string()),
            },
            ..sample_project()
        }
    }

    #[tokio::test]
    async fn clean_design_yields_metrics_and_a_layout() {
        let ws = Workspace::new("clean", "module counter; endmodule");
        let mut project = project();
        project
            .config
            .insert("STD_CELL_LIBRARY".into(), json!("sky130_fd_sc_hs"));
        // The second run has to replace the results of the first one.
        for _ in 0..2 {
            let done = run(&ws, project.clone()).await;
            assert!(done.record.succeeded, "{:#?}", done.logs);
            assert_eq!(done.status, NodeStatus::Succeeded);
            assert!(done.has_log("--pdk sky130A --scl sky130_fd_sc_hs --run-tag openhighway"));
            assert!(done.has_log("columns=200"));
            let metrics = &done.record.metrics;
            assert_eq!(metrics.digital.as_ref().unwrap().instance_count, Some(87));
            let layout = metrics.extra[LAYOUT_DOCUMENT_KEY].as_str().unwrap();
            assert!(ws.0.join(layout).is_file());
            assert!(ws.0.join(format!("{layout}.markers.json")).is_file());
        }
    }

    #[tokio::test]
    async fn stages_leave_layouts_for_the_viewer() {
        let ws = Workspace::new("stages", "module counter; endmodule");
        let done = run(&ws, project()).await;
        assert!(done.record.succeeded, "{:#?}", done.logs);
        let run_dir = ws.0.join(format!(
            ".openhighway-work/{}/runs/openhighway",
            project().id
        ));
        for def in [
            "21-openroad-generatepdn/counter.def",
            "final/def/counter.def",
        ] {
            assert!(run_dir.join(def).is_file());
            let sizes = std::fs::read_to_string(run_dir.join(format!("{def}.cells"))).unwrap();
            // The minimum needed to draw cells and wires.
            let words: Vec<_> = sizes.split_whitespace().collect();
            assert_eq!(
                words.join(" "),
                "MACRO inv CLASS CORE ; SIZE 1.38 BY 2.72 ; END inv \
                 LAYER met1 WIDTH 0.14 ; END met1"
            );
        }
    }

    #[tokio::test]
    async fn violations_are_a_result_with_warnings() {
        let ws = Workspace::new("violations", "module counter; endmodule // violations");
        let done = run(&ws, project()).await;
        assert!(done.record.succeeded, "{:#?}", done.logs);
        assert_eq!(done.status, NodeStatus::SucceededWithWarnings);
        let metrics = &done.record.metrics;
        let digital = metrics.digital.as_ref().unwrap();
        assert_eq!(digital.drc_violations, Some(3));
        assert_eq!(digital.lvs_errors, Some(4));
        assert_eq!(markers(metrics).len(), 5);
        assert!(metrics.extra.contains_key(LAYOUT_DOCUMENT_KEY));
        assert!(done.has_log("LVS: (no matching instance)"));
        assert!(done.logs.iter().any(|l| {
            l.severity == LogSeverity::Error && l.text.ends_with("Magic DRC errors found.")
        }));
    }

    #[tokio::test]
    async fn failures_do_not_show_results_of_an_earlier_run() {
        let ws = Workspace::new("broken", "module counter; endmodule");
        assert!(run(&ws, project()).await.record.succeeded);
        for (source, message) in [
            ("// broken", "a step of the LibreLane flow failed"),
            ("// crash", "LibreLane failed with exit code 1"),
        ] {
            std::fs::write(ws.0.join("src/counter.v"), source).unwrap();
            let done = run(&ws, project()).await;
            assert!(!done.record.succeeded);
            assert_eq!(done.status, NodeStatus::Failed);
            assert!(done.has_log(message), "{:#?}", done.logs);
            assert!(done.record.metrics.digital.is_none());
        }
    }

    #[tokio::test]
    async fn cancelling_stops_librelane() {
        let ws = Workspace::new("cancel", "// hang");
        let manager = ws.manager();
        let mut events = manager.subscribe();
        let run_id = manager.start_run(project(), None).unwrap();
        loop {
            if let AppEvent::LogBatch { lines, .. } = next(&mut events).await
                && lines.iter().any(|l| l.text == "waiting")
            {
                break;
            }
        }
        manager.cancel_run(&run_id).unwrap();
        let done = finish(&mut events).await;
        assert!(!done.record.succeeded);
        assert_eq!(done.status, NodeStatus::Cancelled);
    }

    #[tokio::test]
    async fn missing_librelane_is_explained() {
        let ws = Workspace::new("missing", "module counter; endmodule");
        let mut project = project();
        project
            .config
            .insert("librelane_home".into(), json!("/does/not/exist"));
        let done = run(&ws, project).await;
        assert!(!done.record.succeeded);
        assert!(done.has_log("LibreLane not found in '/does/not/exist'"));
    }
}
