use super::*;
use chrono::Utc;
use openhighway_backend_common::{LAYOUT_DOCUMENT_KEY, OVERLAY_MARKERS_KEY, work_dir};
use openhighway_core::{CoreError, ExecutionTargetConfig, OverlayKind, OverlayMarker};
use serde_json::Value;

const METADATA: &str = include_str!("fixtures/metadata.json");
const FINISH_RPT: &str = include_str!("fixtures/6_finish.rpt");
const ROUTE_DRC_RPT: &str = include_str!("fixtures/5_route_drc.rpt");
const FINAL_DEF: &str = include_str!("fixtures/6_final.def");

fn sample_project() -> ProjectManifest {
    let mut config = BTreeMap::new();
    config.insert("clock_port".into(), json!("clk"));
    config.insert("clock_period_ns".into(), json!(8.0));
    config.insert("core_utilization".into(), json!(45));
    ProjectManifest {
        id: "proj-1".into(),
        name: "Counter Demo".into(),
        domain: DesignDomain::Digital,
        pdk: "sky130hd".into(),
        backend_id: "orfs".into(),
        top_module: "counter".into(),
        source_files: vec!["src/counter.v".into()],
        target: ExecutionTargetConfig::Local { tool_root: None },
        config,
        macros: vec![],
        created_at: Utc::now(),
        updated_at: Utc::now(),
    }
}

fn generate(edit: impl FnOnce(&mut ProjectManifest)) -> Result<BTreeMap<String, String>> {
    let mut project = sample_project();
    edit(&mut project);
    OrfsBackend::new()
        .generate_config(&project)
        .map(|b| b.files)
}

fn reports(entries: &[(&str, &str)]) -> BTreeMap<String, String> {
    entries
        .iter()
        .map(|(k, v)| (k.to_string(), v.to_string()))
        .collect()
}

fn markers(metrics: &RunMetrics) -> Vec<OverlayMarker> {
    serde_json::from_value(metrics.extra[OVERLAY_MARKERS_KEY].clone()).unwrap()
}

#[test]
fn generates_config_mk_and_sdc_without_tcl() {
    let files = generate(|_| {}).unwrap();
    let mk = &files["config.mk"];
    assert!(mk.contains("export DESIGN_NAME = counter"));
    assert!(mk.contains("export PLATFORM    = sky130hd"));
    assert!(mk.contains("export CORE_UTILIZATION = 45\n"));
    assert!(mk.contains("export PLACE_DENSITY    = 0.60"));
    assert!(mk.contains("export ABC_AREA         = 0"));
    assert!(files["constraint.sdc"].contains("set clk_period 8.000"));
}

#[test]
fn accepts_form_strings_and_defaults() {
    let files = generate(|p| {
        p.config.insert("clock_period_ns".into(), json!(" 2.5 "));
        p.config.insert("core_utilization".into(), json!(""));
        p.config.insert("abc_area".into(), json!("area"));
    })
    .unwrap();
    assert!(files["constraint.sdc"].contains("set clk_period 2.500"));
    assert!(files["config.mk"].contains("CORE_UTILIZATION = 40\n"));
    assert!(files["config.mk"].contains("ABC_AREA         = 1"));
}

