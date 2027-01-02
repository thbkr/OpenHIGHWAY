use super::*;
use crate::events::EventHub;
use crate::manager::lock;
use async_trait::async_trait;
use chrono::Utc;
use openhighway_core::*;
use openhighway_rtl::{ORFS_RTL_NETLIST, cdc_audit};
use openhighway_workspace::{SEEDLESS_FINGERPRINT_KEY, Workspace, work_dir};
use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime};
use tokio::sync::{Barrier, Notify};

/// What the runtime says, with advice on a line of its own.
const STOPPED_DOCKER: &str = "Docker is not available: failed to connect to the docker API\n\
                              Start Docker: Colima is installed, but not running.\n\
                              Command: colima start";
/// netlist -> (tt, ss, ff) -> summary, plus an independent `lint` node.
const GRAPH: &[(&str, &[&str])] = &[
    ("netlist", &[]),
    ("lint", &[]),
    ("tt", &["netlist"]),
    ("ss", &["netlist"]),
    ("ff", &["netlist"]),
    ("summary", &["tt", "ss", "ff"]),
];

/// The flow of a digital design. The last stage has another name than in requests.
const STAGES: [(&str, NodeKind); 6] = [
    ("synth", NodeKind::Synthesis),
    ("floorplan", NodeKind::Floorplan),
    ("place", NodeKind::Placement),
    ("cts", NodeKind::ClockTree),
    ("route", NodeKind::Routing),
    ("signoff", NodeKind::Finishing),
];

/// Scripted backend; what a node does is chosen through the project config (`node id -> action`).
#[derive(Default)]
pub(crate) struct FakeBackend {
    /// Instead of `fake`.
    id: Option<&'static str>,
    pub(crate) executed: Mutex<Vec<String>>,
    corners: Option<Barrier>,
    blocked: Notify,
    limit: Option<usize>,
    /// Corners running now, and the most at any time.
    running: Mutex<(usize, usize)>,
    /// Has [`STAGES`] instead of [`GRAPH`].
    is_digital: bool,
    /// When the results were made that a run starts from, if there are any.
    pub(crate) results: Mutex<Option<SystemTime>>,
}

impl FakeBackend {
    /// Has the flow of a digital design, and results that were made at this time.
    pub(crate) fn digital(results: Option<SystemTime>) -> Self {
        Self {
            is_digital: true,
            results: Mutex::new(results),
            ..Self::default()
        }
    }
}

#[async_trait]
impl FlowBackend for FakeBackend {
    fn info(&self) -> BackendInfo {
        BackendInfo {
            id: self.id.unwrap_or("fake").into(),
            display_name: String::new(),
            description: String::new(),
            supported_domains: vec![],
            supported_pdks: vec![],
        }
    }
    fn config_schema(&self) -> ConfigSchema {
        ConfigSchema {
            backend_id: "fake".into(),
            version: "1".into(),
            sections: vec![ConfigSection {
                id: "nodes".into(),
                title: String::new(),
                description: None,
                fields: [
                    "netlist", "prepare", "tt", "ss", "ff", "gain", "power", "min_gain",
                ]
                .map(|key| ConfigField {
                    key: key.into(),
                    label: key.into(),
                    description: String::new(),
                    field_type: ConfigFieldType::String,
                    required: false,
                    default_value: None,
                    unit: None,
                    advanced: false,
                })
                .into(),
            }],
        }
    }
    fn generate_config(&self, project: &ProjectManifest) -> Result<GeneratedConfigBundle> {
        if project.top_module.is_empty() {
            return Err(CoreError::Config("top_module is required".into()));
        }
        if project.config.get("gain").is_some_and(|v| !v.is_number()) {
            return Err(CoreError::Config("gain must be a number".into()));
        }
        Ok(GeneratedConfigBundle {
            files: BTreeMap::new(),
        })
    }
    fn build_flow_graph(&self, _: &ProjectManifest) -> Result<FlowGraph> {
        let node = |(id, deps): &(&str, &[&str])| FlowNode {
            id: id.to_string(),
            label: id.to_string(),
            kind: NodeKind::Custom(id.to_string()),
            domain: DesignDomain::Analog,
            group: "g".into(),
            depends_on: deps.iter().map(|d| d.to_string()).collect(),
            inputs: vec![],
            outputs: vec![],
            backend_params: BTreeMap::new(),
            status: NodeStatus::Pending,
            started_at: None,
            finished_at: None,
            produced_artifacts: vec![],
        };
        let mut nodes: Vec<FlowNode> = GRAPH.iter().map(node).collect();
        if self.is_digital {
            let stages = STAGES.iter().enumerate().map(|(i, (id, kind))| FlowNode {
                kind: kind.clone(),
                ..node(&(id, &STAGES.map(|(id, _)| id)[i.saturating_sub(1)..i]))
            });
            nodes = stages.collect();
        }
        Ok(FlowGraph {
            id: "g".into(),
            backend_id: "fake".into(),
            nodes,
        })
    }
    fn parse_metrics(&self, _: &BTreeMap<String, String>) -> Result<RunMetrics> {
        Ok(RunMetrics::default())
    }
}

#[async_trait]
impl ExecutableBackend for FakeBackend {
    async fn prepare(&self, ctx: &ExecContext) -> Result<()> {
        match ctx.project.config.get("prepare") {
            Some(text) if text == "stopped docker" => {
                Err(CoreError::Runtime(STOPPED_DOCKER.into()))
            }
            Some(_) => Err(CoreError::Runtime("no tools".into())),
            None => Ok(()),
        }
    }

    fn check_resume(
        &self,
        _: &ProjectManifest,
        _: &Workspace,
        resume: &Resume,
    ) -> Result<SystemTime> {
        let missing = || CoreError::Config(format!("no result of {}", resume.after));
        self.results.lock().unwrap().ok_or_else(missing)
    }

    fn max_parallel_nodes(&self, _: &ProjectManifest) -> Option<usize> {
        self.limit
    }

    /// The reports of a node are in a directory of its own.
    fn artifacts(&self, project: &ProjectManifest) -> Vec<ArtifactPattern> {
        let graph = self.build_flow_graph(project).unwrap();
        let reports = graph.nodes.iter().map(|node| {
            let path = format!("{}/{}/*.rpt", work_dir(&project.id), node.id);
            ArtifactPattern::new(&node.id, ArtifactKind::TimingReport, path)
        });
        reports.collect()
    }