#[test]
fn slang_reads_systemverilog() {
    let mk = |sources: &[&str], frontend: Option<&str>| {
        let files = generate(|p| {
            p.source_files = sources.iter().map(|s| s.to_string()).collect();
            if let Some(frontend) = frontend {
                p.config.insert("hdl_frontend".into(), json!(frontend));
            }
        });
        files.unwrap().remove("config.mk").unwrap()
    };
    const SLANG: &str = "\nexport SYNTH_HDL_FRONTEND = slang\n";
    let mixed = ["rtl/a_pkg.sv", "rtl/top.v"];
    for (sources, frontend, expected) in [
        (&mixed[..], None, true),
        (&mixed, Some("auto"), true),
        (&mixed, Some(" "), true),
        (&mixed, Some("default"), false),
        (&["rtl/top.v"], None, false),
        (&["rtl/top.v"], Some("slang"), true),
        (&["rtl/TOP.SV"], None, true),
        (&["rtl/defs.svh", "rtl/top.v"], None, true),
        (&["rtl.sv/top.v"], None, false),
    ] {
        let mk = mk(sources, frontend);
        assert_eq!(mk.contains(SLANG), expected, "{sources:?} {frontend:?}");
        assert_eq!(mk.contains("SYNTH_HDL_FRONTEND"), expected);
    }

    // The order is that of the project.
    let with_headers = mk(&["inc/b.svh", "c.vh", "inc/a.svh", "rtl/top.sv"], None);
    assert!(with_headers.contains("\\\n    inc/b.svh \\\n    c.vh \\\n    inc/a.svh \\\n"));
    assert!(with_headers.contains("\nexport VERILOG_INCLUDE_DIRS = inc .\n"));
    assert!(with_headers.contains("\nexport SYNTH_SLANG_ARGS = --single-unit\n"));
    let without_headers = mk(&mixed, None);
    assert!(!without_headers.contains("INCLUDE_DIRS") && !without_headers.contains("SLANG_ARGS"));
    let verilog = mk(&["inc/defs.vh", "rtl/top.v"], None);
    assert!(verilog.contains("INCLUDE_DIRS = inc\n") && !verilog.contains("SLANG"));
}

#[test]
fn explicit_areas_replace_the_utilization() {
    let areas = |pdk: &str, die: &str, core: &str| {
        let files = generate(|p| {
            p.pdk = pdk.into();
            p.config.insert("die_area".into(), json!(die));
            p.config.insert("core_area".into(), json!(core));
        })?;
        let mk = &files["config.mk"];
        assert_eq!(mk.contains("CORE_UTILIZATION"), !mk.contains("DIE_AREA"));
        let value = |name: &str| {
            let line = mk
                .lines()
                .find(|l| l.starts_with(&format!("export {name} ")));
            line.map(|l| l.split_once("= ").unwrap().1.to_string())
        };
        Ok::<_, CoreError>((value("DIE_AREA"), value("CORE_AREA")))
    };
    let some = |die: &str, core: &str| (Some(die.to_string()), Some(core.to_string()));
    assert_eq!(areas("sky130hd", "", " ").unwrap(), (None, None));
    assert_eq!(
        areas("sky130hd", " 0 0  800.5 1e3 ", "20 20.25 700 900").unwrap(),
        some("0 0 800.5 1000", "20 20.25 700 900")
    );
    // The margin that is chosen depends on the size, and on the power ring.
    for (pdk, die, core) in [
        ("sky130hd", "0 0 800 600", "10 10 790 590"),
        ("sky130hd", "5 5 105 205", "10 10 100 200"),
        ("asap7", "0 0 16.2 16.2", "0.81 0.81 15.39 15.39"),
        ("ihp-sg13g2", "0 0 100 100", "17.5 17.5 82.5 82.5"),
    ] {
        assert_eq!(areas(pdk, die, "").unwrap(), some(die, core));
    }
    for (pdk, die, core) in [
        ("sky130hd", "", "10 10 90 90"),
        ("sky130hd", "0 0 100 100", "10 10 101 90"),
        ("ihp-sg13g2", "0 0 35 100", ""),
    ] {
        let refused = areas(pdk, die, core);
        assert!(matches!(refused, Err(CoreError::Config(_))), "{refused:?}");
    }
}

#[test]
fn asap7_constraints_are_in_picoseconds() {
    let files = generate(|p| {
        p.pdk = "asap7".into();
        p.config.insert("clock_period_ns".into(), json!(0.31));
    })
    .unwrap();
    assert!(files["constraint.sdc"].contains("set clk_period 310.000"));
}

#[test]
fn rejects_invalid_or_unsafe_settings() {
    type Edit = fn(&mut ProjectManifest);
    let cases: &[(&str, Edit)] = &[
        ("make function", |p| {
            p.source_files = vec!["$(shell id)".into()]
        }),
        ("second makefile line", |p| {
            p.source_files = vec!["a.v\nall:;id".into()]
        }),
        ("no sources", |p| p.source_files.clear()),
        ("top module", |p| p.top_module = "a b".into()),
        ("pdk traversal", |p| p.pdk = "../x".into()),
        ("tcl command", |p| {
            p.config
                .insert("clock_port".into(), json!("clk} [exec id] {"));
        }),
        ("not a number", |p| {
            p.config.insert("clock_period_ns".into(), json!("fast"));
        }),
        ("out of range", |p| {
            p.config.insert("clock_period_ns".into(), json!(0));
        }),
        ("make function in an area", |p| {
            p.config
                .insert("die_area".into(), json!("0 0 $(shell id) 9"));
        }),
        ("unknown frontend", |p| {
            p.config.insert("hdl_frontend".into(), json!("verific"));
        }),
        ("unknown option", |p| {
            p.config.insert("abc_area".into(), json!("both"));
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
fn work_dir_is_a_single_safe_path_component() {
    let dir = |id: &str| {
        let mut project = sample_project();
        project.id = id.into();
        work_dir(&project)
    };
    assert_eq!(dir("proj-1"), ".openhighway-work/proj-1");
    for id in ["../../etc", "a b", "프로젝트", ""] {
        let slug = dir(id);
        let slug = slug.strip_prefix(".openhighway-work/").unwrap();
        assert!(!slug.contains(['/', '.', ' ']), "{slug}");
    }
    assert_ne!(dir("a b"), dir("a_b"));
    assert_ne!(dir("a b"), dir("a/b"));
}

#[test]
fn builds_valid_six_stage_dag() {
    let backend = OrfsBackend::new();
    let graph = backend.build_flow_graph(&sample_project()).unwrap();
    let waves = graph.execution_waves().unwrap();
    assert_eq!(waves.len(), 6);
    assert_eq!(
        graph.subgraph_to("place").unwrap(),
        vec!["synth", "floorplan", "place"]
    );
}

/// The fixtures come from a real `gcd`/sky130hd run of the `openroad/orfs` image.
#[test]
fn parses_metadata_of_a_real_run() {
    for name in ["metadata.json", "metadata-base-ok.json"] {
        let metrics = OrfsBackend::new()
            .parse_metrics(&reports(&[(name, METADATA)]))
            .unwrap();
        let m = metrics.digital.unwrap();
        assert_eq!(m.die_area_um2, Some(7075.33));
        assert_eq!(m.instance_count, Some(955));
        assert_eq!(m.wns_ns, Some(-2.1134));
        assert_eq!(m.tns_ns, Some(-81.6926));
        assert_eq!(m.hold_wns_ns, Some(0.490129));
        assert_eq!(m.fmax_mhz, Some(311.197));
        assert_eq!(m.total_wirelength_um, Some(7806.0));
        assert_eq!(m.drc_violations, Some(0));
        assert_eq!(m.antenna_violations, Some(0));
        assert!((m.total_power_mw.unwrap() - 4.48105).abs() < 1e-9);
        assert!((m.utilization_pct.unwrap() - 69.0629).abs() < 1e-9);
    }
}

#[test]
fn partial_runs_ignore_leftovers_of_later_stages() {
    let raw = reports(&[("metadata.json", METADATA)]);
    let at = |node| reports::run_metrics(&raw, node).unwrap().digital.unwrap();
    let synth = at("synth");
    assert_eq!(synth.instance_count, Some(267));
    assert_eq!((synth.wns_ns, synth.die_area_um2), (None, None));
    let place = at("place");
    assert_eq!(place.wns_ns, Some(-2.11979));
    assert_eq!(place.drc_violations, None);
    assert_eq!(at("route").wns_ns, Some(-2.13815));
}

#[test]
fn converts_time_units_and_drops_unconstrained_slack() {
    let wns = |metadata: Value| {
        OrfsBackend::new()
            .parse_metrics(&reports(&[("metadata.json", &metadata.to_string())]))
            .unwrap()
            .digital
            .unwrap()
            .wns_ns
    };
    let ps = json!({"run__flow__platform__time_units": "1ps", "finish__timing__setup__ws": -50.0});
    assert!((wns(ps).unwrap() + 0.05).abs() < 1e-12);
    let asap7 = json!({"run__flow__platform": "asap7", "finish__timing__setup__ws": -50.0});
    assert!((wns(asap7).unwrap() + 0.05).abs() < 1e-12);
    assert_eq!(wns(json!({"finish__timing__setup__ws": 1e30})), None);
    assert_eq!(wns(json!({"finish__timing__setup__ws": "ERR"})), None);
}

#[test]
fn turns_route_violations_into_markers() {
    let metrics = OrfsBackend::new()
        .parse_metrics(&reports(&[("5_route_drc.rpt", ROUTE_DRC_RPT)]))
        .unwrap();
    let markers = markers(&metrics);
    assert_eq!(markers.len(), 7);
    assert_eq!(metrics.digital.unwrap().drc_violations, Some(7));
    assert_eq!(markers[0].kind, OverlayKind::DrcViolation);
    assert_eq!(markers[0].label, "Short (met1)");
    assert_eq!(markers[0].bounds_um, [5.68, 36.82, 5.82, 36.96]);
    assert_eq!(markers[0].details.as_deref(), Some("net:_138_ net:net41"));
    assert_eq!(markers[6].label, "Cut Short (via3)");
}

#[test]
fn caps_markers_but_counts_all_violations() {
    let one = "violation type: Short\n\tsrcs: net:a\n\tbbox = (1, 1) - (2, 2) on Layer met1\n";
    let metrics = OrfsBackend::new()
        .parse_metrics(&reports(&[("5_route_drc.rpt", &one.repeat(5000))]))
        .unwrap();
    assert_eq!(markers(&metrics).len(), 2000);
    assert_eq!(metrics.digital.unwrap().drc_violations, Some(5000));
}

#[test]
fn extracts_critical_paths_from_sta_report() {
    let paths = reports::timing_paths(FINISH_RPT);
    let setup = paths.iter().find(|p| p.path_type == "max").unwrap();
    assert_eq!(setup.startpoint, "dpath.b_reg.out[0]$_DFFE_PP_");
    assert_eq!(setup.endpoint, "dpath.a_reg.out[7]$_DFFE_PP_");
    assert_eq!(setup.group, "core_clock");
    assert_eq!(setup.arrival, 3.25);
    // The clock tree in front of the launching flip-flop is not part of the data path.
    assert_eq!(setup.instances[0], setup.startpoint);
    assert_eq!(setup.instances[1], "_429_");
    assert_eq!(setup.instances.last(), Some(&setup.endpoint));
    let hold = paths.iter().find(|p| p.path_type == "min").unwrap();
    assert_eq!((hold.startpoint.as_str(), hold.slack), ("resp_rdy", 0.49));
    assert_eq!(hold.instances[0], "input35");
}

#[test]
fn places_timing_markers_using_the_def() {
    let raw = reports(&[
        ("metadata.json", METADATA),
        ("6_finish.rpt", FINISH_RPT),
        ("6_final.def", FINAL_DEF),
    ]);
    let markers = markers(&OrfsBackend::new().parse_metrics(&raw).unwrap());
    let setup = markers
        .iter()
        .find(|m| m.label.starts_with("Setup"))
        .unwrap();
    assert_eq!(setup.kind, OverlayKind::TimingPath);
    assert!(
        setup.label.contains("dpath.b_reg.out[0]$_DFFE_PP_ → "),
        "{}",
        setup.label
    );
    let [x1, y1, x2, y2] = setup.bounds_um;
    // Inside the 84.115 um die, and spanning more than one cell.
    assert!(
        x1 > 0.0 && y1 > 0.0 && x2 < 84.115 && y2 < 84.115,
        "{:?}",
        setup.bounds_um
    );
    assert!(x2 - x1 > 10.0 && y2 - y1 > 10.0, "{:?}", setup.bounds_um);
}

/// Full runs through `RunManager` and `LocalRuntime` against a stand-in ORFS makefile.
#[cfg(unix)]
mod flow {
    use super::*;
    use openhighway_core::{AppEvent, LogLine, NodeStatus, RunRecord};
    use openhighway_executor::{ExecutableBackend, RunManager};
    use std::path::{Path, PathBuf};
    use std::sync::Arc;
    use std::time::Duration;

    struct Workspace(PathBuf);

    impl Workspace {
        fn new(name: &str) -> Self {
            let dir = std::env::temp_dir()
                .join(format!("openhighway-orfs-{}-{name}", std::process::id()));
            std::fs::create_dir_all(dir.join("src")).unwrap();
            std::fs::write(dir.join("src/counter.v"), "module counter; endmodule").unwrap();
            Self(dir)
        }

        /// Which stages ran, with their utilization, and when results were discarded.
        fn history(&self) -> Vec<String> {
            let path = self.0.join(".openhighway-work/proj-1/history");
            let text = std::fs::read_to_string(path).unwrap_or_default();
            text.lines().map(String::from).collect()
        }
    }

    impl Drop for Workspace {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    struct Finished {
        record: RunRecord,
        statuses: BTreeMap<String, NodeStatus>,
        logs: Vec<LogLine>,
        metric_updates: usize,
    }

    async fn run(ws: &Workspace, project: ProjectManifest, target: Option<&str>) -> Finished {
        let backend: Arc<dyn ExecutableBackend> = Arc::new(OrfsBackend::new());
        let manager = RunManager::new(ws.0.clone(), [backend]);
        let mut events = manager.subscribe();
        manager
            .start_run(project, target.map(String::from))
            .unwrap();
        let (mut statuses, mut logs, mut metric_updates) = (BTreeMap::new(), vec![], 0);
        loop {
            let event = tokio::time::timeout(Duration::from_secs(30), events.next())
                .await
                .expect("run timed out")
                .unwrap();
            match event {
                AppEvent::NodeStatusChanged {
                    node_id, status, ..
                } => {
                    statuses.insert(node_id, status);
                }
                AppEvent::LogBatch { lines, .. } => logs.extend(lines),
                AppEvent::RunMetricsUpdated { .. } => metric_updates += 1,
                AppEvent::RunFinished { record } => {
                    return Finished {
                        record,
                        statuses,
                        logs,
                        metric_updates,
                    };
                }
                _ => {}
            }
        }
    }

    fn project() -> ProjectManifest {
        let orfs = Path::new(env!("CARGO_MANIFEST_DIR")).join("src/fixtures/fake-orfs");
        ProjectManifest {
            // The ORFS checkout itself; the `flow` directory inside is found automatically.
            target: ExecutionTargetConfig::Local {
                tool_root: Some(orfs.display().to_string()),
            },
            ..sample_project()
        }
    }

    #[tokio::test]
    async fn full_flow_reports_metrics_and_markers() {
        let ws = Workspace::new("full");
        let done = run(&ws, project(), None).await;
        let log = || done.logs.iter().map(|l| &l.text).collect::<Vec<_>>();
        assert!(done.record.succeeded, "{:#?}", log());
        assert_eq!(done.statuses["synth"], NodeStatus::Succeeded);
        // The sample report has negative slack.
        assert_eq!(done.statuses["finish"], NodeStatus::SucceededWithWarnings);
        assert_eq!(done.metric_updates, 6);
        assert!(
            done.logs
                .iter()
                .any(|l| l.text == "ran synth util=45" && l.node_id.as_deref() == Some("synth"))
        );

        let metrics = &done.record.metrics;
        assert_eq!(metrics.digital.as_ref().unwrap().wns_ns, Some(-2.1134));
        let kinds: Vec<_> = markers(metrics).iter().map(|m| m.kind).collect();
        assert!(kinds.contains(&OverlayKind::DrcViolation));
        assert!(kinds.contains(&OverlayKind::TimingPath));

        // The viewer opens the layout by this path and expects the markers next to it.
        let layout = metrics.extra[LAYOUT_DOCUMENT_KEY].as_str().unwrap();
        assert!(ws.0.join(layout).is_file());
        let saved = std::fs::read(ws.0.join(format!("{layout}.markers.json"))).unwrap();
        let saved: Vec<OverlayMarker> = serde_json::from_slice(&saved).unwrap();
        assert_eq!(saved.len(), kinds.len());
    }

    #[tokio::test]
    async fn stages_leave_layouts_for_the_viewer() {
        let ws = Workspace::new("stages");
        let done = run(&ws, project(), None).await;
        assert!(done.record.succeeded, "{:#?}", done.logs);
        let results = ws.0.join(format!(
            ".openhighway-work/proj-1/results/{}/{}/base",
            done.record.pdk,
            project().top_module
        ));
        let read = |file: &str| std::fs::read_to_string(results.join(file)).unwrap();
        assert_eq!(read("2_floorplan.def"), "floorplan database\n");
        assert_eq!(read("3_place.def"), "place database\n");
        assert_eq!(read("4_cts.def"), "cts database\n");
        assert_eq!(read("4_cts.def.cells"), "MACRO cell\n");
        // Written by the flow itself, which must not find it changed.
        assert_eq!(read("6_final.def"), FINAL_DEF);
        assert_eq!(read("6_final.def.cells"), "MACRO cell\n");
        // This one has no database, which is not a problem of the stage.
        assert!(!results.join("5_route.def").exists());
        assert_eq!(done.statuses["cts"], NodeStatus::Succeeded);
    }

    #[tokio::test]
    async fn changed_settings_discard_previous_results() {
        let ws = Workspace::new("settings");
        for utilization in [45, 45, 50] {
            let mut project = project();
            project
                .config
                .insert("core_utilization".into(), json!(utilization));
            assert!(run(&ws, project, Some("synth")).await.record.succeeded);
        }
        assert_eq!(
            ws.history(),
            [
                "ran synth util=45",
                "ran synth util=45",
                "clean_all",
                "ran synth util=50"
            ]
        );
    }

    #[tokio::test]
    async fn failing_stage_stops_the_flow() {
        let ws = Workspace::new("failing");
        let mut project = project();
        // Misconfigure on purpose: the first stage checks that the source file exists.
        project.source_files = vec!["src/missing.v".into()];
        let done = run(&ws, project, None).await;
        assert!(!done.record.succeeded);
        assert_eq!(done.statuses["synth"], NodeStatus::Failed);
        assert_eq!(done.statuses["finish"], NodeStatus::Skipped);
        assert!(
            done.logs
                .iter()
                .any(|l| l.text.contains("`make synth` failed with exit code 2"))
        );
    }

    #[tokio::test]
    async fn missing_orfs_is_explained() {
        let ws = Workspace::new("no-orfs");
        let mut project = project();
        project.target = ExecutionTargetConfig::Local { tool_root: None };
        project
            .config
            .insert("flow_home".into(), json!("/does/not/exist"));
        let done = run(&ws, project, None).await;
        assert!(!done.record.succeeded);
        assert!(
            done.logs
                .iter()
                .any(|l| l.text.contains("not found in '/does/not/exist'"))
        );
    }
}