    fn tool_checks(&self) -> Vec<ToolCheck> {
        let check = |id, script: &str, required| ToolCheck {
            id,
            label: "Tool",
            script: script.into(),
            required,
            hint: "Install it.",
            command_hint: Some(Install::Command("install it")),
            part_of: None,
        };
        vec![
            check("present", "echo; echo Tool 1.2", true),
            check("configured", r#"[ "$1" = /opt/tools ] && echo "$1""#, true),
            check("missing", "echo '[ERROR] not here' >&2; exit 3", false),
            ToolCheck {
                part_of: Some("configured"),
                ..check("part", r#"[ "$1" = /opt/tools ]"#, true)
            },
        ]
    }

    fn tool_location(&self, project: &ProjectManifest) -> Option<String> {
        Some(project.config.get("tools")?.as_str()?.into())
    }

    async fn run_node(&self, ctx: &ExecContext, node: &FlowNode) -> Result<NodeOutcome> {
        self.executed.lock().unwrap().push(node.id.clone());
        ctx.log(LogSeverity::Info, format!("hello from {}", node.id))
            .await;
        let plan = ctx.project.floorplan.iter();
        for place in plan.flat_map(|plan| &plan.macro_placements) {
            let text = format!("{} at {}, {}", place.instance_name, place.x_um, place.y_um);
            ctx.log(LogSeverity::Info, text).await;
        }
        let is_corner = ["tt", "ss", "ff"].contains(&node.id.as_str());
        if let (true, Some(barrier)) = (is_corner, &self.corners) {
            barrier.wait().await;
        }
        if is_corner && self.limit.is_some() {
            {
                let mut running = self.running.lock().unwrap();
                running.0 += 1;
                running.1 = running.1.max(running.0);
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
            self.running.lock().unwrap().0 -= 1;
        }
        let action = ctx.project.config.get(&node.id).and_then(|v| v.as_str());
        match action {
            Some("tool error") => {
                ctx.log(LogSeverity::Stderr, "[ERROR ABC-0001] Too small.")
                    .await;
                return Err(CoreError::Runtime("exit code 2".into()));
            }
            Some("fail") => return Err(CoreError::Runtime("tool exited with 1".into())),
            Some("stopped docker") => return Err(CoreError::Runtime(STOPPED_DOCKER.into())),
            Some("report" | "report and fail") => {
                let path = format!("{}/{}/new.rpt", work_dir(&ctx.project.id), node.id);
                ctx.runtime.write_text_file(&path, "slack 1.0").await?;
                if action == Some("report and fail") {
                    return Err(CoreError::Runtime("tool exited with 1".into()));
                }
            }
            Some("rtl netlist") => {
                let results = format!("{}/results/sky130hd/top/base", work_dir(&ctx.project.id));
                let path = format!("{results}/{ORFS_RTL_NETLIST}");
                let netlist = r#"{"modules": {"top": {"ports": {}, "cells": {}, "netnames": {}}}}"#;
                ctx.runtime.write_text_file(&path, netlist).await?;
            }
            Some("panic") => panic!("backend bug"),
            Some("block") => {
                self.blocked.notify_one();
                ctx.cancel.cancelled().await;
                return Err(CoreError::Cancelled);
            }
            _ => {}
        }
        let number = |key| ctx.project.config.get(key).and_then(|v| v.as_f64());
        let corner = AnalogCornerMetrics {
            corner_name: node.id.clone(),
            dc_gain_db: number("gain"),
            power_mw: number("power"),
            passed: number("min_gain") <= number("gain"),
            ..Default::default()
        };
        Ok(NodeOutcome {
            failed: false,
            warnings: action == Some("warn"),
            metrics: is_corner.then(|| RunMetrics {
                analog_corners: vec![corner],
                extra: [("overlay_markers".into(), serde_json::json!([]))].into(),
                ..Default::default()
            }),
        })
    }
}

pub(crate) fn project(actions: &[(&str, &str)]) -> ProjectManifest {
    ProjectManifest {
        id: "p".into(),
        name: "Demo".into(),
        domain: DesignDomain::Analog,
        pdk: "sky130A".into(),
        backend_id: "fake".into(),
        top_module: "top".into(),
        source_files: vec![],
        sim_files: vec![],
        sim_profiles: vec![],
        target: ExecutionTargetConfig::Local { tool_root: None },
        config: actions
            .iter()
            .map(|(k, v)| (k.to_string(), serde_json::json!(v)))
            .collect(),
        backend_configs: Default::default(),
        macros: vec![],
        floorplan: None,
        analog_setup: None,
        cosim_setup: None,
        created_at: Utc::now(),
        updated_at: Utc::now(),
    }
}

/// A manager with a workspace of its own, because finished runs are saved there.
pub(crate) struct TestManager {
    manager: RunManager,
    pub(crate) workspace: PathBuf,
}

impl std::ops::Deref for TestManager {
    type Target = RunManager;
    fn deref(&self) -> &RunManager {
        &self.manager
    }
}

impl Drop for TestManager {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.workspace);
    }
}

pub(crate) fn manager(backend: &Arc<FakeBackend>) -> TestManager {
    static COUNT: AtomicUsize = AtomicUsize::new(0);
    let count = COUNT.fetch_add(1, Ordering::Relaxed);
    let name = format!("openhighway-executor-{}-{count}", std::process::id());
    let workspace = std::env::temp_dir().join(name);
    std::fs::create_dir_all(&workspace).unwrap();
    let backend: Arc<dyn ExecutableBackend> = Arc::clone(backend) as _;
    TestManager {
        manager: RunManager::new(workspace.clone(), [backend]),
        workspace,
    }
}

async fn next(stream: &mut EventStream) -> AppEvent {
    tokio::time::timeout(Duration::from_secs(10), stream.next())
        .await
        .expect("timed out waiting for an event")
        .expect("stream closed")
}

/// Collects events up to and including `RunFinished`.
pub(crate) async fn collect(stream: &mut EventStream) -> (Vec<AppEvent>, RunRecord) {
    let mut events = Vec::new();
    loop {
        let event = next(stream).await;
        events.push(event.clone());
        if let AppEvent::RunFinished { record } = event {
            return (events, record);
        }
    }
}

/// Final status per node; nodes without any status event are absent.
pub(crate) fn final_statuses(events: &[AppEvent]) -> BTreeMap<String, NodeStatus> {
    events
        .iter()
        .filter_map(|e| match e {
            AppEvent::NodeStatusChanged {
                node_id, status, ..
            } => Some((node_id.clone(), *status)),
            _ => None,
        })
        .collect()
}

#[tokio::test]
async fn runs_waves_in_order_with_parallel_nodes() {
    // The barrier only opens when all three corners are inside `run_node` at the same time.
    let backend = Arc::new(FakeBackend {
        corners: Some(Barrier::new(3)),
        ..Default::default()
    });
    let m = manager(&backend);
    let mut stream = m.subscribe();
    let run_id = m.start_run(project(&[("lint", "warn")]), None).unwrap();
    let (events, record) = collect(&mut stream).await;

    assert!(record.succeeded);
    assert_eq!(record.run_id, run_id);
    assert_eq!(record.metrics.analog_corners.len(), 3);
    let statuses = final_statuses(&events);
    assert_eq!(statuses["lint"], NodeStatus::SucceededWithWarnings);
    assert_eq!(statuses["summary"], NodeStatus::Succeeded);
    let executed = backend.executed.lock().unwrap();
    assert_eq!(executed.last().unwrap(), "summary");

    match &events[0] {
        AppEvent::RunStarted { graph, .. } => {
            assert!(graph.nodes.iter().all(|n| n.status == NodeStatus::Queued))
        }
        other => panic!("expected RunStarted, got {other:?}"),
    }
}

#[tokio::test]
async fn backends_can_limit_parallel_nodes() {
    let backend = Arc::new(FakeBackend {
        limit: Some(2),
        ..Default::default()
    });
    let m = manager(&backend);
    let mut stream = m.subscribe();
    m.start_run(project(&[]), None).unwrap();
    let (_, record) = collect(&mut stream).await;
    assert!(record.succeeded);
    assert_eq!(record.metrics.analog_corners.len(), 3);
    assert_eq!(*backend.running.lock().unwrap(), (0, 2));
}

#[tokio::test]
async fn logs_are_numbered_and_precede_the_final_status() {
    let m = manager(&Arc::default());
    let mut stream = m.subscribe();
    m.start_run(project(&[("netlist", "fail")]), Some("netlist".into()))
        .unwrap();
    let (events, _) = collect(&mut stream).await;

    let mut seqs = Vec::new();
    let mut error_seen = false;
    for event in &events {
        match event {
            AppEvent::LogBatch { lines, .. } => {
                seqs.extend(lines.iter().map(|l| l.seq));
                error_seen |= lines.iter().any(|l| {
                    l.severity == LogSeverity::Error && l.node_id.as_deref() == Some("netlist")
                });
            }
            AppEvent::NodeStatusChanged {
                status: NodeStatus::Failed,
                ..
            } => assert!(error_seen, "status arrived before its error line"),
            _ => {}
        }
    }
    assert!(error_seen);
    assert_eq!(seqs, (1..=seqs.len() as u64).collect::<Vec<_>>());
}

#[tokio::test]
async fn runs_place_macros_at_their_origins() {
    let m = manager(&Arc::new(FakeBackend {
        id: Some("orfs"),
        ..Default::default()
    }));
    let rtl = "module top(input a);\n  bias u_bias(.a(a));\nendmodule\n";
    std::fs::write(m.workspace.join("top.v"), rtl).unwrap();
    let mut project = project(&[]);
    project.domain = DesignDomain::Digital;
    project.backend_id = "orfs".into();
    project.source_files = vec!["top.v".into()];
    let reference = |name: &str| MacroReference {
        name: name.into(),
        lef_path: format!("{name}.lef"),
        gds_path: format!("{name}.gds"),
        lib_path: None,
        origin_um: Some((20.0, 30.5)),
        orientation: None,
        power: None,
        kind: None,
    };
    project.macros = vec![reference("bias"), reference("other")];
    let mut stream = m.subscribe();
    m.start_run(project, Some("lint".into())).unwrap();
    let (events, record) = collect(&mut stream).await;
    let batches = events.iter().filter_map(|event| match event {
        AppEvent::LogBatch { lines, .. } => Some(lines),
        _ => None,
    });
    let lines: Vec<&LogLine> = batches.flatten().collect();
    assert!(lines.iter().any(|line| line.text == "u_bias at 20, 30.5"));
    let is_warning = |line: &&&LogLine| line.severity == LogSeverity::Warning;
    let warnings: Vec<_> = lines.iter().filter(is_warning).collect();
    assert_eq!(warnings.len(), 1);
    assert!(warnings[0].text.contains("'other' has the origin"));
    assert!(record.succeeded);
    // The floorplan of the project itself has none of that, and it is what can be restored.
    let snapshot = record.floorplan_snapshot.as_ref();
    assert!(snapshot.is_some_and(FloorplanPlan::is_empty));
}

#[tokio::test]
async fn target_runs_only_the_required_subgraph() {
    let backend = Arc::new(FakeBackend::default());
    let m = manager(&backend);
    let mut stream = m.subscribe();
    m.start_run(project(&[]), Some("ss".into())).unwrap();
    let (events, record) = collect(&mut stream).await;

    assert!(record.succeeded);
    assert_eq!(*backend.executed.lock().unwrap(), ["netlist", "ss"]);
    assert_eq!(final_statuses(&events).len(), 2);
    let AppEvent::RunStarted { graph, .. } = &events[0] else {
        panic!("expected RunStarted")
    };
    let status = |id| graph.nodes.iter().find(|n| n.id == id).unwrap().status;
    assert_eq!(status("ss"), NodeStatus::Queued);
    assert_eq!(status("tt"), NodeStatus::Pending);
}

#[tokio::test]
async fn failure_skips_dependents_but_not_siblings() {
    for action in ["fail", "panic"] {
        let m = manager(&Arc::default());
        let mut stream = m.subscribe();
        m.start_run(project(&[("ss", action)]), None).unwrap();
        let (events, record) = collect(&mut stream).await;

        assert!(!record.succeeded);
        let statuses = final_statuses(&events);
        assert_eq!(statuses["ss"], NodeStatus::Failed);
        assert_eq!(statuses["tt"], NodeStatus::Succeeded);
        assert_eq!(statuses["summary"], NodeStatus::Skipped);
    }
}

#[tokio::test]
async fn failed_preparation_skips_everything() {
    let backend = Arc::new(FakeBackend::default());
    let m = manager(&backend);
    let mut stream = m.subscribe();
    m.start_run(project(&[("prepare", "fail")]), None).unwrap();
    let (events, record) = collect(&mut stream).await;

    assert!(!record.succeeded);
    assert!(backend.executed.lock().unwrap().is_empty());
    assert!(
        final_statuses(&events)
            .values()
            .all(|s| *s == NodeStatus::Skipped)
    );
    assert!(
        events
            .iter()
            .any(|e| matches!(e, AppEvent::Error { message } if message.contains("no tools")))
    );
}

#[tokio::test]
async fn cancel_stops_running_and_queued_nodes() {
    let backend = Arc::new(FakeBackend::default());
    let m = manager(&backend);
    let mut stream = m.subscribe();
    let run_id = m.start_run(project(&[("ss", "block")]), None).unwrap();
    backend.blocked.notified().await;
    assert!(m.cancel_run(&run_id));
    let (events, record) = collect(&mut stream).await;

    assert!(!record.succeeded);
    let statuses = final_statuses(&events);
    assert_eq!(statuses["ss"], NodeStatus::Cancelled);
    assert_eq!(statuses["summary"], NodeStatus::Cancelled);
    // It has ended, so there is nothing to cancel.
    assert!(!m.cancel_run(&run_id));
}

#[tokio::test]
async fn rejects_invalid_requests_up_front() {
    let backend = Arc::new(FakeBackend::default());
    let m = manager(&backend);

    let mut unknown = project(&[]);
    unknown.backend_id = "spice".into();
    assert!(matches!(
        m.start_run(unknown, None),
        Err(CoreError::NotFound(_))
    ));
    let mut invalid = project(&[]);
    invalid.top_module.clear();
    assert!(matches!(
        m.start_run(invalid, None),
        Err(CoreError::Config(_))
    ));
    assert!(matches!(
        m.start_run(project(&[]), Some("nope".into())),
        Err(CoreError::NotFound(_))
    ));

    // One run per project at a time; the project is free again once `RunFinished` arrives.
    let mut stream = m.subscribe();
    let first = m.start_run(project(&[("netlist", "block")]), None).unwrap();
    assert!(matches!(
        m.start_run(project(&[]), None),
        Err(CoreError::Conflict(_))
    ));
    backend.blocked.notified().await;
    assert!(m.cancel_run(&first));
    collect(&mut stream).await;
    m.start_run(project(&[]), None).unwrap();
}

#[tokio::test]
async fn flows_are_not_started_with_filelists() {
    let backend = Arc::new(FakeBackend::digital(Some(SystemTime::now())));
    let m = manager(&backend);
    std::fs::write(m.workspace.join("top.v"), "module top; endmodule").unwrap();
    let mut project = project(&[]);
    project.source_files = vec!["top.v".into(), "design.f".into()];
    let circuit = project.clone();
    project.domain = DesignDomain::Digital;
    let list = "Filelist among the source files: 'design.f' is a .f filelist, which cannot be passed directly as an RTL source. Expand it with 'Import .f Filelist' instead, so that the project has the files that it lists.";
    let missing = "File of a filelist is missing: 'design.f' lists 'gone.v', which does not exist in the workspace.";
    for (content, expected) in [
        ("top.v\n", list.to_string()),
        ("top.v\ngone.v\n", format!("{list} {missing}")),
    ] {
        std::fs::write(m.workspace.join("design.f"), content).unwrap();
        let later = FlowResumeOptions {
            from_node_id: Some("cts".into()),
            ..Default::default()
        };
        let sweep = SweepRequest {
            project: project.clone(),
            ..sweep(vec![axis("synth", serde_json::json!(["a", "b"]))])
        };
        let auto_tune = AutoTuneRequest {
            project: project.clone(),
            objective: AutoTuneObjective::CloseTiming,
            max_trials: 2,
            knobs: vec![],
            target_node_id: None,
            require_drc_clean: true,
            require_timing_clean: true,
            require_specs_met: true,
        };
        let auto_tune = m.start_auto_tune(auto_tune).await;
        for (what, answer) in [
            ("run", m.start_run(project.clone(), None)),
            ("later", m.resume_run(project.clone(), None, later)),
            ("sweep", m.run_sweep(sweep)),
            ("auto-tuner", auto_tune.map(|tune| tune.tune_id)),
        ] {
            match answer {
                Err(CoreError::Config(text)) => assert_eq!(text, expected, "{what}"),
                other => panic!("{what}: {other:?}"),
            }
        }
    }
    assert!(backend.executed.lock().unwrap().is_empty());

    // The simulation of a circuit does not read it.
    let mut events = m.subscribe();
    m.start_run(circuit, None).unwrap();
    assert!(collect(&mut events).await.1.succeeded);
}

#[tokio::test]
async fn two_windows_do_not_run_the_same_project() {
    let backend = Arc::new(FakeBackend::default());
    let m = manager(&backend);
    let mut stream = m.subscribe();
    let other_backend = Arc::new(FakeBackend::default());
    let other = RunManager::new(m.workspace.clone(), [other_backend as _]);
    let first = m.start_run(project(&[("netlist", "block")]), None).unwrap();
    backend.blocked.notified().await;

    let error = other.start_run(project(&[]), None).unwrap_err();
    assert!(matches!(error, CoreError::Conflict(_)), "{error}");
    let text = error.to_string();
    assert!(
        text.contains("already has a run in progress in another window"),
        "{text}"
    );
    // Its results can neither be deleted nor read meanwhile.
    let cleaned = other.clean_project("p".into(), true).await;
    assert!(
        matches!(cleaned, Err(CoreError::Conflict(_))),
        "{cleaned:?}"
    );
    assert!(other.require_no_run("p").is_err());
    // Another project has files of its own.
    let mut second = project(&[]);
    second.id = "q".into();
    let mut others = other.subscribe();
    other.start_run(second, None).unwrap();
    collect(&mut others).await;

    assert!(m.cancel_run(&first));
    collect(&mut stream).await;
    other.start_run(project(&[]), None).unwrap();
    collect(&mut others).await;
    // Both are in the history.
    let runs = openhighway_workspace::load_runs(&m.workspace, "p").unwrap();
    assert_eq!(runs.len(), 2);
    assert!(other.clean_project("p".into(), true).await.is_ok());
}

#[tokio::test]
async fn shutdown_cancels_and_waits_for_runs() {
    let backend = Arc::new(FakeBackend::default());
    let m = manager(&backend);
    let mut stream = m.subscribe();
    m.start_run(project(&[("netlist", "block")]), None).unwrap();
    backend.blocked.notified().await;
    tokio::time::timeout(Duration::from_secs(5), m.shutdown())
        .await
        .unwrap();
    assert!(!collect(&mut stream).await.1.succeeded);
    assert!(m.start_run(project(&[]), None).is_err());
}

#[tokio::test]
async fn late_subscriber_receives_current_state() {
    let backend = Arc::new(FakeBackend::default());
    let m = manager(&backend);
    m.start_run(project(&[("ss", "block")]), None).unwrap();
    backend.blocked.notified().await;

    let mut late = m.subscribe();
    let AppEvent::RunStarted { graph, .. } = next(&mut late).await else {
        panic!("expected a RunStarted snapshot")
    };
    let node = |id: &str| graph.nodes.iter().find(|n| n.id == id).unwrap();
    assert_eq!(node("netlist").status, NodeStatus::Succeeded);
    assert!(node("netlist").finished_at.is_some());
    assert_eq!(node("ss").status, NodeStatus::Running);
    assert_eq!(node("summary").status, NodeStatus::Queued);
    m.shutdown().await;
}

#[tokio::test]
async fn a_shared_stream_can_be_replayed() {
    let hub = Arc::new(EventHub::with_capacity(4));
    let error = |i: usize| AppEvent::Error {
        message: i.to_string(),
    };
    let mut stream = hub.subscribe();
    stream.replay();
    let graph = FakeBackend::default()
        .build_flow_graph(&project(&[]))
        .unwrap();
    hub.publish(AppEvent::RunStarted {
        run_id: "r".into(),
        graph,
    });
    hub.publish(error(1));
    stream.replay();
    hub.publish(error(2));
    // Nothing is lost, and the run comes again after what was sent before.
    let is_run = |e: &AppEvent| matches!(e, AppEvent::RunStarted { run_id, .. } if run_id == "r");
    let is_error = |e: &AppEvent, i: usize| matches!(e, AppEvent::Error { message } if *message == i.to_string());
    assert!(is_run(&next(&mut stream).await));
    assert!(is_error(&next(&mut stream).await, 1));
    assert!(is_run(&next(&mut stream).await));
    assert!(is_error(&next(&mut stream).await, 2));

    // Even if it has fallen behind.
    (0..9).for_each(|i| hub.publish(error(i)));
    stream.replay();
    let event = next(&mut stream).await;
    assert!(matches!(&event, AppEvent::Error { message } if message.contains("fell behind")));
    assert!(is_run(&next(&mut stream).await));
    hub.publish(error(10));
    assert!(is_error(&next(&mut stream).await, 10));
}

#[tokio::test]
async fn lagging_subscriber_is_resynchronised() {
    let hub = Arc::new(EventHub::with_capacity(4));
    let graph = |id: &str| {
        let mut graph = FakeBackend::default()
            .build_flow_graph(&project(&[]))
            .unwrap();
        graph.id = id.into();
        AppEvent::RunStarted {
            run_id: id.into(),
            graph,
        }
    };
    let mut stream = hub.subscribe();
    hub.publish(graph("ends"));
    assert!(matches!(
        next(&mut stream).await,
        AppEvent::RunStarted { .. }
    ));

    let now = Utc::now();
    hub.publish(AppEvent::RunFinished {
        record: RunRecord {
            run_id: "ends".into(),
            label: String::new(),
            project_id: String::new(),
            backend_id: String::new(),
            pdk: String::new(),
            started_at: now,
            finished_at: Some(now),
            duration_secs: Some(0.0),
            succeeded: true,
            metrics: RunMetrics::default(),
            config_snapshot: None,
            sources_fingerprint: None,
            target_node_id: None,
            layout_snapshot_path: None,
            report_snapshot_path: None,
            sim_view: None,
            floorplan_snapshot: None,
        },
    });
    hub.publish(graph("live"));
    for _ in 0..10 {
        hub.publish(AppEvent::NodeStatusChanged {
            run_id: "live".into(),
            node_id: "netlist".into(),
            status: NodeStatus::Running,
        });
    }

    assert!(matches!(next(&mut stream).await, AppEvent::Error { .. }));
    assert!(matches!(
        next(&mut stream).await,
        AppEvent::RunFinished { record } if record.run_id == "ends"
    ));
    let AppEvent::RunStarted { run_id, graph } = next(&mut stream).await else {
        panic!("expected a RunStarted snapshot")
    };
    assert_eq!(run_id, "live");
    assert_eq!(graph.nodes[0].status, NodeStatus::Running);
}

#[tokio::test]
async fn finished_runs_are_saved_before_they_are_announced() {
    let m = manager(&Arc::default());
    let mut events = m.subscribe();
    let mut expected = Vec::new();
    for action in ["fail", "ok"] {
        m.start_run(project(&[("tt", action)]), None).unwrap();
        let (_, record) = collect(&mut events).await;
        expected.push((record.run_id, action == "ok"));
        let saved = openhighway_workspace::load_runs(&m.workspace, "p").unwrap();
        let saved: Vec<_> = saved.into_iter().map(|r| (r.run_id, r.succeeded)).collect();
        assert_eq!(saved, expected);
    }
}

#[tokio::test]
async fn the_check_of_clock_domains_knows_the_sources_of_a_synthesis() {
    let backend = Arc::new(FakeBackend::digital(Some(SystemTime::now())));
    let m = manager(&backend);
    let sources = ["top.v", "dma.v"].map(String::from);
    let top = "module top (input clk); dma u_dma (.clk(clk)); endmodule";
    let dma = "module dma (input clk); endmodule";
    for (path, text) in sources.iter().zip([top, dma]) {
        let path = m.workspace.join(path);
        std::fs::write(&path, text).unwrap();
        let file = std::fs::File::options().write(true).open(path).unwrap();
        let past = SystemTime::now() - Duration::from_secs(3600);
        file.set_modified(past).unwrap();
    }
    let mut project = project(&[("synth", "rtl netlist"), ("route", "block")]);
    project.domain = DesignDomain::Digital;
    project.source_files = sources.to_vec();
    let audit = |project: &ProjectManifest| {
        let project = project.clone();
        let workspace = Workspace::open(&m.workspace).unwrap();
        cdc_audit(&workspace, &CdcAuditRequest { project }).unwrap()
    };
    assert_eq!(audit(&project).engine, "rust_structural");

    // As soon as the netlist is there, and not only after the whole run.
    let mut stream = m.subscribe();
    let run_id = m.start_run(project.clone(), None).unwrap();
    backend.blocked.notified().await;
    assert_eq!(audit(&project).engine, "yosys_netlist");
    assert!(m.cancel_run(&run_id));
    collect(&mut stream).await;
    let mut removed = project.clone();
    removed.source_files.pop();
    let incomplete = audit(&removed);
    assert_eq!(incomplete.engine, "rust_structural");
    assert!(!incomplete.passed);

    // A run that begins after the synthesis leaves its netlist alone, whatever the project has now.
    let options = FlowResumeOptions {
        from_node_id: Some("signoff".into()),
        ..FlowResumeOptions::default()
    };
    let mut stream = m.subscribe();
    m.resume_run(removed.clone(), None, options).unwrap();
    collect(&mut stream).await;
    assert_eq!(audit(&removed).engine, "rust_structural");
    assert_eq!(audit(&project).engine, "yosys_netlist");
}

#[tokio::test]
async fn runs_remember_their_floorplan() {
    let m = manager(&Arc::default());
    let mut events = m.subscribe();
    let plan: FloorplanPlan = serde_json::from_value(serde_json::json!({
        "die_area_um": [0.0, 0.0, 400.0, 300.0], "core_area_um": [10.0, 10.0, 390.0, 290.0],
        "snap_grid_um": 0.46,
        "macro_placements": [{
            "instance_name": "u_ram", "macro_name": "ram", "x_um": 40.0, "y_um": 50.0,
            "orientation": "R90", "halo_um": [5.0, 5.0, 2.0, 2.0], "locked": true,
        }],
        "io_pin_groups": [{ "edge": "west", "patterns": ["clk", "data[*]"] }],
    }))
    .unwrap();
    let mut project = project(&[]);
    let mut expected = Vec::new();
    // It is changed between the runs, and removed in the end.
    let mut wider = plan.clone();
    wider.die_area_um = Some([0.0, 0.0, 500.0, 300.0]);
    for plan in [Some(plan), Some(wider), None] {
        project.floorplan = plan.clone();
        m.start_run(project.clone(), None).unwrap();
        let (_, record) = collect(&mut events).await;
        // An automatic size is an empty plan.
        let plan = serde_json::json!(plan.unwrap_or_default());
        assert_eq!(serde_json::json!(record.floorplan_snapshot), plan);
        expected.push(plan);
    }
    let saved = openhighway_workspace::load_runs(&m.workspace, "p").unwrap();
    let saved = saved.iter().map(|run| &run.floorplan_snapshot);
    let saved: Vec<_> = saved.map(|plan| serde_json::json!(plan)).collect();
    assert_eq!(saved, expected);
}

#[tokio::test]
async fn runs_with_other_seeds_have_a_fingerprint_in_common() {
    let backend = Arc::new(FakeBackend::digital(None));
    let m = manager(&backend);
    let mut events = m.subscribe();
    std::fs::write(m.workspace.join("top.v"), "module top; endmodule").unwrap();
    let mut project = project(&[]);
    project.domain = DesignDomain::Digital;
    project.source_files = vec!["top.v".into()];
    let mut run = async |project: &ProjectManifest, from: Option<&str>| {
        let options = FlowResumeOptions {
            from_node_id: from.map(String::from),
            ..FlowResumeOptions::default()
        };
        m.resume_run(project.clone(), None, options).unwrap();
        let (_, record) = collect(&mut events).await;
        let common = record.metrics.extra.get(SEEDLESS_FINGERPRINT_KEY);
        let common = common.map(|fingerprint| fingerprint.as_str().unwrap().to_string());
        (
            record.sources_fingerprint.unwrap(),
            common,
            record.started_at,
        )
    };
    let (plain, common, _) = run(&project, None).await;
    assert_eq!(common, None);
    let set_seed = |project: &mut ProjectManifest, seed: u32| {
        let variables = serde_json::json!({ "GPL_RANDOM_SEED": seed });
        project.config.insert("extra_mk_vars".into(), variables);
    };
    set_seed(&mut project, 1);
    let (first, common, _) = run(&project, None).await;
    assert_eq!(common.as_ref(), Some(&plain));
    set_seed(&mut project, 2);
    let (second, common, started) = run(&project, None).await;
    assert_eq!(common.as_ref(), Some(&plain));
    assert!(first != second && first != plain && second != plain);

    // A run that starts in the middle has the state of the results it starts from.
    *backend.results.lock().unwrap() = Some(started.into());
    std::fs::write(m.workspace.join("top.v"), "module top; wire a; endmodule").unwrap();
    let (resumed, common, _) = run(&project, Some("route")).await;
    assert_eq!((resumed, common.as_ref()), (second, Some(&plain)));
    let (changed, common, _) = run(&project, None).await;
    assert_ne!(changed, plain);
    assert!(common.is_some_and(|common| common != plain && common != changed));
}

#[tokio::test]
async fn records_tell_an_empty_floorplan_from_an_unknown_one() {
    let m = manager(&Arc::default());
    let mut events = m.subscribe();
    m.start_run(project(&[]), None).unwrap();
    let (_, record) = collect(&mut events).await;
    let saved = serde_json::json!(record);
    assert!(saved["floorplan_snapshot"].is_object(), "{saved}");
    let read: RunRecord = serde_json::from_value(saved.clone()).unwrap();
    let snapshot = read.floorplan_snapshot.as_ref();
    assert!(snapshot.is_some_and(FloorplanPlan::is_empty));
    assert_eq!(serde_json::json!(read), saved);

    // Records from before v0.9.10 do not say, and must not claim an empty one when they are saved again.
    let mut legacy = saved;
    legacy.as_object_mut().unwrap().remove("floorplan_snapshot");
    let read: RunRecord = serde_json::from_value(legacy.clone()).unwrap();
    assert!(read.floorplan_snapshot.is_none());
    assert_eq!(serde_json::json!(read), legacy);
}

#[cfg(unix)]
#[tokio::test]
async fn the_doctor_looks_for_the_tools_of_a_backend() {
    let m = manager(&Arc::default());
    let local = |tool_root: Option<&str>| ExecutionTargetConfig::Local {
        tool_root: tool_root.map(String::from),
    };
    let find = |report: &DoctorReport, id: &str| {
        let check = report.checks.iter().find(|c| c.id == id);
        check.unwrap_or_else(|| panic!("{report:?}")).clone()
    };

    let report = m
        .run_doctor(&local(None), Some("fake"), true)
        .await
        .unwrap();
    assert_eq!(report.target_kind, "local");
    assert!(!report.ready);
    assert_eq!(find(&report, "workspace").status, DoctorStatus::Ok);
    let present = find(&report, "present");
    assert_eq!(present.status, DoctorStatus::Ok);
    assert_eq!(present.detail, "Tool 1.2");
    assert_eq!(present.hint, None);
    // What comes with a missing tool is no problem of its own.
    assert_eq!(find(&report, "configured").status, DoctorStatus::Error);
    let part = find(&report, "part");
    assert_eq!(part.status, DoctorStatus::Warning);
    assert!(part.detail.contains("it needs 'Tool'"), "{part:?}");
    assert_eq!((part.hint, part.command_hint), (None, None));
    let missing = find(&report, "missing");
    assert_eq!(missing.status, DoctorStatus::Warning);
    assert_eq!(missing.detail, "not here");
    assert_eq!(missing.command_hint.as_deref(), Some("install it"));

    // Optional tools do not matter for being ready.
    let target = local(Some("/opt/tools"));
    let report = m.run_doctor(&target, Some("fake"), true).await.unwrap();
    assert!(report.ready, "{report:?}");
    let report = m.run_doctor(&target, None, true).await.unwrap();
    assert!(report.ready, "{report:?}");

    let unknown = m.run_doctor(&target, Some("unknown"), true).await;
    assert!(unknown.is_err());
}

/// The workspace may be the home directory or any other that the application was started in.
#[cfg(unix)]
#[tokio::test]
async fn the_doctor_leaves_the_workspace_alone_without_a_project() {
    let m = manager(&Arc::default());
    let files = || std::fs::read_dir(&m.workspace).unwrap().count();
    let before = files();
    let target = ExecutionTargetConfig::Local {
        tool_root: Some("/opt/tools".into()),
    };
    let report = m.run_doctor(&target, Some("fake"), false).await.unwrap();
    assert!(report.ready, "{report:?}");
    let workspace = report.checks.iter().find(|c| c.id == "workspace");
    let detail = &workspace.unwrap().detail;
    assert!(detail.contains("temporary directory"), "{detail}");
    assert_eq!(files(), before);

    m.run_doctor(&target, Some("fake"), true).await.unwrap();
    assert!(m.workspace.join(".openhighway-work").is_dir());
}

#[cfg(unix)]
#[tokio::test]
async fn a_project_is_not_ready_without_its_tools() {
    let m = manager(&Arc::default());
    let check = async |project: ProjectManifest| {
        let workspace = Workspace::open(&m.workspace).unwrap();
        let request = PreflightRequest { project };
        m.preflight(workspace, request).await.unwrap()
    };
    let found = check(project(&[("tools", "/opt/tools")])).await;
    assert!(found.ready, "{found:?}");
    assert_eq!(found.issues.len(), 0, "{found:?}");

    let found = check(project(&[])).await;
    assert!(!found.ready);
    let [issue] = &found.issues[..] else {
        panic!("{found:?}");
    };
    assert_eq!(issue.code, "missing_tool");
    assert_eq!(issue.severity, DiagnosticSeverity::Error);
    assert_eq!(issue.detail, "Not found. Install it.");
    let fix = &issue.quick_fix.as_ref().unwrap().action;
    let QuickFixAction::SwitchTarget { target } = fix else {
        panic!("{fix:?}");
    };
    assert!(matches!(target, ExecutionTargetConfig::Docker { .. }));

    // Mistakes in the project are told together with those of the target.
    let mut wrong = project(&[]);
    wrong.top_module.clear();
    let found = check(wrong).await;
    let codes: Vec<&str> = found.issues.iter().map(|i| i.code.as_str()).collect();
    assert_eq!(codes, ["invalid_config", "missing_tool"]);

    let mut elsewhere = project(&[]);
    elsewhere.target = ExecutionTargetConfig::Docker {
        image: "-invalid".into(),
        mounts: vec![],
    };
    let found = check(elsewhere).await;
    assert!(!found.ready);
    assert_eq!(found.issues[0].code, "target_not_ready");
}

fn axis(key: &str, values: serde_json::Value) -> SweepAxis {
    SweepAxis {
        key: key.into(),
        label: String::new(),
        values: values.as_array().unwrap().clone(),
    }
}

fn sweep(axes: Vec<SweepAxis>) -> SweepRequest {
    SweepRequest {
        project: project(&[]),
        name: "Test".into(),
        axes,
        max_parallel: None,
        target_node_id: None,
    }
}

/// Follows a sweep until it has completed. No other events may appear.
async fn collect_sweep(stream: &mut EventStream) -> Vec<SweepRecord> {
    let mut updates = Vec::new();
    loop {
        match next(stream).await {
            AppEvent::SweepUpdated { sweep } => updates.push(sweep),
            other => panic!("expected SweepUpdated, got {other:?}"),
        }
        if updates.last().unwrap().completed {
            return updates;
        }
    }
}

fn point_statuses(sweep: &SweepRecord) -> Vec<SweepPointStatus> {
    sweep.points.iter().map(|p| p.status).collect()
}

#[tokio::test]
async fn sweeps_mark_only_points_that_meet_their_specifications() {
    use serde_json::json;
    let m = manager(&Arc::default());
    let mut stream = m.subscribe();
    // The first two are as good as the others, but miss their specification.
    for (min_gain, expected) in [([70, 50], vec![2]), ([70, 80], vec![])] {
        let request = sweep(vec![
            axis("min_gain", json!(min_gain)),
            axis("gain", json!([60, 55])),
        ]);
        m.run_sweep(request).unwrap();
        let updates = collect_sweep(&mut stream).await;
        let points = &updates.last().unwrap().points;
        assert!(
            points
                .iter()
                .all(|p| p.status == SweepPointStatus::Succeeded)
        );
        let best = points.iter().filter(|p| p.is_pareto).map(|p| p.index);
        assert_eq!(best.collect::<Vec<_>>(), expected);
    }
}

#[tokio::test]
async fn sweeps_run_every_combination() {
    use serde_json::json;
    let m = manager(&Arc::default());
    let mut stream = m.subscribe();
    let mut request = sweep(vec![
        axis("gain", json!([40, 60])),
        axis("power", json!([1.0, 2.0, 0.5])),
    ]);
    request.axes[0].label = "Gain".into();
    request.max_parallel = Some(2);
    let id = m.run_sweep(request).unwrap();
    let updates = collect_sweep(&mut stream).await;

    let running = |s: &SweepRecord| {
        let statuses = point_statuses(s);
        let running = statuses.iter().filter(|s| **s == SweepPointStatus::Running);
        running.count()
    };
    assert_eq!(updates.iter().map(running).max(), Some(2));
    assert_eq!(point_statuses(&updates[0]), [SweepPointStatus::Pending; 6]);

    let last = updates.last().unwrap();
    assert_eq!((&last.sweep_id, &*last.project_id), (&id, "p"));
    assert!(last.finished_at.is_some() && !last.cancelled);
    assert_eq!(point_statuses(last), [SweepPointStatus::Succeeded; 6]);
    let labels: Vec<_> = last.points.iter().map(|p| p.label.as_str()).collect();
    assert_eq!(labels[..2], ["Gain=40, power=1.0", "Gain=40, power=2.0"]);
    assert_eq!(last.points[5].overrides["power"], json!(0.5));
    let pareto: Vec<_> = last.points.iter().filter(|p| p.is_pareto).collect();
    assert_eq!(pareto.len(), 1);
    assert_eq!(pareto[0].index, 5);
    for point in &last.points {
        let metrics = point.metrics.as_ref().unwrap();
        assert_eq!(metrics.analog_corners.len(), 3);
        assert!(metrics.extra.is_empty());
        assert!(point.run_id.is_some() && point.duration_ms.is_some());
        let dir = openhighway_workspace::work_dir(&format!("p-{id}-{}", point.index));
        let log = std::fs::read_to_string(m.workspace.join(dir).join("run.log")).unwrap();
        assert!(log.contains("hello from summary"), "{log}");
    }

    let saved = m.list_sweeps("p".into()).await.unwrap();
    assert_eq!(json!(saved), json!([last]));
    // Points are not part of the run history.
    let runs = openhighway_workspace::load_runs(&m.workspace, "p").unwrap();
    assert!(runs.is_empty());
}

#[tokio::test]
async fn sweeps_run_equal_values_once() {
    use serde_json::json;
    let m = manager(&Arc::default());
    let mut stream = m.subscribe();
    let many = vec![json!(8); 100];
    let axes = vec![
        axis("gain", json!([8, 8, 8.0, 10, 8])),
        axis("power", json!(many)),
        axis("netlist", json!(["fast", "slow", "fast"])),
    ];
    m.run_sweep(sweep(axes)).unwrap();
    let last = collect_sweep(&mut stream).await.pop().unwrap();
    let values: Vec<_> = last.axes.iter().map(|axis| json!(axis.values)).collect();
    assert_eq!(
        values,
        [json!([8, 10]), json!([8]), json!(["fast", "slow"])]
    );
    assert_eq!(last.points.len(), 4);
}

#[tokio::test]
async fn sweeps_go_on_after_failures() {
    use serde_json::json;
    let m = manager(&Arc::default());
    let mut stream = m.subscribe();
    let mut request = sweep(vec![axis(
        "ss",
        json!(["fail", "panic", "ok", "tool error"]),
    )]);
    request.target_node_id = Some("ss".into());
    m.run_sweep(request.clone()).unwrap();
    let last = collect_sweep(&mut stream).await.pop().unwrap();
    use SweepPointStatus::*;
    assert_eq!(point_statuses(&last), [Failed, Failed, Succeeded, Failed]);
    let error = |i: usize| last.points[i].error.clone().unwrap();
    assert_eq!(error(0), "ss: runtime execution error: tool exited with 1");
    assert!(error(1).starts_with("ss: "), "{}", error(1));
    assert_eq!(last.points[2].error, None);
    assert!(error(3).ends_with("exit code 2: [ERROR ABC-0001] Too small."));
    let metrics = last.points[2].metrics.as_ref().unwrap();
    assert_eq!(metrics.analog_corners.len(), 1);

    request.axes = vec![axis("prepare", json!(["fail"]))];
    m.run_sweep(request).unwrap();
    let last = collect_sweep(&mut stream).await.pop().unwrap();
    let error = last.points[0].error.clone().unwrap();
    assert!(error.contains("no tools"), "{error}");
    let sweeps = m.list_sweeps("p".into()).await.unwrap();
    assert_eq!(sweeps.len(), 2);
    assert_eq!(sweeps[1].sweep_id, last.sweep_id);
}

#[tokio::test]
async fn sweeps_keep_all_lines_of_an_error() {
    use serde_json::json;
    let m = manager(&Arc::default());
    let mut stream = m.subscribe();
    let expected = format!("runtime execution error: {STOPPED_DOCKER}");
    // Docker may already be stopped when a point starts, or stop while it runs.
    for (key, node) in [("prepare", ""), ("ss", "ss: ")] {
        let mut request = sweep(vec![axis(key, json!(["stopped docker"]))]);
        request.target_node_id = Some("ss".into());
        m.run_sweep(request).unwrap();
        let last = collect_sweep(&mut stream).await.pop().unwrap();
        let error = last.points[0].error.as_ref().unwrap();
        assert_eq!(*error, format!("{node}{expected}"));
        assert!(error.ends_with("\nCommand: colima start"));
        assert!(crate::is_infrastructure_error(error));
        let sweeps = m.list_sweeps("p".into()).await.unwrap();
        assert_eq!(sweeps.last().unwrap().points[0].error.as_ref(), Some(error));
    }
}

#[tokio::test]
async fn sweeps_can_be_cancelled_and_followed_late() {
    use serde_json::json;
    let backend = Arc::new(FakeBackend::default());
    let m = manager(&backend);
    let mut request = sweep(vec![axis("ss", json!(["ok", "block", "fine"]))]);
    request.max_parallel = Some(1);
    let id = m.run_sweep(request.clone()).unwrap();
    backend.blocked.notified().await;

    let conflict = m.run_sweep(request.clone());
    assert!(matches!(conflict, Err(CoreError::Conflict(_))));
    let mut late = m.subscribe();
    let AppEvent::SweepUpdated { sweep } = next(&mut late).await else {
        panic!("expected a snapshot")
    };
    use SweepPointStatus::*;
    assert_eq!(point_statuses(&sweep), [Succeeded, Running, Pending]);
    let listed = m.list_sweeps("p".into()).await.unwrap();
    assert_eq!(point_statuses(&listed[0]), [Succeeded, Running, Pending]);

    m.cancel_sweep(&id).unwrap();
    let last = collect_sweep(&mut late).await.pop().unwrap();
    assert!(last.cancelled && last.completed);
    assert_eq!(point_statuses(&last), [Succeeded, Cancelled, Cancelled]);
    let gone = m.cancel_sweep(&id);
    assert!(matches!(gone, Err(CoreError::NotFound(_))));

    // The project is free again, and closing the application ends the next one.
    m.run_sweep(request.clone()).unwrap();
    backend.blocked.notified().await;
    m.shutdown().await;
    assert!(collect_sweep(&mut late).await.pop().unwrap().cancelled);
    assert!(m.run_sweep(request).is_err());
}

#[tokio::test]
async fn invalid_sweeps_are_refused() {
    use serde_json::json;
    let m = manager(&Arc::default());
    let nine: Vec<u32> = (0..9).collect();
    for axes in [
        vec![],
        vec![axis("gain", json!([]))],
        vec![axis("gain", json!([1])), axis("gain", json!([2]))],
        vec![axis("typo", json!([1]))],
        vec![axis("gain", json!([1, "much"]))],
        vec![axis("gain", json!(nine)), axis("power", json!(nine))],
    ] {
        let refused = m.run_sweep(sweep(axes));
        assert!(matches!(refused, Err(CoreError::Config(_))), "{refused:?}");
    }
    let mut request = sweep(vec![axis("gain", json!([1]))]);
    request.target_node_id = Some("nope".into());
    let refused = m.run_sweep(request.clone());
    assert!(matches!(refused, Err(CoreError::NotFound(_))));
    request.project.backend_id = "nope".into();
    let refused = m.run_sweep(request);
    assert!(matches!(refused, Err(CoreError::NotFound(_))));
    assert!(m.list_sweeps("p".into()).await.unwrap().is_empty());
}

#[tokio::test]
async fn interrupted_sweeps_are_not_shown_as_active() {
    use serde_json::json;
    let m = manager(&Arc::default());
    let mut stream = m.subscribe();
    m.run_sweep(sweep(vec![axis("gain", json!([1, 2]))]))
        .unwrap();
    let mut record = collect_sweep(&mut stream).await.pop().unwrap();
    record.completed = false;
    record.finished_at = None;
    record.points[1].status = SweepPointStatus::Running;
    openhighway_workspace::save_sweep(&m.workspace, &record).unwrap();

    let sweeps = m.list_sweeps("p".into()).await.unwrap();
    assert!(sweeps[0].completed && sweeps[0].cancelled);
    use SweepPointStatus::*;
    assert_eq!(point_statuses(&sweeps[0]), [Succeeded, Cancelled]);
}

#[tokio::test]
async fn lagging_subscriber_learns_that_a_sweep_has_ended() {
    let hub = Arc::new(EventHub::with_capacity(2));
    let update = |id: &str, completed| AppEvent::SweepUpdated {
        sweep: SweepRecord {
            sweep_id: id.into(),
            project_id: String::new(),
            name: String::new(),
            backend_id: String::new(),
            pdk: String::new(),
            axes: vec![],
            started_at: Utc::now(),
            finished_at: None,
            completed,
            cancelled: false,
            points: vec![],
        },
    };
    let mut stream = hub.subscribe();
    hub.publish(update("ends", false));
    next(&mut stream).await;
    hub.publish(update("ends", true));
    for _ in 0..4 {
        hub.publish(update("live", false));
    }
    assert!(matches!(next(&mut stream).await, AppEvent::Error { .. }));
    for expected in [("ends", true), ("live", false)] {
        let AppEvent::SweepUpdated { sweep } = next(&mut stream).await else {
            panic!("expected a sweep")
        };
        assert_eq!((&*sweep.sweep_id, sweep.completed), expected);
    }
}

#[tokio::test]
async fn lagging_subscriber_learns_that_an_auto_tuner_has_ended() {
    let hub = Arc::new(EventHub::with_capacity(2));
    let update = |id: &str, completed| {
        let record = serde_json::json!({
            "tune_id": id, "project_id": "p", "backend_id": "", "pdk": "",
            "objective": "close_timing", "knobs": [], "max_trials": 8, "completed_trials": 0,
            "best_trial_index": null, "converged": false, "started_at": Utc::now(),
            "finished_at": null, "completed": completed, "cancelled": false, "trials": [],
        });
        let run = serde_json::from_value(record).unwrap();
        AppEvent::AutoTuneUpdated { run }
    };
    let mut stream = hub.subscribe();
    hub.publish(update("ends", false));
    next(&mut stream).await;
    hub.publish(update("ends", true));
    for _ in 0..4 {
        hub.publish(update("live", false));
    }
    assert!(matches!(next(&mut stream).await, AppEvent::Error { .. }));
    for expected in [("ends", true), ("live", false)] {
        let AppEvent::AutoTuneUpdated { run } = next(&mut stream).await else {
            panic!("expected an auto-tuner")
        };
        assert_eq!((&*run.tune_id, run.completed), expected);
    }
}

#[tokio::test]
async fn results_are_only_cleaned_while_nothing_runs() {
    use serde_json::json;
    let backend = Arc::new(FakeBackend::default());
    let m = manager(&backend);
    let mut stream = m.subscribe();
    let clean = || m.clean_project("p".into(), true);

    let run = m.start_run(project(&[("ss", "block")]), None).unwrap();
    backend.blocked.notified().await;
    assert!(matches!(clean().await, Err(CoreError::Conflict(_))));
    // Others are not affected.
    m.clean_project("q".into(), true).await.unwrap();
    assert!(m.cancel_run(&run));
    collect(&mut stream).await;

    let request = sweep(vec![axis("ss", json!(["block"]))]);
    let id = m.run_sweep(request.clone()).unwrap();
    backend.blocked.notified().await;
    assert!(matches!(clean().await, Err(CoreError::Conflict(_))));
    m.cancel_sweep(&id).unwrap();
    collect_sweep(&mut stream).await;

    let work = m.workspace.join(".openhighway-work/p");
    std::fs::write(work.join("results.log"), "12345").unwrap();
    assert!(clean().await.unwrap().removed_bytes >= 5);
    let mut left: Vec<_> = std::fs::read_dir(&work)
        .unwrap()
        .map(|entry| entry.unwrap().file_name().into_string().unwrap())
        .collect();
    left.sort();
    assert_eq!(left, ["runs.json", "sweeps.json"]);
    assert_eq!(m.list_sweeps("p".into()).await.unwrap().len(), 1);

    // Nothing starts in the meantime.
    lock(&m.cleaning).insert("p".into());
    let started = m.start_run(project(&[]), None);
    assert!(matches!(started, Err(CoreError::Conflict(_))));
    assert!(matches!(m.run_sweep(request), Err(CoreError::Conflict(_))));
    assert!(matches!(clean().await, Err(CoreError::Conflict(_))));
    lock(&m.cleaning).remove("p");
    m.start_run(project(&[]), None).unwrap();
}
